use super::*;
use dax_semantics::{FilterEffect, Iteration, Kind, Return};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone, PartialEq)]
pub(super) enum Operation {
    Call(&'static str, usize),
    ColumnCall(&'static str, String, String),
    Binary(String),
    Measure,
    Variable(NodeId),
    Syntax(N),
    Item,
}

#[derive(Clone)]
pub(super) enum Frame {
    Applied(Rc<items::Channels>),
    Consumed(Rc<items::Consumed>),
    Measure {
        table: Option<String>,
        body: Rc<str>,
        start: usize,
        occurrence: Range<usize>,
    },
    Surround(String, String),
    Constant,
    CheckRows,
    Rows(Rc<rows::Source>),
}

struct Collector<'a> {
    model: &'a Model,
    query: &'a Body<'a>,
    overrides: HashSet<String>,
    active: HashSet<String>,
    volatile_measures: HashMap<String, bool>,
    volatile_variables: HashMap<(Option<String>, Id), bool>,
    visited: usize,
}

#[derive(Default)]
struct Path {
    ids: Vec<NodeId>,
    parent: Option<usize>,
    frames: Vec<Frame>,
    iterator: bool,
    table_input: bool,
    keep_filter: Option<Id>,
    unsupported: bool,
    volatile: bool,
    partial: bool,
    inline_scalar: bool,
}

pub(super) fn collect(model: &Model, q: &Body<'_>, out: &mut Analysis) -> Result<()> {
    let mut ctx = Collector {
        model,
        query: q,
        overrides: HashSet::new(),
        active: HashSet::new(),
        volatile_measures: HashMap::new(),
        volatile_variables: HashMap::new(),
        visited: 0,
    };
    for id in q
        .preorder(q.root()?)
        .filter(|&id| q.kind(id) == N::MeasureDefinition)
    {
        let (_, name, _) = declaration(q, id)?;
        ctx.overrides.insert(name.to_lowercase());
    }
    let target = out.visual.target;
    let path = &mut Path::default();
    path.volatile = out.visual.filters.iter().any(|&id| ctx.volatile(q, id, 0));
    if matches!(
        q.target(target),
        Some(Target::QueryMeasure(_) | Target::Measure(_))
    ) {
        ctx.measure(q, target, path, out)?;
    } else {
        path.inline_scalar = true;
        ctx.expression(q, target, None, path, out)?;
    }
    if out.nodes.is_empty() {
        return Err(q.unknown(target, "No scalar expression to probe."));
    }
    out.overrides = ctx.overrides;
    Ok(())
}

fn declaration(q: &Body<'_>, id: Id) -> Result<(String, String, Id)> {
    let fail = || q.unknown(id, "Expected a qualified measure definition with a body.");
    let d = q.bindings.syntax.declaration(id).ok_or_else(fail)?;
    let (table, name) = q
        .bindings
        .syntax
        .qualified_name(d.name.node().ok_or_else(fail)?)
        .ok_or_else(fail)?;
    Ok((q.name(table), q.name(name), d.initializer.ok_or_else(fail)?))
}

impl Collector<'_> {
    // Check the *consumer* even when probing its table argument. A plain
    // COUNTROWS consumes that table directly. For an X iterator, changing
    // the grouped filter anywhere in the body can change the input bag.
    fn preserves_pair(&self, b: &Body<'_>, id: Id, pair: &[Target; 2]) -> bool {
        if b.call(id) == "COUNTROWS" {
            return true;
        }
        let [input, body] = b.args(id)[..] else {
            return false;
        };
        matches!(b.call(id), "SUMX" | "MINX" | "MAXX" | "AVERAGEX")
            && rows::Source::table(self.model, b, input).is_some_and(|s| s.preserves_pair(pair))
            && b.preorder(body).all(|n| match b.target(n) {
                Some(Target::Measure(m)) => {
                    let Some(e) = self
                        .model
                        .tables
                        .iter()
                        .find(|t| t.name == m.table)
                        .and_then(|t| t.measures.iter().find(|v| v.name == m.name))
                        .and_then(|v| v.expression.as_ref())
                    else {
                        return false;
                    };
                    let source = Body {
                        text: e.text(),
                        bindings: bind(self.model, e.text(), SourceKind::Measure, Some(&m.table)),
                        source: Source::Dax,
                        expression: Some(e),
                    };
                    source.root().is_ok_and(|root| {
                        source.preorder(root).all(|arg| {
                            !matches!(
                                source.target(arg),
                                Some(Target::Measure(_) | Target::QueryMeasure(_))
                            ) && simple_scalar(&source, arg)
                        })
                    })
                }
                Some(Target::QueryMeasure(_)) => false,
                _ => simple_scalar(b, n),
            })
    }

