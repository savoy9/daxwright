//! Time intelligence depends on the bound date operand, not just the function name.
use crate::suite::Fixtures;
use dax_contract::Semantics;
use dax_core::{NodeId, NodeKind};
use dax_model::Model;
use dax_semantics::{Bindings, Kind, SourceKind, Target, bind_model, bind_query, lookup};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default)]
struct Dependencies {
    reason: Option<String>,
    measures: Vec<String>,
}

// A returned date table doesn't clear filters. The same call used as a
// CALCULATE filter can clear other tagged columns in Power BI but not in SQL.
fn projected(b: &Bindings, call: NodeId) -> bool {
    let tree = &b.syntax;
    let Some(result) = tree
        .ancestors(call)
        .find(|id| tree.nodes[id.index()].kind == NodeKind::EvaluateStatement)
        .and_then(|id| tree.expression(id))
    else {
        return false;
    };
    result == call
        || (matches!(b.target(result), Some(Target::Builtin("CALCULATETABLE")))
            && tree.argument_slots(result).next() == Some(Some(call)))
}

fn physical_dates<'a>(
    model: &Model,
    fixtures: Option<&'a Fixtures>,
    table: &str,
    column: &str,
) -> Result<BTreeSet<&'a str>, &'static str> {
    if model
        .relationships
        .iter()
        .any(|r| r.to.as_ref().is_some_and(|to| to.table == table))
        || model.tables.iter().filter(|t| t.name == table).any(|t| {
            t.columns
                .iter()
                .any(|c| c.name == column && (c.is_key || c.is_unique))
        })
    {
        return Err("date keys and possible relationship blank rows require Power BI");
    }
    fixtures
        .and_then(|f| f.modern_dates(table, column))
        .ok_or("requires a nonblank physical date column at midnight from 1901 onward")
}

fn period_start(
    b: &Bindings,
    text: &str,
    start: NodeId,
    operand: &Target,
    dates: &BTreeSet<&str>,
) -> bool {
    let tree = &b.syntax;
    let source = |id| tree.trimmed_span(id).text(text);
    match b.target(start) {
        Some(Target::Builtin("MAX")) => {
            let mut args = tree.argument_slots(start);
            args.next().flatten().and_then(|id| b.target(id)) == Some(operand)
                && args.next().is_none()
        }
        Some(Target::Builtin("DATE")) => {
            let parts: Vec<_> = tree.arguments(start).map(source).collect();
            let [year, month, day] = parts.as_slice() else {
                return false;
            };
            dates.contains(format!("{year}-{month:0>2}-{day:0>2}").as_str())
        }
        _ => source(start)
            .get(3..)
            .and_then(|s| s.strip_suffix('"'))
            .is_some_and(|s| source(start)[..3].eq_ignore_ascii_case("dt\"") && dates.contains(s)),
    }
}

