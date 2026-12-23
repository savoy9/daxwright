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
                N::CallExpression => match (b.call(id), b.args(id).as_slice()) {
                    (
                        "SUM" | "MIN" | "MAX" | "AVERAGE" | "COUNT" | "COUNTBLANK"
                        | "DISTINCTCOUNT" | "SELECTEDVALUE",
                        [col],
                    ) if column(&b, *col) => (),
                    ("LEN", [arg]) => stack.push(*arg),
                    ("COUNTROWS", [t]) if matches!(b.target(*t), Some(Target::Table(_))) => (),
                    ("BLANK", []) => (),
                    _ => return None,
                },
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
        // The stack visits the rightmost reference first.
        for (range, value) in edits {
            result.replace_range(range.start - start..range.end - start, &value);
        }
        Some(result)
    }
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