    fn volatile(&mut self, b: &Body<'_>, root: Id, depth: usize) -> bool {
        if depth > 32 {
            return true;
        }
        b.preorder(root).any(|id| match b.target(id) {
            Some(Target::Builtin(name)) => {
                lookup(name).is_some_and(|f| f.volatility() == Volatility::Volatile)
            }
            Some(Target::Variable(decl)) if *decl != id => {
                let key = (
                    match &b.source {
                        Source::Model { object, .. } => Some(object.clone()),
                        _ => None,
                    },
                    *decl,
                );
                if let Some(&v) = self.volatile_variables.get(&key) {
                    return v;
                }
                self.volatile_variables.insert(key.clone(), true);
                let v = b
                    .bindings
                    .syntax
                    .declaration(*decl)
                    .and_then(|d| d.initializer)
                    .is_some_and(|init| self.volatile(b, init, depth + 1));
                self.volatile_variables.insert(key, v);
                v
            }
            Some(Target::QueryMeasure(decl)) => {
                let Ok((_, name, init)) = declaration(self.query, *decl) else {
                    return true;
                };
                let key = format!("query:{name}");
                if let Some(&v) = self.volatile_measures.get(&key) {
                    return v;
                }
                self.volatile_measures.insert(key.clone(), true);
                let v = self.volatile(self.query, init, depth + 1);
                self.volatile_measures.insert(key, v);
                v
            }
            Some(Target::Measure(m)) => {
                let key = format!("model:{}", m.name);
                if let Some(&v) = self.volatile_measures.get(&key) {
                    return v;
                }
                self.volatile_measures.insert(key.clone(), true);
                let Some(e) = self
                    .model
                    .tables
                    .iter()
                    .find(|t| t.name == m.table)
                    .and_then(|t| t.measures.iter().find(|c| c.name == m.name))
                    .and_then(|c| c.expression.as_ref())
                else {
                    return true;
                };
                let body = Body {
                    text: e.text(),
                    bindings: bind(self.model, e.text(), SourceKind::Measure, Some(&m.table)),
                    source: Source::Model {
                        table: Some(m.table.clone()),
                        object: m.name.clone(),
                        property: "measure.expression".into(),
                    },
                    expression: Some(e),
                };
                let v = body
                    .root()
                    .is_ok_and(|r| self.volatile(&body, r, depth + 1));
                self.volatile_measures.insert(key, v);
                v
            }
            _ => false,
        })
    }

    fn measure(
        &mut self,
        caller: &Body<'_>,
        reference: Id,
        path: &mut Path,
        out: &mut Analysis,
    ) -> Result<()> {
        let missing = || {
            caller.unknown(
                reference,
                "Missing, ambiguous or unbound measure definition.",
            )
        };
        let model_body;
        let (body, root, table, key) = match caller.target(reference) {
            Some(Target::QueryMeasure(id)) => {
                let (table, name, root) = declaration(self.query, *id)?;
                (self.query, root, table, format!("query:{name}"))
            }
            Some(Target::Measure(id)) => {
                if self.overrides.contains(&id.name.to_lowercase()) {
                    return Err(caller.unknown(
                        reference,
                        "Copying this model body would capture a query override.",
                    ));
                }
                let measure = self
                    .model
                    .tables
                    .iter()
                    .find(|t| t.name == id.table)
                    .and_then(|t| t.measures.iter().find(|m| m.name == id.name))
                    .ok_or_else(missing)?;
                let e = measure.expression.as_ref().ok_or_else(missing)?;
                model_body = Body {
                    text: e.text(),
                    bindings: bind(self.model, e.text(), SourceKind::Measure, Some(&id.table)),
                    source: Source::Model {
                        table: Some(id.table.clone()),
                        object: id.name.clone(),
                        property: "measure.expression".into(),
                    },
                    expression: Some(e),
                };
                let unit = model_body.root()?;
                let root = model_body
                    .bindings
                    .syntax
                    .expression(unit)
                    .ok_or_else(missing)?;
                (
                    &model_body,
                    root,
                    id.table.clone(),
                    format!("model:{}", id.name),
                )
            }
            _ => return Err(missing()),
        };
        if self.active.len() >= 24 || !self.active.insert(key.clone()) {
            return Err(caller.unknown(reference, "Cyclic or too deep measure path."));
        }
        let inline = std::mem::take(&mut path.inline_scalar);
        let start = out.nodes.len();
        let result = self.expression(body, root, Some(table.clone()), path, out);
        if result.is_ok()
            && start < out.nodes.len()
            && !out.guard.is_empty()
            && (!path.iterator
                || path
                    .frames
                    .iter()
                    .filter(|f| matches!(f, Frame::Rows(_)))
                    .count()
                    == 1)
            && !path.unsupported
        {
            out.calls.push(items::Call {
                start,
                end: out.nodes.len(),
                depth: path.frames.len(),
                table,
                reference: caller.raw(reference).into(),
                identity: match caller.target(reference) {
                    Some(Target::Measure(id)) => Some(id.name.clone()),
                    _ => None,
                },
            });
        }
        path.inline_scalar = inline;
        self.active.remove(&key);
        result
    }

