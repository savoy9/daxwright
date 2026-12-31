use super::*;
use dax_semantics::{FilterEffect, Iteration, Kind, Return};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use support::{Grouped, Guard};

mod function;

#[cfg(test)]
#[path = "tests/context_followup.rs"]
mod followup;

pub(super) const MAX_NODES: usize = 10_000;

#[derive(Clone, PartialEq)]
pub(super) enum Operation {
    Call(&'static str, usize),
    ColumnCall(&'static str, String, String),
    Binary(String),
    Unary(String),
    Measure,
    Function,
    Parameter(Id),
    Argument(NodeId),
    Variable(NodeId),
    Syntax(N),
    Item,
}

#[derive(Clone)]
pub(super) enum Frame {
    Function(Rc<function::Invocation>),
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

type Handles = Rc<dyn Fn(Id) -> NodeId>;

struct Collector<'a> {
    model: &'a Model,
    query: &'a Body<'a>,
    handles: HashMap<Option<(String, String)>, Handles>,
    overrides: HashSet<String>,
    query_functions: HashSet<String>,
    query_tables: HashSet<String>,
    active: HashSet<String>,
    definitions: HashMap<Dependency, Stability>,
    visited: usize,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Dependency {
    Measure(String),
    Function(String),
    Local(Option<String>, Id),
}

const MISSING_BODY: &str =
    "Measure expression unavailable. Reading deployed definitions requires Write permission.";

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Stability {
    #[default]
    Stable,
    Unknown,
    Missing,
    Volatile,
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
    stability: Stability,
    partial: bool,
    inline_scalar: bool,
}

pub(super) fn collect(model: &Model, q: &Body<'_>, out: &mut Analysis) -> Result<()> {
    let mut ctx = Collector {
        model,
        query: q,
        handles: HashMap::new(),
        overrides: HashSet::new(),
        query_functions: HashSet::new(),
        query_tables: HashSet::new(),
        active: HashSet::new(),
        definitions: HashMap::new(),
        visited: 0,
    };
    for id in q.preorder(q.root()?) {
        if q.kind(id) == N::MeasureDefinition {
            let (_, name, _) = declaration(q, id)?;
            ctx.overrides.insert(name.to_lowercase());
        } else if matches!(
            q.kind(id),
            N::FunctionDefinition | N::TableDefinition | N::QueryVariableDefinition
        ) && let Some(decl) = q.bindings.syntax.declaration(id)
        {
            let name = if let Some(n) = decl.name.node() {
                q.name(n)
            } else if let Some(t) = decl.name.token() {
                q.bindings.syntax.tokens[t.index()]
                    .value_text(q.text)
                    .into_owned()
            } else {
                continue;
            };
            if q.kind(id) == N::FunctionDefinition {
                ctx.query_functions.insert(name.to_lowercase());
            } else {
                ctx.query_tables.insert(name.to_lowercase());
            }
        }
    }
    let target = out.visual.target;
    let path = &mut Path::default();
    path.stability = ctx.context_stability(q, &out.visual.filters);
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

// For named projections the binder gives us the label, not its value.
// Follow just the matching expression, not all its siblings in the row.
fn column_producer(b: &Body<'_>, decl: Id) -> Option<Id> {
    let tree = &b.bindings.syntax;
    if b.kind(decl) == N::ColumnDefinition {
        return tree.declaration(decl)?.initializer;
    }
    let producer =
        std::iter::successors(Some(decl), |id| tree.nodes[id.index()].parent).find(|&id| {
            matches!(
                b.kind(id),
                N::CallExpression | N::TableConstructorExpression
            )
        })?;
    if producer == decl || b.kind(producer) == N::TableConstructorExpression {
        return Some(producer);
    }
    let mut slots = tree.argument_slots(producer);
    slots.find(|&slot| slot == Some(decl))?;
    slots.next()?
}

impl Collector<'_> {
    // Check the *consumer* even when probing its table argument. A plain
    // COUNTROWS consumes that table directly. For an X iterator, changing
    // the grouped filter anywhere in the body can change the input bag.
    fn preserves_pair(
        &self,
        b: &Body<'_>,
        grouped: Option<Grouped>,
        args: &[Id],
        pair: &[Target; 2],
    ) -> bool {
        match grouped {
            Some(Grouped::Direct) => return true,
            Some(Grouped::CheckBody) => (),
            None => return false,
        }
        let [input, body] = args[..] else {
            return false;
        };
        rows::Source::table(self.model, b, input).is_some_and(|s| s.preserves_pair(pair))
            && self.grouped_scalar(b, body)
            && b.preorder(input).all(|id| {
                // The predicate and ranking expressions choose which rows
                // reach the consumer, even when the keys are unchanged.
                let table = match b.call(id) {
                    "FILTER" => 0,
                    "TOPN" => 1,
                    _ => return true,
                };
                b.args(id)
                    .iter()
                    .enumerate()
                    .all(|(i, &arg)| i == table || self.grouped_scalar(b, arg))
            })
    }

    fn grouped_scalar(&self, b: &Body<'_>, body: Id) -> bool {
        b.preorder(body).all(|n| match b.target(n) {
            Some(Target::Measure(m)) => {
                // A copied model expression would bind to the query
                // override instead of the deployed measure checked here.
                if self.overrides.contains(&m.name.to_lowercase()) {
                    return false;
                }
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

    fn context_stability(&mut self, b: &Body<'_>, roots: &[Id]) -> Stability {
        roots
            .iter()
            .map(|&id| self.volatility(b, id, 0))
            .max()
            .unwrap_or_default()
    }

    fn volatility(&mut self, b: &Body<'_>, root: Id, depth: usize) -> Stability {
        use Stability::*;
        if depth > 32 {
            return Volatile;
        }
        let mut result = Stable;
        for id in b.preorder(root) {
            if b.kind(id) == N::CallExpression
                && !matches!(
                    b.target(id),
                    Some(Target::Function(_) | Target::QueryFunction(_))
                )
            {
                match lookup(b.call(id)).map(|f| f.volatility()) {
                    Some(Volatility::Volatile) => return Volatile,
                    Some(Volatility::Stable) => (),
                    _ => result = result.max(Unknown),
                }
            }
            let Some(target) = b.target(id) else { continue };
            let key = match target {
                Target::Measure(m) => Dependency::Measure(m.name.clone()),
                Target::Function(name) => Dependency::Function(name.clone()),
                Target::Variable(decl)
                | Target::QueryMeasure(decl)
                | Target::QueryFunction(decl)
                | Target::QueryColumn(decl)
                    if *decl != id =>
                {
                    let owner = match &b.source {
                        Source::Model {
                            object, property, ..
                        } => Some(format!("{property}:{object}")),
                        _ => None,
                    };
                    Dependency::Local(owner, *decl)
                }
                _ => continue,
            };
            let state = if let Some(&cached) = self.definitions.get(&key) {
                cached
            } else {
                // A cycle cannot establish stability.
                self.definitions.insert(key.clone(), Volatile);
                let state = match &key {
                    Dependency::Local(_, decl) => {
                        let init = if matches!(target, Target::QueryColumn(_)) {
                            column_producer(b, *decl)
                        } else {
                            b.bindings
                                .syntax
                                .declaration(*decl)
                                .and_then(|d| d.initializer)
                        };
                        init.map_or(Volatile, |init| self.volatility(b, init, depth + 1))
                    }
                    Dependency::Measure(_) | Dependency::Function(_) => {
                        self.model_volatility(target, depth + 1)
                    }
                };
                self.definitions.insert(key, state);
                state
            };
            result = result.max(state);
            if result == Volatile {
                return Volatile;
            }
        }
        result
    }

    fn model_volatility(&mut self, target: &Target, depth: usize) -> Stability {
        let (expression, kind, table, object, property) = match target {
            Target::Measure(m) => (
                self.model
                    .tables
                    .iter()
                    .find(|t| t.name == m.table)
                    .and_then(|t| t.measures.iter().find(|c| c.name == m.name))
                    .and_then(|m| m.expression.as_ref()),
                SourceKind::Measure,
                Some(m.table.clone()),
                &m.name,
                "measure.expression",
            ),
            Target::Function(name) => (
                self.model
                    .functions
                    .iter()
                    .find(|f| &f.name == name)
                    .and_then(|f| f.expression.as_ref()),
                SourceKind::UdfBody,
                None,
                name,
                "function.expression",
            ),
            _ => unreachable!(),
        };
        let Some(e) = expression else {
            return Stability::Missing;
        };
        let body = Body {
            text: e.text(),
            bindings: bind(self.model, e.text(), kind, table.as_deref()),
            source: Source::Model {
                table,
                object: object.clone(),
                property: property.into(),
            },
            expression: Some(e),
        };
        body.root()
            .map_or(Stability::Volatile, |r| self.volatility(&body, r, depth))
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
                let e = measure
                    .expression
                    .as_ref()
                    .ok_or_else(|| caller.unknown(reference, MISSING_BODY))?;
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
                if self.function_override(&model_body, root) {
                    return Err(caller.unknown(
                        reference,
                        "Copying this model body would capture a query override.",
                    ));
                }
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
        // All query measures share one syntax tree. Repeated calls to a
        // model measure likewise share the same source and preorder.
        let source = match &body.source {
            Source::Model { table, object, .. } => {
                Some((table.clone().unwrap_or_default(), object.clone()))
            }
            _ => None,
        };
        let unit = body.root()?;
        let handle = self
            .handles
            .entry(source)
            .or_insert_with(|| {
                let positions: HashMap<_, _> = body
                    .preorder(unit)
                    .enumerate()
                    .map(|(i, id)| (id, i as u32))
                    .collect();
                let node = NodeId::for_source(body.text);
                Rc::new(move |id| node(positions[&id]))
            })
            .clone();
        path.frames.push(Frame::Measure {
            table,
            body: Rc::from(body.raw(root)),
            start: body.range(root).start,
            occurrence: 0..0,
        });
        let result = self.walk(body, root, &*handle, path, out, 0);
        path.frames.pop();
        result
    }

    fn walk(
        &mut self,
        b: &Body<'_>,
        id: Id,
        handle: &dyn Fn(Id) -> NodeId,
        path: &mut Path,
        out: &mut Analysis,
        depth: usize,
    ) -> Result<()> {
        self.visited += 1;
        if self.visited > MAX_NODES || depth > 64 || path.frames.len() > 80 {
            return Err(b.unknown(id, "Probe analysis exceeded the supported path size."));
        }
        let tree = &b.bindings.syntax;
        let name = b.call(id);
        let args = b.args(id);
        let function = lookup(name);
        let row_support = support::rows(name, args.len());
        let row_context = path.iterator || path.inline_scalar;
        let mut table = false;
        let mut children = vec![];
        let mut reference = false;
        let udf = b.kind(id) == N::CallExpression
            && matches!(
                b.target(id),
                Some(Target::Function(_) | Target::QueryFunction(_))
            );
        let mut problem = None;
        match b.kind(id) {
            N::CallExpression => {
                table = if udf {
                    !scalar(self.model, b, id, row_context, 0)
                } else {
                    function.is_some_and(|f| !matches!(f.returns, Return::Scalar | Return::Unknown))
                };
                if !udf {
                    children = args.clone();
                }
            }
            N::VariableExpression => {
                table = !scalar(self.model, b, id, row_context, 0);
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
                table = !scalar(self.model, b, id, row_context, 0);
                children.extend(b.children(id))
            }
            N::TableConstructorExpression | N::RowConstructorExpression => {
                table = true;
                children.extend(tree.elements(id));
            }
            N::QualifiedName | N::BracketedName | N::IdentifierName | N::QuotedName => {
                match b.target(id) {
                    // The parent owns the @ token. The bare name is not a replayable expression.
                    Some(Target::QueryParameter(_)) => return Ok(()),
                    Some(Target::Parameter(_)) => (),
                    Some(Target::Measure(_) | Target::QueryMeasure(_)) => reference = true,
                    Some(Target::Table(_)) if path.table_input => table = true,
                    Some(Target::Column { .. } | Target::QueryColumn(_)) if row_context => {}
                    Some(
                        Target::Column { .. }
                        | Target::QueryColumn(_)
                        | Target::Table(_)
                        | Target::Keyword,
                    ) => return Ok(()),
                    Some(Target::Variable(d)) => {
                        let init = tree
                            .declaration(*d)
                            .and_then(|d| d.initializer)
                            .ok_or_else(|| b.unknown(id, "Unknown variable definition."))?;
                        table = !scalar(self.model, b, init, row_context, 0);
                    }
                    _ => problem = Some(b.unknown(id, "Cannot resolve this reference.")),
                }
            }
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
            let operation = if reference {
                Operation::Measure
            } else if udf {
                Operation::Function
            } else if let Some(Target::Parameter(decl)) = b.target(id) {
                Operation::Parameter(*decl)
            } else if let Some(Target::Variable(decl)) = b.target(id)
                && let Some(init) = tree.declaration(*decl).and_then(|d| d.initializer)
            {
                Operation::Variable(handle(init))
            } else {
                match b.kind(id) {
                    N::CallExpression
                        if support::column(name).track
                            && let [arg] = args.as_slice()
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
                    N::PrefixUnaryExpression => Operation::Unary(
                        items::operator(b, id)
                            .unwrap_or_default()
                            .to_ascii_uppercase(),
                    ),
                    kind => Operation::Syntax(kind),
                }
            };
            out.operations.push(operation);
            path.ids.push(handle(id));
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
            if path.iterator && row_support.check_nested {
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
            let volatility = self.volatility(b, id, 0).max(path.stability);
            let gap = path.frames.iter().find_map(|frame| match frame {
                Frame::Function(call) => call.gap,
                _ => None,
            });
            let refusal = if let Some(message) = gap {
                Some(b.reject(id, "probe-function", message))
            } else if problem.is_some() {
                problem
            } else if volatility == Stability::Missing {
                Some(b.unknown(id, MISSING_BODY))
            } else if volatility == Stability::Volatile {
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
            if volatility == Stability::Unknown {
                out.unclassified.insert(at);
            }
            path.parent = Some(at);
            // A finding or a selected subtree can be returned without its
            // caller. Keep the bindings in scope, but not across a measure.
            let bindings = path
                .frames
                .iter()
                .rev()
                .skip_while(|frame| !matches!(frame, Frame::Measure { .. }))
                .nth(1)
                .and_then(|frame| match frame {
                    Frame::Function(call) => Some(call.bindings.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            out.nodes.push(ProbeNode {
                bindings,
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
        if udf {
            self.function(b, id, handle, path, out, depth)?;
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
            variable_demand(b, id, &children, |filters| {
                out.visual.grouping.as_ref().is_some_and(|groups| {
                    !groups.columns.is_empty() && groups.partial_context(self.model, b, filters)
                })
            })
        } else {
            HashMap::new()
        };
        let supported = function.is_some_and(|f| support::supports_arguments(f, args.len()));
        for (i, &child) in children.iter().enumerate() {
            let (iterator, unsupported, len) = (path.iterator, path.unsupported, path.frames.len());
            let table_input = path.table_input;
            let keep_filter = path.keep_filter;
            let stability = path.stability;
            let partial = path.partial;
            let inline = path.inline_scalar;
            let argument = function.and_then(|f| f.argument(i, args.len()));
            let role = argument.map(|a| a.kind);
            let column = matches!(
                b.target(child),
                Some(Target::Column { .. } | Target::QueryColumn(_))
            );
            // SUM and VALUES take column references, not per-row values,
            // even when the call happens to be inside another iterator.
            if matches!(
                role,
                Some(Kind::Column | Kind::GroupBy | Kind::TableOrColumnRef | Kind::DateSet)
            ) && column
            {
                continue;
            }
            let effect = function.map(|f| f.filter_effect());
            if b.kind(id) == N::CallExpression {
                path.inline_scalar &= role == Some(Kind::Scalar);
                // A diagnostic measure read is not a literal fiscal year end.
                path.unsupported |= !supported || argument.is_some_and(|a| a.name == "YearEndDate");
                if matches!(name, "CALCULATE" | "CALCULATETABLE")
                    && (i == 0 || b.call(child) == "KEEPFILTERS")
                    && let Some(groups) = &out.visual.grouping
                    && !groups.columns.is_empty()
                {
                    path.partial |= groups.partial_context(self.model, b, &args[1..]);
                }
                path.stability = path.stability.max(match (effect, i) {
                    (Some(FilterEffect::Calculate | FilterEffect::Period), 0) => {
                        self.context_stability(b, &args[1..])
                    }
                    _ => match function.map(|f| f.iteration()) {
                        Some(Iteration::Rows { table, expressions })
                            if expressions.contains(&i) =>
                        {
                            args.get(table)
                                .map(|&a| self.volatility(b, a, 0))
                                .unwrap_or_default()
                        }
                        _ => Stability::Stable,
                    },
                });
            }
            let slot = matches!(name, "CALCULATE" | "CALCULATETABLE") && i > 0;
            let filter = slot || (name == "KEEPFILTERS" && keep_filter.is_some());
            path.keep_filter = (slot && b.call(child) == "KEEPFILTERS").then_some(id);
            if path.keep_filter.is_some() {
                path.stability = path.stability.max(self.context_stability(b, &args[1..]));
            }
            path.table_input = (i == 0 && row_support.table_input)
                || (filter
                    && (support::filter_table(b.call(child), keep_filter.is_some())
                        || matches!(b.target(child), Some(Target::Table(_)))));
            let predicate = filter && scalar(self.model, b, child, true, 0);
            let iterator_body = matches!(
                function.map(|f| f.iteration()),
                Some(Iteration::Rows { expressions, .. }) if expressions.contains(&i)
            );
            if (predicate || iterator_body || path.table_input || path.keep_filter.is_some())
                && let Some(visual::Partial::Split(pair)) = &out.visual.partial
            {
                path.partial |=
                    iterator || !self.preserves_pair(b, row_support.grouped, &args, pair);
            }
            if predicate || iterator_body {
                path.iterator = true;
                if iterator_body && let Some(groups) = &out.visual.grouping {
                    path.partial |= groups.partial_input(self.model, b, args[0]);
                }
                let source = if predicate {
                    rows::Source::predicate(self.model, b, child)
                } else {
                    row_support
                        .capture
                        .and_then(|kind| rows::Source::iterator(self.model, b, id, kind))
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
                && column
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
                path.stability = path.stability.max(self.context_stability(b, &tests));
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
                                Some(Demand::When {
                                    marker,
                                    check_rows,
                                    partial,
                                }) => {
                                    path.stability = path.stability.max(self.volatility(b, id, 0));
                                    path.partial |= partial;
                                    if iterator && *check_rows {
                                        path.frames.push(Frame::CheckRows);
                                    }
                                    let scope = return_scope(
                                        &b.text[start..b.range(*children.last().unwrap()).start],
                                    );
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
                            return_scope(&b.text[start..end])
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
            self.walk(b, child, handle, path, out, depth + 1)?;
            path.frames.truncate(len);
            path.iterator = iterator;
            path.table_input = table_input;
            path.keep_filter = keep_filter;
            path.unsupported = unsupported;
            path.stability = stability;
            path.partial = partial;
            path.inline_scalar = inline;
        }
        path.parent = parent;
        Ok(())
    }
}

fn return_scope(text: &str) -> String {
    let mut scope = text.to_owned();
    if !text.ends_with(char::is_whitespace) {
        scope.push(' ');
    }
    scope
}

fn simple_scalar(b: &Body<'_>, id: Id) -> bool {
    !matches!(
        b.target(id),
        Some(Target::Unknown | Target::Unresolved | Target::Ambiguous)
    ) && (b.kind(id) != N::CallExpression || support::grouped_scalar(b.call(id)))
}

pub(super) fn scalar(model: &Model, b: &Body<'_>, id: Id, row_context: bool, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    let tree = &b.bindings.syntax;
    match b.kind(id) {
        N::CallExpression => match b.target(id) {
            Some(Target::Function(_) | Target::QueryFunction(_)) => {
                function::scalar_call(model, b, id, row_context, depth + 1)
            }
            _ => lookup(b.call(id)).is_some_and(|f| f.returns == Return::Scalar),
        },
        N::BinaryExpression
        | N::PrefixUnaryExpression
        | N::MembershipExpression
        | N::LiteralExpression => true,
        N::ParenthesizedExpression => tree
            .expression(id)
            .is_some_and(|e| scalar(model, b, e, row_context, depth + 1)),
        N::VariableExpression => tree
            .return_expression(id)
            .is_some_and(|e| scalar(model, b, e, row_context, depth + 1)),
        _ => match b.target(id) {
            Some(Target::Measure(_) | Target::QueryMeasure(_) | Target::Parameter(_)) => true,
            Some(Target::Column { .. } | Target::QueryColumn(_)) => row_context,
            Some(Target::Variable(d)) => tree
                .declaration(*d)
                .and_then(|d| d.initializer)
                .is_some_and(|e| scalar(model, b, e, row_context, depth + 1)),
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
    let guard = match (support::guard(name)?, i) {
        (Guard::If | Guard::And, 1) => first.to_owned(),
        (Guard::If, 2) | (Guard::Or, 1) => {
            return Some((
                Frame::Surround(format!("IF({first},BLANK(),"), ")".into()),
                tests,
            ));
        }
        (Guard::IfError, 1) => format!("ISERROR({first})"),
        (Guard::Divide, 2) => {
            tests.push(args[1]);
            format!("NOT ISBLANK({first}) && ({})=0", b.raw(args[1]))
        }
        (Guard::SelectedValue, 1) => format!("NOT HASONEVALUE({first})"),
        (Guard::ContainsRow, 1) => format!("NOT ISEMPTY({first})"),
        (Guard::Coalesce, _) => {
            tests = args[..i].to_vec();
            let prior = tests
                .iter()
                .map(|&a| b.raw(a))
                .collect::<Vec<_>>()
                .join(",");
            format!("ISBLANK(COALESCE({prior},BLANK()))")
        }
        (Guard::Switch, 2..) => {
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
    When {
        marker: String,
        check_rows: bool,
        partial: bool,
    },
}

// Walk backwards from RETURN. One eager use suffices. Otherwise every use
// needs a marker: a missing path could be the only one taken. Only markers,
// never the initializer, cross context transitions on the way to a use.
fn variable_demand(
    b: &Body<'_>,
    id: Id,
    children: &[Id],
    partial_context: impl Fn(&[Id]) -> bool,
) -> HashMap<Id, Demand> {
    let mut uses = HashMap::new();
    let mut constants = Vec::new();
    for n in b.preorder(id) {
        if let Some(Target::Variable(decl)) = b.target(n) {
            *uses.entry(*decl).or_insert(0) += 1;
        }
        if b.call(n) == "DIVIDE"
            && let Some(fallback) = b.bindings.syntax.arguments(n).nth(2)
        {
            constants.push(fallback);
        }
    }
    let mut demand = HashMap::new();
    let mut guards: HashMap<Id, Vec<String>> = HashMap::new();
    let mut row_guards = HashSet::new();
    let mut partial_guards = HashSet::new();
    let declarations: Vec<_> = b.bindings.syntax.declarations(id).collect();
    for (i, &root) in children.iter().enumerate().rev() {
        if let Some(decl) = declarations.get(i)
            && !matches!(demand.get(decl), Some(Demand::Always))
        {
            continue;
        }
        let mut pending = vec![(root, Vec::new(), false, false, false)];
        while let Some((n, frames, conditional, in_if, partial)) = pending.pop() {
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
                    if partial {
                        partial_guards.insert(*decl);
                    }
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
                            && support::supports_arguments(f, args.len())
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
                let mut split = partial;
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
                    split |= b.call(n) == "CALCULATE" && partial_context(&args[1..]);
                }
                pending.push((
                    arg,
                    path,
                    guarded,
                    in_if || (b.call(n) == "IF" && i > 0),
                    split,
                ));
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
            demand.insert(
                decl,
                Demand::When {
                    marker,
                    check_rows,
                    partial: partial_guards.contains(&decl),
                },
            );
        }
    }
    // Even a second, eager use cannot make it safe to substitute a
    // measure into a constant fallback. Follow aliases back to their VARs.
    let mut visited = HashSet::new();
    while let Some(root) = constants.pop() {
        for n in b.preorder(root) {
            if let Some(Target::Variable(decl)) = b.target(n)
                && visited.insert(*decl)
                && let Some(init) = b
                    .bindings
                    .syntax
                    .declaration(*decl)
                    .and_then(|d| d.initializer)
            {
                demand.remove(decl);
                constants.push(init);
            }
        }
    }
    demand
}
