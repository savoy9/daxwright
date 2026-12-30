use crate::{Comparison, Request};
use dax_contract::profile::ColumnCost;
use dax_core::{NodeKind, TokenKind};
use dax_live::{Dax, Edits, LiveModel, Query};
use dax_model::Model;
use dax_semantics::{Target, bind_query};
use std::collections::HashSet;

const INVALID: &str = "Expected a read-only DAX query with complete EVALUATE statements.";
const PROJECTION: &str = "Specify one unique projected alias or direct measure reference in ROW, SUMMARIZECOLUMNS, SUMMARIZE, SELECTCOLUMNS or ADDCOLUMNS. Keep at least one output.";

// Remove a whole name/expression pair, never replace the measure everywhere:
// other projections, filters and query-scoped definitions must stay intact.
struct Projection<'a> {
    alias: String,
    body: &'a str,
    remove: Result<std::ops::Range<u32>, &'static str>,
}

impl Projection<'_> {
    fn omit(&self, text: &str) -> Result<String, String> {
        let range = self.remove.clone()?;
        let mut query = text.to_owned();
        query.replace_range(range.start as usize..range.end as usize, "");
        Ok(query)
    }
}

fn projections(text: &str, rank: bool) -> Result<Vec<Projection<'_>>, String> {
    let b = bind_query(&Model::default(), text);
    let tree = &b.syntax;
    // Match the declaration, not its spelling: two tables can both project "x".
    let required: HashSet<_> = tree
        .references(text)
        .filter_map(|r| match b.target(r.node) {
            Some(Target::QueryColumn(id)) => Some(*id),
            _ => None,
        })
        .collect();
    let mut outputs = Vec::new();
    let mut evaluations = 0;
    for statement in tree
        .children(tree.root().ok_or(INVALID)?)
        .iter()
        .filter_map(|c| c.node())
    {
        if tree.nodes[statement.index()].kind != NodeKind::EvaluateStatement {
            continue;
        }
        evaluations += 1;
        if rank && evaluations > 1 {
            return Err("Rank one EVALUATE statement at a time.".into());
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
        let args: Vec<_> = tree.arguments(call).collect();
        let mut i = minimum;
        while i + 1 < args.len() {
            let alias = tree.trimmed_span(args[i]);
            let Some(token) = tree
                .tokens
                .iter()
                .find(|t| t.span == alias && t.kind == TokenKind::StringLiteralToken)
            else {
                i += 1;
                continue;
            };
            let body = tree.trimmed_span(args[i + 1]);
            let remove = if args.len() == minimum + 2 {
                Err("Cannot remove the only output.")
            } else if required.contains(&args[i]) {
                Err("Cannot remove an output referenced elsewhere in the query.")
            } else if let Some(next) = args.get(i + 2) {
                Ok(alias.start..tree.trimmed_span(*next).start)
            } else {
                Ok(tree.trimmed_span(args[i - 1]).end()..body.end())
            };
            outputs.push(Projection {
                alias: token.value_text(text).into_owned(),
                body: body.text(text),
                remove,
            });
            i += 2;
        }
    }
    Ok(outputs)
}

fn without(text: &str, requested: &str) -> Result<String, String> {
    let mut matches = projections(text, false)?.into_iter().filter(|p| {
        p.alias.eq_ignore_ascii_case(requested)
            || (requested.ends_with(']') && p.body.eq_ignore_ascii_case(requested))
    });
    let output = matches.next().ok_or(PROJECTION)?;
    if matches.next().is_some() {
        return Err(PROJECTION.into());
    }
    output.omit(text)
}

pub struct Prepared<'a> {
    // Zero is the baseline. Skipped outputs keep their original position.
    pub versions: Vec<(usize, Query<'a>)>,
    pub columns: Vec<ColumnCost>,
}