    fn expression(
        &mut self,
        body: &Body<'_>,
        root: Id,
        table: Option<String>,
        path: &mut Path,
        out: &mut Analysis,
    ) -> Result<()> {
        let positions = body
            .preorder(body.root()?)
            .enumerate()
            .map(|(i, id)| (id, i as u32))
            .collect();
        path.frames.push(Frame::Measure {
            table,
            body: Rc::from(body.raw(root)),
            start: body.range(root).start,
            occurrence: 0..0,
        });
        let result = self.walk(body, root, &positions, path, out, 0);
        path.frames.pop();
        result
    }

    fn walk(
        &mut self,
        b: &Body<'_>,
        id: Id,
        positions: &HashMap<Id, u32>,
        path: &mut Path,
        out: &mut Analysis,
        depth: usize,
    ) -> Result<()> {
        self.visited += 1;
        if self.visited > 10000 || depth > 64 || path.frames.len() > 80 {
            return Err(b.unknown(id, "Probe analysis exceeded the supported path size."));
        }
        let tree = &b.bindings.syntax;
        let name = b.call(id);
        let args = b.args(id);
        let function = lookup(name);
        let mut table = false;
        let mut children = vec![];
        let mut reference = false;
        let mut problem = None;
        match b.kind(id) {
            N::CallExpression => {
                table = function
                    .is_some_and(|f| !matches!(f.returns, Return::Scalar | Return::Unknown));
                children = args.clone();
            }
            N::VariableExpression => {
                table = !scalar(b, id, path.iterator, 0);
                for decl in tree.declarations(id) {
                    children.push(
                        tree.declaration(decl)
                            .and_then(|d| d.initializer)
                            .ok_or_else(|| b.unknown(decl, "Cannot bind variable."))?,
                    );
                }
                children.push(
                    tree.return_expression(id)
                        .ok_or_else(|| b.unknown(id, "Missing RETURN."))?,
                );
            }
            N::MembershipExpression
            | N::ParenthesizedExpression
            | N::BinaryExpression
            | N::PrefixUnaryExpression => {
                table = !scalar(b, id, path.iterator, 0);
                children.extend(b.children(id))
            }
            N::TableConstructorExpression | N::RowConstructorExpression => {
                table = true;
                children.extend(tree.elements(id));
            }
            N::QualifiedName | N::BracketedName | N::IdentifierName | N::QuotedName => match b
                .target(id)
            {
                Some(Target::Measure(_) | Target::QueryMeasure(_)) => reference = true,
                Some(Target::Table(_)) if path.table_input => table = true,
                Some(Target::Column { .. } | Target::QueryColumn(_))
                    if path.iterator || path.inline_scalar => {}
                Some(Target::Column { .. } | Target::Table(_) | Target::Keyword) => return Ok(()),
                Some(Target::Variable(d)) => {
                    let init = tree
                        .declaration(*d)
                        .and_then(|d| d.initializer)
                        .ok_or_else(|| b.unknown(id, "Unknown variable definition."))?;
                    table = !scalar(b, init, path.iterator, 0);
                }
                _ => problem = Some(b.unknown(id, "Cannot resolve this reference.")),
            },
            N::LiteralExpression => (),
            N::OmittedArgument => return Ok(()),
            _ => problem = Some(b.unknown(id, "Cannot replay this expression independently.")),
        }
        let parent = path.parent;
        {
            if let Some(Frame::Measure {
                start, occurrence, ..
            }) = path
                .frames
                .iter_mut()
                .rev()
                .find(|f| matches!(f, Frame::Measure { .. }))
            {
                let range = b.range(id);
                *occurrence = range.start - *start..range.end - *start;
            }
            let handle = NodeId::new(b.text, positions[&id]);
            let operation = if reference {
                Operation::Measure
            } else if let Some(Target::Variable(decl)) = b.target(id)
                && let Some(init) = tree.declaration(*decl).and_then(|d| d.initializer)
            {
                Operation::Variable(NodeId::new(b.text, positions[&init]))
            } else {
                match b.kind(id) {
                    N::CallExpression
                        if matches!(
                            name,
                            "SUM" | "AVERAGE" | "MAX" | "MIN" | "RELATED" | "SELECTEDVALUE"
                        ) && let [arg] = args.as_slice()
                            && let Some(Target::Column {
                                table,
                                name: column,
                            }) = b.target(*arg) =>
                    {
                        Operation::ColumnCall(name, table.clone(), column.clone())
                    }
                    N::CallExpression => Operation::Call(name, args.len()),
                    N::BinaryExpression => {
                        Operation::Binary(items::operator(b, id).unwrap_or_default().into())
                    }
                    kind => Operation::Syntax(kind),
                }
            };
            out.operations.insert(handle.clone(), operation);
            path.ids.push(handle);
            let mut frames = path.frames.clone();
            let partial_table = table
                && path.table_input
                && out
                    .visual
                    .grouping
                    .as_ref()
                    .is_some_and(|g| g.partial_input(self.model, b, id));
            let source = if let (Some(call), [input]) = (path.keep_filter, args.as_slice()) {
                let filters = b.args(call);
                let filters = filters[1..].iter().map(|&f| b.raw(f)).collect::<Vec<_>>();
                rows::Source::filter_input(self.model, b, *input)
                    .and_then(|s| s.applied(&filters, true))
            } else if table && path.table_input {
                rows::Source::table(self.model, b, id)
            } else {
                None
            };
            let table_source = source.is_some();
            if let Some(source) = source {
                frames.push(Frame::Rows(Rc::new(source)));
            }
            if path.iterator && matches!(name, "SUMX" | "MAXX" | "MINX" | "MEDIANX" | "AVERAGEX") {
                frames.push(Frame::CheckRows);
            }
            let levels: Vec<_> = frames
                .iter()
                .filter_map(|f| match f {
                    Frame::Rows(s) => Some(s),
                    _ => None,
                })
                .collect();
            let rows = matches!(&levels[..], [_])
                || matches!(&levels[..], [parents @ .., leaf] if (1..=2).contains(&parents.len())
                    && parents.iter().all(|s| s.parent()) && leaf.nestable());
            // A unique parent transitions one whole key at a time, not
            // a set of pairs. No descendant may replace part of that key.
            let split_parent = out.visual.grouping.as_ref().is_some_and(|g| {
                levels.iter().enumerate().any(|(i, s)| {
                    let children = &levels[i + 1..];
                    !children.is_empty()
                        && s.split_parent(g)
                        && (!out.visual.ignored
                            || !out.visual.filters.is_empty()
                            || !out.guard.is_empty()
                            || !children.iter().all(|child| child.independent_of(s)))
                })
            });
            let refusal = if problem.is_some() {
                problem
            } else if path.volatile || self.volatile(b, id, 0) {
                Some(b.reject(
                    id,
                    "probe-volatile",
                    "The value or its evaluation context depends on a volatile expression.",
                ))
            } else if name == "KEEPFILTERS" && !table_source {
                let message = if path.keep_filter.is_some() {
                    "Cannot identify the KEEPFILTERS keys. Probe the calculated expression or use a predicate or table with known columns from one table."
                } else {
                    "KEEPFILTERS outside a CALCULATE or CALCULATETABLE filter can change iterator context transition. Probe the enclosing expression instead."
                };
                Some(b.reject(id, "probe-table", message))
            } else if (path.iterator || table_source)
                && (matches!(out.visual.partial, Some(visual::Partial::Unknown))
                    || path.partial
                    || partial_table
                    || split_parent)
            {
                Some(b.reject(
                    id,
                    "probe-partial-group",
                    if split_parent {
                        "Cannot isolate the complete parent key from filters or overlapping child keys."
                    } else {
                        "Cannot prove complete iterator rows: a partly grouped filter may change during transition."
                    },
                ))
            } else if levels.len() > 3 {
                Some(b.reject(
                    id,
                    "probe-iterator",
                    "Cannot verify more than three iterator levels.",
                ))
            } else if levels.len() > 1 && !rows {
                Some(b.reject(
                    id,
                    "probe-iterator",
                    if name == "KEEPFILTERS" {
                        "Cannot pair KEEPFILTERS rows with this iterator. Probe the calculated value or use a unique parent key."
                    } else {
                        "Nested rows need unique parent keys and non-FILTER iterators at every level."
                    },
                ))
            } else if path.iterator && (!rows || (table && !table_source) || path.unsupported) {
                Some(b.reject(
                    id,
                    "probe-iterator",
                    "Need known row inputs, a supported iterator path and a reachable step.",
                ))
            } else if table && !rows && !name.is_empty() {
                Some(b.reject(
                    id,
                    "probe-table",
                    &format!("{name} has no verified standalone rows here. Probe the expression it affects or select a table input with known columns."),
                ))
            } else if table && !rows {
                Some(b.reject(
                    id,
                    "probe-table",
                    "Cannot identify the input columns here. Probe the enclosing expression or select a table input with known columns.",
                ))
            } else if rows
                && !out.visual.secondary.is_empty()
                && (!out.visual.matrix || out.visual.padded || !out.visual.ignored)
            {
                Some(b.reject(
                    id,
                    "probe-untested",
                    "Need unpadded axes and a shared summary with known grouping levels.",
                ))
            } else if path.unsupported {
                Some(b.unknown(
                    id,
                    "Cannot establish scalar evaluation or branch reachability at this position.",
                ))
            } else {
                None
            };
            let at = out.nodes.len();
            if b.preorder(id).any(|arg| {
                b.kind(arg) == N::CallExpression
                    && lookup(b.call(arg)).is_none_or(|f| f.volatility() == Volatility::Unknown)
            }) {
                out.unclassified.insert(at);
            }
            path.parent = Some(at);
            out.nodes.push(ProbeNode {
                path: path.ids.clone(),
                parent,
                span: b.span(id),
                expression: b.raw(id).into(),
                replay: None,
                refusal: refusal.map(|mut d| {
                    if name == "KEEPFILTERS" && !d.message.contains(name) {
                        d.message = format!("Cannot verify KEEPFILTERS. {} Probe the enclosing calculation instead.", d.message);
                    }
                    *d
                }),
            });
            out.frames.push(frames);
        }
        if reference && let Err(problem) = self.measure(b, id, path, out) {
            if problem.code == "probe-syntax"
                || (problem.code == "probe-untested" && problem.span == b.span(id))
            {
                out.nodes[path.parent.unwrap()].refusal = Some(*problem);
            } else {
                return Err(problem);
            }
        }
        path.ids.pop();
        let demand = if b.kind(id) == N::VariableExpression {
            variable_demand(b, id, &children)
        } else {
            HashMap::new()
        };
        for (i, &child) in children.iter().enumerate() {
            let (iterator, unsupported, len) = (path.iterator, path.unsupported, path.frames.len());
            let table_input = path.table_input;
            let keep_filter = path.keep_filter;
            let volatile = path.volatile;
            let partial = path.partial;
            let inline = path.inline_scalar;
            let role = function
                .and_then(|f| f.argument(i, args.len()))
                .map(|a| a.kind);
            // SUM and VALUES take column references, not per-row values,
            // even when the call happens to be inside another iterator.
            if matches!(
                role,
                Some(Kind::Column | Kind::GroupBy | Kind::TableOrColumnRef | Kind::DateSet)
            ) && matches!(b.target(child), Some(Target::Column { .. }))
            {
                continue;
            }
            let effect = function.map(|f| f.filter_effect());
            if b.kind(id) == N::CallExpression {
                path.inline_scalar &= role == Some(Kind::Scalar);
                path.unsupported |= function.is_none_or(|f| !supported(f, args.len()));
                if matches!(name, "CALCULATE" | "CALCULATETABLE")
                    && (i == 0 || b.call(child) == "KEEPFILTERS")
                    && let Some(groups) = &out.visual.grouping
                    && !groups.columns.is_empty()
                {
                    path.partial |= groups.partial_context(self.model, b, &args[1..]);
                }
                path.volatile |= match (effect, i) {
                    (Some(FilterEffect::Calculate | FilterEffect::Period), 0) => {
                        args[1..].iter().any(|&a| self.volatile(b, a, 0))
                    }
                    _ => match function.map(|f| f.iteration()) {
                        Some(Iteration::Rows { table, expressions })
                            if expressions.contains(&i) =>
                        {
                            args.get(table).is_some_and(|&a| self.volatile(b, a, 0))
                        }
                        _ => false,
                    },
                };
            }
            let slot = matches!(name, "CALCULATE" | "CALCULATETABLE") && i > 0;
            let filter = slot || (name == "KEEPFILTERS" && keep_filter.is_some());
            path.keep_filter = (slot && b.call(child) == "KEEPFILTERS").then_some(id);
            if path.keep_filter.is_some() {
                path.volatile |= args[1..].iter().any(|&arg| self.volatile(b, arg, 0));
            }
            path.table_input = matches!(
                (name, i),
                (
                    "SUMX"
                        | "AVERAGEX"
                        | "MAXX"
                        | "MINX"
                        | "MEDIANX"
                        | "FILTER"
                        | "COUNTROWS"
                        | "CALCULATETABLE",
                    0
                )
            ) || (filter
                && (matches!(
                    b.call(child),
                    "FILTER" | "VALUES" | "DISTINCT" | "SUMMARIZE" | "CALCULATETABLE"
                ) || matches!(b.target(child), Some(Target::Table(_)))
                    || (keep_filter.is_some() && b.call(child) == "ALL")));
            let predicate = filter && scalar(b, child, true, 0);
            let iterator_body = matches!(
                function.map(|f| f.iteration()),
                Some(Iteration::Rows { expressions, .. }) if expressions.contains(&i)
            );
            if (predicate || iterator_body || path.table_input || path.keep_filter.is_some())
                && let Some(visual::Partial::Split(pair)) = &out.visual.partial
            {
                path.partial |= iterator || !self.preserves_pair(b, id, pair);
            }
            if predicate || iterator_body {
                path.iterator = true;
                if iterator_body && let Some(groups) = &out.visual.grouping {
                    path.partial |= groups.partial_input(self.model, b, args[0]);
                }
                let source = if predicate {
                    rows::Source::predicate(self.model, b, child)
                } else {
                    rows::Source::iterator(self.model, b, id)
                };
                if let Some(source) = source {
                    path.frames.push(Frame::Rows(Rc::new(source)));
                    if predicate
                        && keep_filter.is_some()
                        && b.preorder(child).any(|n| b.boolean_call(n).is_some())
                    {
                        path.frames.push(Frame::CheckRows);
                    }
                } else {
                    path.unsupported = true;
                }
            } else if path.iterator
                && matches!(b.target(child), Some(Target::Column { .. }))
                && !matches!(
                    b.kind(id),
                    N::BinaryExpression
                        | N::ParenthesizedExpression
                        | N::MembershipExpression
                        | N::PrefixUnaryExpression
                        | N::VariableExpression
                )
                && role != Some(Kind::Scalar)
            {
                // A column argument of e.g. SUM is not itself a row-context read.
                path.unsupported = true;
            }
            let frame = if let Some((frame, tests)) = branch(b, id, &children, i) {
                path.volatile |= tests.iter().any(|&test| self.volatile(b, test, 0));
                if iterator && name == "IF" {
                    path.frames.push(Frame::CheckRows);
                }
                if name == "DIVIDE" {
                    path.unsupported |= iterator || !constant(b, child);
                    path.frames.push(Frame::Constant);
                }
                Some(frame)
            } else {
                match (b.kind(id), name, i) {
                    (N::VariableExpression, _, _) => {
                        let start = b.range(id).start;
                        let mut end = b.range(child).start;
                        if i + 1 != children.len() {
                            let decl = tree.declarations(id).nth(i).unwrap();
                            end = b.range(decl).start;
                            match demand.get(&decl) {
                                None => path.unsupported = true,
                                Some(Demand::Always) => (),
                                Some(Demand::When { marker, check_rows }) => {
                                    path.volatile |= self.volatile(b, id, 0);
                                    if iterator && *check_rows {
                                        path.frames.push(Frame::CheckRows);
                                    }
                                    let scope =
                                        &b.text[start..b.range(*children.last().unwrap()).start];
                                    path.frames.push(Frame::Surround(
                                        format!("IF(({scope}{marker})==1,"),
                                        ",BLANK())".into(),
                                    ));
                                }
                            }
                        }
                        let prefix = if end == start {
                            String::new()
                        } else if i + 1 == children.len() {
                            b.text[start..end].to_owned()
                        } else {
                            format!("{}\nRETURN ", &b.text[start..end])
                        };
                        Some(Frame::Surround(prefix, String::new()))
                    }
                    (_, _, 0) if name == "CALCULATE" || effect == Some(FilterEffect::Period) => {
                        Some(transition(b, id, child))
                    }
                    (_, "CALCULATETABLE", 0) => Some(Frame::Surround(
                        "CALCULATE(".into(),
                        b.text[b.range(child).end..b.range(id).end].into(),
                    )),
                    (_, "KEEPFILTERS", _) if !filter => {
                        path.unsupported = true;
                        None
                    }
                    (N::TableConstructorExpression, _, _) => {
                        path.unsupported |= !iterator
                            || b.kind(child) != N::LiteralExpression
                            || !tree.nodes[id.index()]
                                .parent
                                .is_some_and(|n| b.kind(n) == N::MembershipExpression);
                        None
                    }
                    (_, _, _)
                        if effect == Some(FilterEffect::Period) && role == Some(Kind::Filter) =>
                    {
                        path.unsupported = true;
                        None
                    }
                    _ => None,
                }
            };
            if let Some(frame) = frame {
                path.frames.push(frame)
            }
            self.walk(b, child, positions, path, out, depth + 1)?;
            path.frames.truncate(len);
            path.iterator = iterator;
            path.table_input = table_input;
            path.keep_filter = keep_filter;
            path.unsupported = unsupported;
            path.volatile = volatile;
            path.partial = partial;
            path.inline_scalar = inline;
        }
        path.parent = parent;
        Ok(())
    }
}

