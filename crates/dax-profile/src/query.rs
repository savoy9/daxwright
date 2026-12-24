use crate::{Comparison, Request};
use dax_core::{NodeKind, TokenKind};
use dax_live::{Dax, Edits, LiveModel, Query};
use dax_model::Model;
use dax_semantics::{Target, bind_query};

const INVALID: &str = "Expected a read-only DAX query with complete EVALUATE statements.";
const PROJECTION: &str = "Specify one unique projected alias or direct measure reference in ROW, SUMMARIZECOLUMNS, SUMMARIZE, SELECTCOLUMNS or ADDCOLUMNS. Keep at least one output.";

// Remove a whole name/expression pair, never replace the measure everywhere:
// other projections, filters and query-scoped definitions must stay intact.
fn without(text: &str, requested: &str) -> Result<String, String> {
    let b = bind_query(&Model::default(), text);
    let tree = &b.syntax;
    let mut found = None;
    for statement in tree
        .children(tree.root().ok_or(INVALID)?)
        .iter()
        .filter_map(|c| c.node())
    {
        if tree.nodes[statement.index()].kind != NodeKind::EvaluateStatement {
            continue;
        }
        let mut call = tree.expression(statement).ok_or(INVALID)?;
        // Follow only the result table, not projections nested in filters or scalars.
        for _ in 0..64 {
            let next = match (tree.nodes[call.index()].kind, b.target(call)) {
                (_, Some(Target::Variable(d))) => tree.declaration(*d).and_then(|d| d.initializer),
                (NodeKind::VariableExpression, _) => tree.return_expression(call),
                (NodeKind::ParenthesizedExpression, _) => tree.expression(call),
                (_, Some(Target::Builtin("TOPN"))) => tree.arguments(call).nth(1),
                (_, Some(Target::Builtin("FILTER" | "CALCULATETABLE"))) => {
                    tree.arguments(call).next()
                }
                _ => break,
            };
            call = next.ok_or(PROJECTION)?;
        }
        let Some(Target::Builtin(name)) = b.target(call) else {
            continue;
        };
        let minimum = match *name {
            "ROW" => 0,
            "SUMMARIZECOLUMNS" => 0,
            "SUMMARIZE" | "SELECTCOLUMNS" | "ADDCOLUMNS" => 1,
            _ => continue,
        };
        let args: Vec<_> = tree.arguments(call).map(|a| tree.trimmed_span(a)).collect();
        let mut i = minimum;
        while i + 1 < args.len() {
            let alias = args[i];
            let Some(token) = tree
                .tokens
                .iter()
                .find(|t| t.span == alias && t.kind == TokenKind::StringLiteralToken)
            else {
                i += 1;
                continue;
            };
            let body = args[i + 1];
            if token.value_text(text).eq_ignore_ascii_case(requested)
                || (requested.ends_with(']') && body.text(text).eq_ignore_ascii_case(requested))
            {
                if found.is_some() || args.len() == minimum + 2 {
                    return Err(PROJECTION.into());
                }
                found = Some(if let Some(next) = args.get(i + 2) {
                    alias.start..next.start
                } else {
                    args[i - 1].end()..body.end()
                });
            }
            i += 2;
        }
    }
    let range = found.ok_or(PROJECTION)?;
    let mut query = text.to_owned();
    query.replace_range(range.start as usize..range.end as usize, "");
    Ok(query)
}

pub fn prepare<'a>(
    request: &Request<'a>,
    live: Option<&LiveModel>,
) -> Result<Vec<Query<'a>>, String> {
    let plain = Edits::default();
    let edits = match request.edits {
        Some(folder) => Edits::between(live.ok_or("Missing live metadata.")?, folder).map_err(
            |_| "Cannot apply these edits. Check the TMDL and deploy structural changes first.",
        )?,
        None => Edits::default(),
    };
    let prepare = |query: &str, edits: &Edits<'a>| {
        Query::prepare(Dax::Query(query), edits).map_err(|_| INVALID.to_owned())
    };
    let query = request.query;
    match request.comparison {
        Comparison::Single => Ok(vec![prepare(query, &edits)?]),
        Comparison::Query(other) => Ok(vec![prepare(query, &plain)?, prepare(other, &edits)?]),
        Comparison::Without(alias) => {
            let baseline = prepare(query, &edits)?;
            Ok(vec![baseline, prepare(&without(query, alias)?, &edits)?])
        }
        Comparison::Equiv { left, right } => {
            if right.is_some() == request.edits.is_some() {
                return Err("Supply either a right expression or --edits with --equiv.".into());
            }
            Ok(vec![
                prepare(&dax_test::substitute(query, left)?, &plain)?,
                prepare(&dax_test::substitute(query, right.unwrap_or(left))?, &edits)?,
            ])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_one_output_not_a_filter_or_dependent_expression() {
        let query =
            r#"EVALUATE SUMMARIZECOLUMNS('T'[Group], FILTER('T', [M]>0), "x", [M], "y", [M]+1)"#;
        let reduced = without(query, "[M]").unwrap();
        assert_eq!(
            reduced,
            r#"EVALUATE SUMMARIZECOLUMNS('T'[Group], FILTER('T', [M]>0), "y", [M]+1)"#
        );
        assert!(without(query, "y").unwrap().ends_with(r#""x", [M])"#));
        assert!(without(r#"EVALUATE ROW("x", [M], "y", [M])"#, "[M]").is_err());
        assert!(without(r#"EVALUATE ROW("x", [M])"#, "x").is_err());
        let nested = r#"EVALUATE ROW("x", COUNTROWS(ROW("y", [M], "z", 1)), "y", [M])"#;
        assert_eq!(
            without(nested, "y").unwrap(),
            r#"EVALUATE ROW("x", COUNTROWS(ROW("y", [M], "z", 1)))"#
        );
        assert!(without(nested, "z").is_err());
        let variable = r#"DEFINE VAR t = ROW("x", [M], "y", [N]) EVALUATE TOPN(1,t,[y])"#;
        assert_eq!(
            without(variable, "x").unwrap(),
            r#"DEFINE VAR t = ROW("y", [N]) EVALUATE TOPN(1,t,[y])"#
        );
    }
}