pub fn expand_equiv(request: &Request<'_>) -> Result<Option<[String; 2]>, String> {
    let Comparison::Equiv { left, right } = request.comparison else {
        return Ok(None);
    };
    if right.is_some() == request.edits.is_some() {
        return Err("Supply either a right expression or --edits with --equiv.".into());
    }
    Ok(Some([
        dax_test::substitute(request.query, left)?,
        dax_test::substitute(request.query, right.unwrap_or(left))?,
    ]))
}

pub fn prepare<'a>(
    request: &Request<'a>,
    live: Option<&LiveModel>,
    max_versions: usize,
) -> Result<Prepared<'a>, String> {
    let plain = Edits::default();
    let edits = match request.edits {
        Some(folder) => Edits::between(live.ok_or("Missing live metadata.")?, folder)?,
        None => Edits::default(),
    };
    let prepare = |query: &str, edits: &Edits<'a>| {
        Query::prepare(Dax::Query(query), edits).map_err(|_| INVALID.to_owned())
    };
    let query = request.query;
    let queries = match request.comparison {
        Comparison::Single => vec![prepare(query, &edits)?],
        Comparison::Query(other) => vec![prepare(query, &plain)?, prepare(other, &edits)?],
        Comparison::Rank => {
            let mut versions = vec![(0, prepare(query, &edits)?)];
            let mut columns = Vec::new();
            for output in projections(query, true)? {
                let mut column = ColumnCost::default();
                if versions.len() >= max_versions {
                    column.reason = Some("Not tried: query budget too small.".into());
                } else {
                    match output.omit(query).and_then(|q| prepare(&q, &edits)) {
                        Ok(q) => versions.push((columns.len() + 1, q)),
                        Err(reason) => column.reason = Some(reason),
                    }
                }
                column.column = output.alias;
                columns.push(column);
            }
            if columns.is_empty() {
                return Err(PROJECTION.into());
            }
            return Ok(Prepared { versions, columns });
        }
        Comparison::Without(alias) => {
            let baseline = prepare(query, &edits)?;
            vec![baseline, prepare(&without(query, alias)?, &edits)?]
        }
        Comparison::Equiv { .. } => unreachable!("expanded before parameter validation"),
    };
    Ok(Prepared {
        versions: queries.into_iter().enumerate().collect(),
        columns: Vec::new(),
    })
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

    #[test]
    fn cannot_drop_a_column_needed_by_an_outer_iterator() {
        for query in [
            r#"EVALUATE TOPN(1, ROW("x", 1, "y", 2), [x])"#,
            r#"DEFINE VAR t = ROW("x", 1, "y", 2) EVALUATE FILTER(t, [x] > 0)"#,
        ] {
            assert!(without(query, "x").is_err());
            assert!(without(query, "y").is_ok());
        }
    }

    #[test]
    fn ranking_keeps_shared_measures_separate_and_names_untried_outputs() {
        let request = Request {
            parameters: &Default::default(),
            query: r#"DEFINE VAR t = SUMMARIZECOLUMNS('T'[Group], "a", [M], "b", [M], "c", [N]) EVALUATE TOPN(5,t,[c])"#,
            edits: None,
            comparison: Comparison::Rank,
            runs: 3,
            cache: dax_contract::profile::Cache::Warm,
            details: false,
        };
        let plan = prepare(&request, None, 3).unwrap();
        assert_eq!(plan.versions.len(), 3);
        assert_eq!(plan.versions[0].1.dax(), request.query);
        assert!(
            plan.versions[1]
                .1
                .dax()
                .contains(r#"'T'[Group], "b", [M], "c", [N]"#)
        );
        assert!(
            plan.versions[2]
                .1
                .dax()
                .contains(r#"'T'[Group], "a", [M], "c", [N]"#)
        );
        assert_eq!(plan.columns[2].column, "c");
        assert!(plan.columns[2].reason.as_ref().unwrap().contains("budget"));
        let plan = prepare(&request, None, 4).unwrap();
        assert_eq!(plan.versions.len(), 3);
        assert!(
            plan.columns[2]
                .reason
                .as_ref()
                .unwrap()
                .contains("referenced")
        );
    }
}