fn simple_scalar(b: &Body<'_>, id: Id) -> bool {
    !matches!(
        b.target(id),
        Some(Target::Unknown | Target::Unresolved | Target::Ambiguous)
    ) && (b.kind(id) != N::CallExpression
        || matches!(
            b.call(id),
            "SUM"
                | "MIN"
                | "MAX"
                | "AVERAGE"
                | "COUNTROWS"
                | "IF"
                | "ISBLANK"
                | "BLANK"
                | "COALESCE"
        ))
}

pub(super) fn scalar(b: &Body<'_>, id: Id, iterator: bool, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    let tree = &b.bindings.syntax;
    match b.kind(id) {
        N::CallExpression => lookup(b.call(id)).is_some_and(|f| f.returns == Return::Scalar),
        N::BinaryExpression
        | N::PrefixUnaryExpression
        | N::MembershipExpression
        | N::LiteralExpression => true,
        N::ParenthesizedExpression => tree
            .expression(id)
            .is_some_and(|e| scalar(b, e, iterator, depth + 1)),
        N::VariableExpression => tree
            .return_expression(id)
            .is_some_and(|e| scalar(b, e, iterator, depth + 1)),
        _ => match b.target(id) {
            Some(Target::Measure(_) | Target::QueryMeasure(_)) => true,
            Some(Target::Column { .. }) => iterator,
            Some(Target::Variable(d)) => tree
                .declaration(*d)
                .and_then(|d| d.initializer)
                .is_some_and(|e| scalar(b, e, iterator, depth + 1)),
            _ => false,
        },
    }
}

