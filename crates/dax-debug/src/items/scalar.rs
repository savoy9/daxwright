//! Closed scalar captures. Do not copy a piece of DAX that might still
//! invoke a measure under the active group, even if the root reconciles.
use super::*;
use std::ops::Range;

fn body<'a>(model: &Model, text: &'a str, table: Option<&str>) -> Body<'a> {
    Body {
        text,
        bindings: bind(model, text, SourceKind::Measure, table),
        expression: None,
        source: Source::Dax,
    }
}

fn column(b: &Body<'_>, id: Id) -> bool {
    b.kind(id) == N::QualifiedName && matches!(b.target(id), Some(Target::Column { .. }))
}

// The format itself is a terminal result, not a format to apply to the
// captured number. Only copy literal arms over a direct column selection.
pub(super) fn format_expression(model: &Model, text: &str) -> Option<String> {
    let b = body(model, text, None);
    let root = b.bindings.syntax.expression(b.root().ok()?)?;
    let [test, yes, no] = *b.args(root).as_slice() else {
        return None;
    };
    let [lhs, rhs] = *b.children(test).collect::<Vec<_>>().as_slice() else {
        return None;
    };
    let [col] = *b.args(lhs).as_slice() else {
        return None;
    };
    (b.call(root) == "IF"
        && b.kind(test) == N::BinaryExpression
        && matches!(operator(&b, test), Some("=" | "=="))
        && b.call(lhs) == "SELECTEDVALUE"
        && column(&b, col)
        && [rhs, yes, no]
            .iter()
            .all(|&n| b.kind(n) == N::LiteralExpression))
    .then(|| b.raw(root).into())
}

struct Expansion<'a> {
    model: &'a Model,
    overrides: &'a HashSet<String>,
    remaining: usize,
    iterator: bool,
}

impl Expansion<'_> {
    fn expand(
        &mut self,
        text: &str,
        table: &str,
        replacement: Option<(Range<usize>, &str)>,
        depth: usize,
    ) -> Option<String> {
        if depth > 24 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(text.len())?;
        let b = body(self.model, text, Some(table));
        let root = b.bindings.syntax.expression(b.root().ok()?)?;
        let iterator = self.iterator && depth == 0;
        let mut stack = vec![root];
        let mut edits = vec![];
        let mut found = replacement.is_none();
        while let Some(id) = stack.pop() {
            if let Some((range, value)) = &replacement
                && b.range(id) == *range
            {
                edits.push((range.clone(), format!("({value})")));
                found = true;
                continue;
            }
            match b.kind(id) {
                N::LiteralExpression => (),
                N::ParenthesizedExpression | N::PrefixUnaryExpression => {
                    stack.extend(b.children(id))
                }
                N::BinaryExpression if matches!(operator(&b, id), Some("+" | "-" | "*" | "/")) => {
                    stack.extend(b.children(id))
                }
                N::BinaryExpression
                    if iterator
                        && matches!(
                            operator(&b, id),
                            Some("=" | "==" | "<>" | "<" | ">" | "<=" | ">=")
                        ) =>
                {
                    stack.extend(b.children(id))
                }
                N::VariableExpression if iterator => {
                    let tree = &b.bindings.syntax;
                    for decl in tree.declarations(id) {
                        stack.push(tree.declaration(decl)?.initializer?);
                    }
                    stack.push(tree.return_expression(id)?);
                }
                N::IdentifierName
                    if iterator && matches!(b.target(id), Some(Target::Variable(_))) => {}
                N::CallExpression => match (b.call(id), b.args(id).as_slice()) {
                    (
                        "SUM" | "MIN" | "MAX" | "AVERAGE" | "COUNT" | "COUNTBLANK"
                        | "DISTINCTCOUNT" | "SELECTEDVALUE",
                        [col],
                    ) if column(&b, *col) => (),
                    ("LEN", [arg]) => stack.push(*arg),
                    ("COUNTROWS", [t]) if matches!(b.target(*t), Some(Target::Table(_))) => (),
                    ("BLANK", []) => (),
                    ("SUMX" | "AVERAGEX" | "MAXX", [input, expr]) if iterator => {
                        let mut domain = *input;
                        while b.call(domain) == "FILTER" {
                            let [base, test] = *b.args(domain).as_slice() else {
                                return None;
                            };
                            if b.preorder(test)
                                .any(|n| matches!(b.target(n), Some(Target::Measure(_))))
                            {
                                return None;
                            }
                            stack.push(test);
                            domain = base;
                        }
                        let [col] = *b.args(domain).as_slice() else {
                            return None;
                        };
                        if !matches!(b.call(domain), "VALUES" | "DISTINCT") || !column(&b, col) {
                            return None;
                        }
                        stack.push(*expr);
                    }
                    ("CALCULATE", [arg]) if iterator => stack.push(*arg),
                    ("IF", [test, yes, no]) if iterator => {
                        if b.preorder(*test)
                            .any(|n| matches!(b.target(n), Some(Target::Measure(_))))
                        {
                            return None;
                        }
                        stack.extend([*test, *yes, *no]);
                    }
                    _ => return None,
                },
                N::QualifiedName if iterator && column(&b, id) => (),
                N::BracketedName | N::QualifiedName => {
                    let Some(Target::Measure(m)) = b.target(id) else {
                        return None;
                    };
                    if self.overrides.contains(&m.name.to_lowercase()) {
                        return None;
                    }
                    let e = self
                        .model
                        .tables
                        .iter()
                        .find(|t| t.name == m.table)?
                        .measures
                        .iter()
                        .find(|v| v.name == m.name)?
                        .expression
                        .as_ref()?;
                    let inner = self.expand(e.text(), &m.table, None, depth + 1)?;
                    edits.push((b.range(id), format!("CALCULATE({inner})")));
                }
                _ => return None,
            }
        }
        if !found {
            return None;
        }
        let mut result = b.raw(root).to_owned();
        let start = b.range(root).start;
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        for (range, value) in edits {
            result.replace_range(range.start - start..range.end - start, &value);
        }
        Some(result)
    }
}

