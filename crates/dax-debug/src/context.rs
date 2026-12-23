use super::*;
use dax_semantics::{FilterEffect, Iteration, Return};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone)]
pub(super) enum Frame {
    Measure {
        table: Option<String>,
        body: Rc<str>,
        start: usize,
        occurrence: Range<usize>,
    },
    Surround(String, String),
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
    unsupported: bool,
    volatile: bool,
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
        let result = self.expression(body, root, Some(table), path, out);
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
            path.ids.push(NodeId::new(b.text, positions[&id]));
            let mut frames = path.frames.clone();
            let rows = if path.iterator {
                frames
                    .iter()
                    .filter(|f| matches!(f, Frame::Rows(_)))
                    .count()
                    == 1
            } else if table
                && path.table_input
                && let Some(source) = rows::Source::table(self.model, b, id)
            {
                frames.push(Frame::Rows(Rc::new(source)));
                true
            } else {
                false
            };
            let refusal = if problem.is_some() {
                problem
            } else if path.volatile || self.volatile(b, id, 0) {
                Some(b.reject(
                    id,
                    "probe-volatile",
                    "The value or its evaluation context depends on a volatile expression.",
                ))
            } else if (path.iterator || (table && path.table_input)) && out.visual.partial {
                Some(b.reject(
                    id,
                    "probe-partial-group",
                    "Iterator with a multi-column filter partly grouped at a detail or subtotal level.",
                ))
            } else if path.iterator
                && (!rows
                    || table
                    || path.unsupported
                    || matches!(name, "SUMX" | "AVERAGEX" | "MAXX"))
            {
                Some(b.reject(
                    id,
                    "probe-iterator",
                    "Need a single tested iterator, known input columns and a reachable scalar.",
                ))
            } else if table && !rows {
                Some(b.reject(
                    id,
                    "probe-table",
                    "Need a model table, VALUES, ALL or FILTER in a tested table position, not a modifier.",
                ))
            } else if rows && !out.visual.secondary.is_empty() {
                Some(b.reject(
                    id,
                    "probe-untested",
                    "Matrix iteration and table rows are not certified.",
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
                refusal: refusal.map(|d| *d),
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
        for (i, &child) in children.iter().enumerate() {
            let (iterator, unsupported, len) = (path.iterator, path.unsupported, path.frames.len());
            let table_input = path.table_input;
            let volatile = path.volatile;
            let inline = path.inline_scalar;
            if b.kind(id) == N::CallExpression {
                path.inline_scalar &= function
                    .and_then(|f| f.arguments.get(i))
                    .is_some_and(|arg| arg.kind == dax_semantics::Kind::Scalar);
                path.unsupported |= function.is_none_or(|f| !supported(f));
                path.volatile |= match (name, i) {
                    ("CALCULATE", 0) => args[1..].iter().any(|&a| self.volatile(b, a, 0)),
                    ("IF" | "SWITCH" | "COALESCE", 1..) => {
                        args[..i].iter().enumerate().any(|(j, &a)| {
                            (name == "COALESCE" || j == 0 || (name == "SWITCH" && j % 2 == 1))
                                && self.volatile(b, a, 0)
                        })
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
            path.table_input =
                matches!(
                    (name, i),
                    ("SUMX" | "AVERAGEX" | "MAXX" | "FILTER" | "COUNTROWS", 0)
                ) || (name == "CALCULATE" && i > 0 && matches!(b.call(child), "FILTER" | "VALUES"));
            if let Some(f) = function
                && matches!(f.iteration(),Iteration::Rows{expressions,..} if expressions.contains(&i))
            {
                path.iterator = true;
                if iterator {
                    path.unsupported = true;
                } else if let Some(source) = rows::Source::iterator(self.model, b, id) {
                    path.frames.push(Frame::Rows(Rc::new(source)));
                }
            } else if path.iterator
                && matches!(b.target(child), Some(Target::Column { .. }))
                && !matches!(
                    b.kind(id),
                    N::BinaryExpression
                        | N::ParenthesizedExpression
                        | N::PrefixUnaryExpression
                        | N::VariableExpression
                )
                && !matches!(
                    name,
                    "IF" | "SWITCH" | "DIVIDE" | "ISBLANK" | "COALESCE" | "ABS" | "INT" | "MOD"
                )
            {
                // A column argument of e.g. SUM is not itself a row-context read.
                path.unsupported = true;
            }
            let frame = match (b.kind(id), name, i) {
                (N::BinaryExpression, _, 1) if b.lazy_boolean(id) => {
                    path.unsupported = true;
                    None
                }
                (N::VariableExpression, _, _) => {
                    let start = b.range(id).start;
                    let mut end = b.range(child).start;
                    if i + 1 != children.len() {
                        let decl = tree.declarations(id).nth(i).unwrap();
                        end = b.range(decl).start;
                        // A lazy definition used only on a conditional path may not run.
                        let ret = *children.last().unwrap();
                        path.unsupported |= !unconditional_use(b, ret, decl);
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
                (_, "CALCULATE", 0) => Some(Frame::Surround(
                    b.text[b.range(id).start..b.range(child).start].into(),
                    b.text[b.range(child).end..b.range(id).end].into(),
                )),
                (_, "IF", 1 | 2) => Some(if i == 1 {
                    Frame::Surround(format!("IF({},", b.raw(args[0])), ",BLANK())".into())
                } else {
                    Frame::Surround(format!("IF({},BLANK(),", b.raw(args[0])), ")".into())
                }),
                (_, "SWITCH", n) if n > 0 => {
                    let result = n % 2 == 0 || n + 1 == args.len();
                    path.unsupported |= !result;
                    result.then(|| {
                        let term = |j: usize| {
                            if j == 0 || (j % 2 == 1 && j + 1 < args.len()) {
                                b.raw(args[j])
                            } else {
                                "BLANK()"
                            }
                        };
                        let mut prefix = (0..n).map(term).collect::<Vec<_>>().join(",");
                        prefix.push(',');
                        let mut suffix = String::new();
                        for j in n + 1..args.len() {
                            suffix.push(',');
                            suffix.push_str(term(j))
                        }
                        Frame::Surround(format!("SWITCH({prefix}"), format!("{suffix})"))
                    })
                }
                (_, "COALESCE", n) if n > 0 => Some(Frame::Surround(
                    format!(
                        "IF(ISBLANK(COALESCE({},BLANK())),",
                        args[..n]
                            .iter()
                            .map(|&a| b.raw(a))
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                    ",BLANK())".into(),
                )),
                (_, "DIVIDE", 2)
                | (_, "AND" | "OR", 1)
                | (_, "SELECTEDVALUE", 1)
                | (_, "LOOKUPVALUE", _)
                | (_, "KEEPFILTERS", _)
                | (_, "CALCULATETABLE", _)
                | (N::TableConstructorExpression, _, _) => {
                    path.unsupported = true;
                    None
                }
                (_, "CALCULATE", _)
                    if matches!(b.kind(child), N::BinaryExpression | N::MembershipExpression) =>
                {
                    // A Boolean filter implies FILTER(ALL(...), ...).
                    path.unsupported = true;
                    None
                }
                _ => None,
            };
            if let Some(frame) = frame {
                path.frames.push(frame)
            }
            self.walk(b, child, positions, path, out, depth + 1)?;
            path.frames.truncate(len);
            path.iterator = iterator;
            path.table_input = table_input;
            path.unsupported = unsupported;
            path.volatile = volatile;
            path.inline_scalar = inline;
        }
        path.parent = parent;
        Ok(())
    }
}

fn scalar(b: &Body<'_>, id: Id, iterator: bool, depth: usize) -> bool {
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

fn unconditional_use(b: &Body<'_>, ret: Id, decl: Id) -> bool {
    b.preorder(ret).any(|id| {
        if b.target(id) != Some(&Target::Variable(decl)) {
            return false;
        }
        let mut n = id;
        while n != ret {
            let Some(parent) = b.bindings.syntax.nodes[n.index()].parent else {
                return false;
            };
            if b.lazy_boolean(parent)
                || !matches!(
                    b.kind(parent),
                    N::ParenthesizedExpression | N::BinaryExpression | N::PrefixUnaryExpression
                )
            {
                return false;
            }
            n = parent;
        }
        true
    })
}

fn supported(f: &dax_semantics::Function) -> bool {
    if f.iteration() == Iteration::None
        && f.filter_effect() == FilterEffect::Unchanged
        && f.returns == Return::Scalar
    {
        return !matches!(f.name, "IFERROR" | "NAMEOF" | "IF.EAGER");
    }
    matches!(
        f.name,
        "ALL"
            | "ALLEXCEPT"
            | "ALLSELECTED"
            | "AVERAGEX"
            | "CALCULATE"
            | "CALCULATETABLE"
            | "CROSSFILTER"
            | "DATESYTD"
            | "FILTER"
            | "KEEPFILTERS"
            | "LOOKUPVALUE"
            | "MAXX"
            | "REMOVEFILTERS"
            | "SAMEPERIODLASTYEAR"
            | "SUMX"
            | "TREATAS"
            | "USERELATIONSHIP"
            | "VALUES"
    )
}