fn constant(b: &Body<'_>, id: Id) -> bool {
    b.preorder(id).all(|n| {
        matches!(
            b.kind(n),
            N::LiteralExpression | N::PrefixUnaryExpression | N::ParenthesizedExpression
        )
    }) || b.call(id) == "BLANK"
}

// Replay the same guard around both the value and the reached marker.
// Return the actual dependencies too: a volatile skipped result isn't a test.
fn branch(b: &Body<'_>, id: Id, args: &[Id], i: usize) -> Option<(Frame, Vec<Id>)> {
    if i == 0 {
        return None;
    }
    let name = match b.kind(id) {
        N::BinaryExpression => b.boolean_call(id)?,
        N::CallExpression => b.call(id),
        _ => return None,
    };
    let first = b.raw(args[0]);
    let mut tests = vec![args[0]];
    let guard = match (name, i) {
        ("IF" | "AND", 1) => first.to_owned(),
        ("IF", 2) | ("OR", 1) => {
            return Some((
                Frame::Surround(format!("IF({first},BLANK(),"), ")".into()),
                tests,
            ));
        }
        ("IFERROR", 1) => format!("ISERROR({first})"),
        ("DIVIDE", 2) => {
            tests[0] = args[1];
            format!("({})=0", b.raw(args[1]))
        }
        ("SELECTEDVALUE", 1) => format!("NOT HASONEVALUE({first})"),
        ("CONTAINSROW", 1) => format!("NOT ISEMPTY({first})"),
        ("COALESCE", _) => {
            tests = args[..i].to_vec();
            let prior = tests
                .iter()
                .map(|&a| b.raw(a))
                .collect::<Vec<_>>()
                .join(",");
            format!("ISBLANK(COALESCE({prior},BLANK()))")
        }
        ("SWITCH", 2..) => {
            // A later test is the default after all earlier pairs have missed.
            let mut prefix = format!("SWITCH({first},");
            for j in (1..i).step_by(2) {
                tests.push(args[j]);
                prefix.push_str(b.raw(args[j]));
                prefix.push(',');
                if j + 1 < i {
                    prefix.push_str("BLANK(),");
                }
            }
            return Some((Frame::Surround(prefix, ")".into()), tests));
        }
        _ => return None,
    };
    Some((
        Frame::Surround(format!("IF({guard},"), ",BLANK())".into()),
        tests,
    ))
}

