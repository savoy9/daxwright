use super::*;
use dax_semantics::{Iteration, Return};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone)]
pub(super) enum Frame {
    Measure {
        table: String,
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
    seen: HashSet<String>,
    active: HashSet<String>,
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
}

pub(super) fn collect(model: &Model, q: &Body<'_>, out: &mut Analysis) -> Result<()> {
    let mut ctx = Collector {
        model,
        query: q,
        overrides: HashSet::new(),
        seen: HashSet::new(),
        active: HashSet::new(),
        visited: 0,
    };
    let mut declarations = vec![];
    for id in q
        .preorder(q.root()?)
        .filter(|&id| q.kind(id) == N::MeasureDefinition)
    {
        let (table, name, _) = declaration(q, id)?;
        if !model
            .tables
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(&table))
            || !ctx.overrides.insert(name.to_lowercase())
        {
            return Err(q.unknown(id, "Missing home table or duplicate query measure."));
        }
        declarations.push(
            q.bindings
                .syntax
                .declaration(id)
                .and_then(|d| d.name.node())
                .ok_or_else(|| q.unknown(id, "Missing measure declaration."))?,
        );
    }
    for reference in out.visual.measures.clone().into_iter().chain(declarations) {
        let listing = reference == out.visual.target;
        ctx.measure(q, reference, &mut Path::default(), out, listing)?;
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
    fn measure(
        &mut self,
        caller: &Body<'_>,
        reference: Id,
        path: &mut Path,
        out: &mut Analysis,
        listing: bool,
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
                if measure.format_string_definition.is_some() {
                    return Err(caller.unknown(reference, "Dynamic measure formats are untested."));
                }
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
                model_body.check_calls(root)?;
                (
                    &model_body,
                    root,
                    id.table.clone(),
                    format!("model:{}", id.name),
                )
            }
            _ => return Err(missing()),
        };
        if !listing && self.seen.contains(&key) {
            return Ok(());
        }
        if listing && path.ids.is_empty() && out.visual.list && body.call(root) != "COUNTROWS" {
            return Err(body.unknown(
                root,
                "Only a count measure is tested in a month-list predicate.",
            ));
        }
        if self.active.len() >= 24 || !self.active.insert(key.clone()) {
            return Err(caller.unknown(reference, "Cyclic or too deep measure path."));
        }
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
        self.walk(body, root, &positions, path, out, listing, 0)?;
        path.frames.pop();
        self.active.remove(&key);
        self.seen.insert(key);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        b: &Body<'_>,
        id: Id,
        positions: &HashMap<Id, u32>,
        path: &mut Path,
        out: &mut Analysis,
        listing: bool,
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
        match b.kind(id) {
            N::CallExpression => {
                let Some(f) =
                    function.filter(|f| f.volatility() == Volatility::Stable && supported(f.name))
                else {
                    return Err(b.unknown(
                        id,
                        "Untested measure function or unknown function behavior.",
                    ));
                };
                if args.len() < f.min_args() || f.max_args().is_some_and(|max| args.len() > max) {
                    return Err(b.unknown(id, "Unsupported function argument count."));
                }
                table = f.returns != Return::Scalar;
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
            N::MembershipExpression => {
                let parts: Vec<_> = b.children(id).collect();
                if !matches!(parts.as_slice(),[lhs,rhs] if matches!(b.target(*lhs),Some(Target::Column{..})) && b.kind(*rhs)==N::TableConstructorExpression && tree.elements(*rhs).all(|e|b.kind(e)==N::LiteralExpression))
                {
                    return Err(b.unknown(
                        id,
                        "Only single-column membership in a literal set is tested.",
                    ));
                }
                children = parts;
            }
            N::ParenthesizedExpression | N::BinaryExpression | N::PrefixUnaryExpression => {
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
                Some(Target::Column { .. }) if path.iterator => (),
                Some(Target::Column { .. } | Target::Table(_) | Target::Keyword) => return Ok(()),
                Some(Target::Variable(d)) if b.kind(*d) == N::VariableDeclaration => {
                    let init = tree
                        .declaration(*d)
                        .and_then(|d| d.initializer)
                        .ok_or_else(|| b.unknown(id, "Unknown variable definition."))?;
                    table = !scalar(b, init, path.iterator, 0);
                }
                _ => return Err(b.unknown(id, "Unresolved or untested reference in measure path.")),
            },
            N::LiteralExpression => (),
            _ => return Err(b.unknown(id, "Untested measure expression.")),
        }
        let parent = path.parent;
        if listing {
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
            let refusal = if (path.iterator || (table && path.table_input)) && out.visual.partial {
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
            path.parent = Some(out.nodes.len());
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
        if reference {
            self.measure(b, id, path, out, listing)?
        }
        if listing {
            path.ids.pop();
        }
        for (i, &child) in children.iter().enumerate() {
            let (iterator, unsupported, len) = (path.iterator, path.unsupported, path.frames.len());
            let table_input = path.table_input;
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
                | (N::TableConstructorExpression | N::RowConstructorExpression, _, _) => {
                    path.unsupported = true;
                    None
                }
                (_, "CALCULATE", _) if b.kind(child) == N::BinaryExpression => {
                    // A Boolean filter implies FILTER(ALL(...), ...).
                    path.unsupported = true;
                    None
                }
                _ => None,
            };
            if let Some(frame) = frame {
                path.frames.push(frame)
            }
            self.walk(b, child, positions, path, out, listing, depth + 1)?;
            path.frames.truncate(len);
            path.iterator = iterator;
            path.table_input = table_input;
            path.unsupported = unsupported;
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

fn supported(name: &str) -> bool {
    matches!(
        name,
        "ABS"
            | "ALL"
            | "ALLEXCEPT"
            | "ALLSELECTED"
            | "AND"
            | "AVERAGEX"
            | "BLANK"
            | "CALCULATE"
            | "CALCULATETABLE"
            | "COALESCE"
            | "COUNTROWS"
            | "CROSSFILTER"
            | "DATE"
            | "DATESYTD"
            | "DAY"
            | "DISTINCTCOUNT"
            | "DIVIDE"
            | "EARLIER"
            | "EDATE"
            | "EOMONTH"
            | "FALSE"
            | "FILTER"
            | "FORMAT"
            | "HASONEVALUE"
            | "IF"
            | "INT"
            | "ISBLANK"
            | "ISFILTERED"
            | "ISINSCOPE"
            | "KEEPFILTERS"
            | "LOOKUPVALUE"
            | "MAX"
            | "MAXX"
            | "MIN"
            | "MOD"
            | "MONTH"
            | "NOT"
            | "OR"
            | "RELATED"
            | "REMOVEFILTERS"
            | "SAMEPERIODLASTYEAR"
            | "SELECTEDVALUE"
            | "SUM"
            | "SUMX"
            | "SWITCH"
            | "TREATAS"
            | "TRUE"
            | "USERELATIONSHIP"
            | "VALUES"
            | "YEAR"
    )
}