pub(super) fn iterator(model: &Model, a: &Analysis, call: &Call) -> Option<Analysis> {
    let original = &a.nodes[call.start..call.end];
    if call.depth != 0
        || !matches!(
            a.operations.get(original[0].path.last()?),
            Some(context::Operation::Call("SUMX" | "AVERAGEX" | "MAXX", 2))
        )
    {
        return None;
    }
    let text = &original[0].expression;
    let b = body(model, text, Some(&call.table));
    // A row of the group itself can select a different item on transition.
    // Group writes and arbitrary CALCULATE filters are not in this grammar.
    if b.preorder(b.root().ok()?).any(|id| {
        matches!(b.target(id),
                Some(Target::Column { table, .. }) if groups(model).any(|g| g.name == *table))
    }) {
        return None;
    }
    let expanded = Expansion {
        model,
        overrides: &a.overrides,
        remaining: 65536,
        iterator: true,
    }
    .expand(text, &call.table, None, 0)?;
    if !closed(model, &expanded) {
        return None;
    }
    // Collect contexts again *after* expansion: the inputs, branch markers,
    // variable prefixes and reconstruction spans must all use the closed body.
    let query = format!(r#"EVALUATE ROW("v",{expanded})"#);
    let inline = analyze_query(
        model,
        &query,
        &Cell {
            result_set: 0,
            column: "[v]".into(),
            row: Default::default(),
        },
    )
    .ok()?;
    if inline.nodes.len() != original.len() {
        return None;
    }
    // Each measure reference becomes exactly one CALCULATE around its
    // original children. Require the same ordered tree, not a text match.
    for (old, new) in original.iter().zip(&inline.nodes) {
        let before = a.operations.get(old.path.last()?)?;
        let after = inline.operations.get(new.path.last()?)?;
        if old.parent != new.parent
            || !matches!(
                (before, after),
                (
                    context::Operation::Measure,
                    context::Operation::Call("CALCULATE", 1)
                ) | (
                    context::Operation::Variable(_),
                    context::Operation::Variable(_)
                )
            ) && before != after
        {
            return None;
        }
    }
    Some(inline)
}

pub(super) fn closed(model: &Model, text: &str) -> bool {
    let b = body(model, text, None);
    b.root().is_ok()
        && b.bindings.measures().next().is_none()
        && b.bindings.syntax.references(text).all(|r| {
            matches!(
                b.target(r.node),
                Some(
                    Target::Builtin(_)
                        | Target::Column { .. }
                        | Target::Table(_)
                        | Target::Variable(_)
                        | Target::Keyword
                )
            )
        })
}

pub(super) fn capture(
    model: &Model,
    analysis: &Analysis,
    call: &Call,
    at: usize,
) -> Option<(String, String)> {
    let mut expand = Expansion {
        model,
        overrides: &analysis.overrides,
        remaining: 65536,
        iterator: false,
    };
    let mut rebuilt = format!("{}captured", analysis.prefix);
    let mut value = analysis.nodes[at].expression.clone();
    for (depth, frame) in analysis.frames[at][call.depth..].iter().rev().enumerate() {
        let Frame::Measure {
            table: Some(table),
            body,
            occurrence,
            ..
        } = frame
        else {
            return None;
        };
        if depth == 0 {
            value = expand.expand(&value, table, None, 0)?;
        }
        value = format!("CALCULATE({value})");
        let original = expand.expand(body, table, Some((occurrence.clone(), &rebuilt)), 0)?;
        rebuilt = format!("CALCULATE({original})");
    }
    Some((value, rebuilt))
}