fn transition(b: &Body<'_>, id: Id, child: Id) -> Frame {
    Frame::Surround(
        b.text[b.range(id).start..b.range(child).start].into(),
        b.text[b.range(child).end..b.range(id).end].into(),
    )
}

pub(super) const MAX_CONDITIONAL_USES: usize = 16;

enum Demand {
    Always,
    When { marker: String, check_rows: bool },
}

// Walk backwards from RETURN. One eager use suffices. Otherwise every use
// needs a marker: a missing path could be the only one taken. Only markers,
// never the initializer, cross context transitions on the way to a use.
fn variable_demand(b: &Body<'_>, id: Id, children: &[Id]) -> HashMap<Id, Demand> {
    let mut uses = HashMap::new();
    for n in b.preorder(id) {
        if let Some(Target::Variable(decl)) = b.target(n) {
            *uses.entry(*decl).or_insert(0) += 1;
        }
    }
    let mut demand = HashMap::new();
    let mut guards: HashMap<Id, Vec<String>> = HashMap::new();
    let mut row_guards = HashSet::new();
    let declarations: Vec<_> = b.bindings.syntax.declarations(id).collect();
    for (i, &root) in children.iter().enumerate().rev() {
        if let Some(decl) = declarations.get(i)
            && !matches!(demand.get(decl), Some(Demand::Always))
        {
            continue;
        }
        let mut pending = vec![(root, Vec::new(), false, false)];
        while let Some((n, frames, conditional, in_if)) = pending.pop() {
            if let Some(Target::Variable(decl)) = b.target(n) {
                if !conditional {
                    demand.insert(*decl, Demand::Always);
                } else if uses[decl] <= MAX_CONDITIONAL_USES {
                    let mut marker = "1".to_string();
                    for frame in frames.iter().rev() {
                        if let Frame::Surround(before, after) = frame {
                            marker = format!("{before}{marker}{after}");
                        }
                    }
                    guards.entry(*decl).or_default().push(marker);
                    if in_if && i == declarations.len() {
                        row_guards.insert(*decl);
                    }
                }
                continue;
            }
            let function = lookup(b.call(n));
            let args = match b.kind(n) {
                N::BinaryExpression | N::ParenthesizedExpression | N::PrefixUnaryExpression => {
                    b.children(n).collect()
                }
                N::CallExpression => {
                    let args = b.args(n);
                    if !function.is_some_and(|f| {
                        f.returns == Return::Scalar
                            && f.iteration() == Iteration::None
                            && supported(f, args.len())
                    }) {
                        continue;
                    }
                    args
                }
                _ => continue,
            };
            for (i, &arg) in args.iter().enumerate() {
                if function.is_some_and(|f| {
                    f.argument(i, args.len())
                        .is_none_or(|a| a.kind != Kind::Scalar)
                }) {
                    continue;
                }
                let mut path = frames.clone();
                let mut guarded = conditional;
                if let Some((frame, _)) = branch(b, n, &args, i) {
                    guarded = true;
                    path.push(frame);
                } else if i == 0
                    && function.is_some_and(|f| {
                        matches!(
                            f.filter_effect(),
                            FilterEffect::Calculate | FilterEffect::Period
                        )
                    })
                {
                    path.push(transition(b, n, arg));
                }
                pending.push((arg, path, guarded, in_if || (b.call(n) == "IF" && i > 0)));
            }
        }
    }
    for (decl, mut markers) in guards {
        if markers.len() == uses[&decl] {
            // Preserve the existing all-rows path for a single use outside
            // an IF. Skips and repeated uses need a separate source proof.
            let check_rows = markers.len() > 1 || row_guards.contains(&decl);
            let marker = if markers.len() == 1 {
                markers.pop().unwrap()
            } else {
                format!("COALESCE({})", markers.join(","))
            };
            demand.insert(decl, Demand::When { marker, check_rows });
        }
    }
    demand
}

fn supported(f: &dax_semantics::Function, count: usize) -> bool {
    use FilterEffect::*;
    match f.iteration() {
        Iteration::None => match f.filter_effect() {
            Unchanged => match f.name {
                "NAMEOF" => false,
                // Later tuple comparisons may not run if earlier columns miss.
                "CONTAINSROW" => count == 2,
                "VALUES" => true,
                _ => f.returns == Return::Scalar,
            },
            Calculate | Intersect | Remove | RemoveExcept | RemoveCrossFilters
            | ActivateRelationship | ChangeDirection | RestoreSelection | Rebind | Lookup
            | DateSet | Period => true,
            _ => false,
        },
        Iteration::Rows { .. } => {
            matches!(f.name, "AVERAGEX" | "FILTER" | "MAXX" | "SUMX")
                || (matches!(f.name, "MINX" | "MEDIANX") && count == 2)
        }
        _ => false,
    }
}