pub(super) fn refusals(
    model: &Model,
    fixtures: Option<&Fixtures>,
    semantics: Semantics,
    queries: &[String],
) -> Vec<Option<String>> {
    let tagged: HashSet<_> = model
        .tables
        .iter()
        .filter(|t| !t.calendars.is_empty())
        .map(|t| t.name.as_str())
        .collect();
    let rank_tables: HashSet<_> = model
        .tables
        .iter()
        .filter(|t| {
            !t.calendars.is_empty()
                || t.columns.iter().any(|c| {
                    (c.is_key || c.is_unique) && c.data_type == Some(dax_model::DataType::DateTime)
                })
        })
        .map(|t| t.name.as_str())
        .collect();
    let mut dates = HashMap::new();
    let mut inspect = |b: &Bindings, text: &str| {
        let mut deps = Dependencies::default();
        if !b.syntax.diagnostics.is_empty() {
            deps.reason = Some("Cannot verify time intelligence after syntax recovery.".into());
            return deps;
        }
        for r in b.syntax.references(text) {
            let name = match b.target(r.node) {
                Some(Target::Builtin(name)) => *name,
                Some(Target::Measure(id)) => {
                    deps.measures.push(id.name.to_lowercase());
                    continue;
                }
                Some(Target::Unknown | Target::Unresolved | Target::Ambiguous) => {
                    deps.measures.push(r.name.to_lowercase());
                    continue;
                }
                Some(Target::Calendar { .. }) => {
                    deps.reason =
                        Some("Named calendar time intelligence requires Power BI.".into());
                    return deps;
                }
                _ => continue,
            };
            if name == "RANKX" && !rank_tables.is_empty() {
                // Candidate pruning in the pinned compiler doesn't clear the
                // other calendar filters that context transition replaces.
                let candidate = b.syntax.nodes[r.node.index()]
                    .parent
                    .and_then(|call| b.syntax.arguments(call).next());
                if candidate.is_some_and(|input| {
                    b.syntax.references(text).any(|reference| {
                        matches!(b.target(reference.node), Some(Target::Column {table, ..} | Target::Table(table))
                            if rank_tables.contains(table.as_str()))
                            && (reference.node == input || b.syntax.ancestors(reference.node).any(|id| id == input))
                    })
                }) {
                    deps.reason = Some("RANKX over calendar or date-key columns requires Power BI.".into());
                    break;
                }
            }
            let Some(slot) = lookup(name)
                .unwrap()
                .arguments
                .iter()
                .position(|a| matches!(a.kind, Kind::DateSet | Kind::Calendar))
            else {
                continue;
            };
            let required = match name {
                "FIRSTDATE" | "LASTDATE" | "DATESMTD" | "DATESQTD" | "DATESYTD"
                | "PREVIOUSMONTH" => 1,
                "TOTALYTD" | "TOTALQTD" | "TOTALMTD" => 2,
                "DATEADD" | "DATESBETWEEN" => 3,
                "DATESINPERIOD" => 4,
                _ if tagged.is_empty() => continue,
                _ => 0,
            };
            let Some(call) = b.syntax.nodes[r.node.index()].parent else {
                deps.reason = Some(format!(
                    "{name}: cannot verify time intelligence arguments."
                ));
                break;
            };
            let args: Vec<_> = b.syntax.argument_slots(call).collect();
            let operand = args
                .get(slot)
                .copied()
                .flatten()
                .and_then(|id| b.target(id));
            let direct = b.syntax.nodes[call.index()]
                .parent
                .is_some_and(|id| b.syntax.nodes[id.index()].kind == NodeKind::EvaluateStatement);
            let reason = match operand {
                Some(Target::Calendar { .. }) => Some("named calendars require Power BI"),
                Some(Target::Column { table, .. })
                    if tagged.contains(table.as_str())
                        && (required == 0 || slot != 0 || !projected(b, call)) =>
                {
                    Some("calendar column filters require Power BI")
                }
                _ if name == "DATEADD" && !direct => {
                    Some("cannot verify a contiguous selection locally")
                }
                Some(Target::Column { .. }) if required == 0 => None,
                Some(Target::Column { .. }) if semantics != Semantics::Import => {
                    Some("only verified for Import fixtures")
                }
                Some(Target::Column { .. }) if args.len() != required || args.contains(&None) => {
                    Some("optional or omitted arguments require Power BI")
                }
                Some(Target::Column { .. })
                    if matches!(name, "DATESINPERIOD" | "DATEADD")
                        && !matches!(
                            b.syntax
                                .trimmed_span(args[required - 1].unwrap())
                                .text(text)
                                .to_ascii_uppercase()
                                .as_str(),
                            "DAY" | "MONTH" | "QUARTER" | "YEAR"
                        ) =>
                {
                    Some("unverified interval requires Power BI")
                }
                Some(
                    target @ Target::Column {
                        table,
                        name: column,
                    },
                ) => match dates
                    .entry((table.clone(), column.clone()))
                    .or_insert_with(|| physical_dates(model, fixtures, table, column))
                {
                    Err(reason) => Some(*reason),
                    Ok(values)
                        if name == "DATESINPERIOD"
                            && !period_start(b, text, args[1].unwrap(), target, values) =>
                    {
                        Some("start must be a stored date or MAX of the same column")
                    }
                    Ok(_) => None,
                },
                _ => Some("requires a directly bound date column"),
            };
            if let Some(reason) = reason {
                deps.reason = Some(format!("{name} time intelligence: {reason}."));
                break;
            }
        }
        deps
    };

    // Calculated data and calculation items can be used implicitly. Ordinary
    // measures, unlike those roots, should only affect their callers.
    let mut measures = HashMap::new();
    let mut roots = Dependencies::default();
    for body in bind_model(model) {
        if let Some(id) = body.measure {
            measures.insert(
                id.name.to_lowercase(),
                inspect(&body.bindings, body.expression.text()),
            );
        } else if matches!(
            body.kind,
            SourceKind::CalculatedTable
                | SourceKind::CalculatedColumn
                | SourceKind::CalculationItem
        ) {
            let deps = inspect(&body.bindings, body.expression.text());
            roots.reason = roots.reason.or(deps.reason);
            roots.measures.extend(deps.measures);
        }
    }
    queries
        .iter()
        .map(|text| {
            let mut deps = inspect(&bind_query(model, text), text);
            let mut seen = HashSet::new();
            deps.measures.extend_from_slice(&roots.measures);
            deps.reason = deps.reason.or_else(|| roots.reason.clone());
            while let Some(name) = deps.measures.pop() {
                if seen.insert(name.clone())
                    && let Some(child) = measures.get(&name)
                {
                    deps.reason = deps.reason.or_else(|| child.reason.clone());
                    deps.measures.extend_from_slice(&child.measures);
                }
            }
            deps.reason
        })
        .collect()
}
