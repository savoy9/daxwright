//! Time intelligence depends on the bound date operand, not just the function name.
use crate::suite::Fixtures;
use dax_contract::Semantics;
use dax_core::{NodeId, NodeKind};
use dax_model::{CalendarGroup, DataType, Model};
use dax_semantics::{
    Bindings, FilterEffect, ImplicitContext, Iteration, Kind, Return, Target, Volatility, lookup,
};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Call {
    Measure(String),
    Function(String),
}

#[derive(Default)]
pub(super) struct Dependencies {
    pub reason: Option<String>,
    pub calls: Vec<(Call, bool)>,
    pub shift: bool,
}

pub(super) const DISCONTIGUOUS: &str = "Cannot verify a contiguous date selection locally.";

// A complete calendar alone doesn't guarantee a contiguous selection. Follow
// the call site back through measures, admitting only our single range filter.
fn contiguous(b: &Bindings, text: &str, node: NodeId, filters: &BTreeSet<String>) -> bool {
    let tree = &b.syntax;
    tree.ancestors(node).all(|call| {
        match tree.nodes[call.index()].kind {
            // A DEFINE initializer's ancestors do not include its call sites.
            NodeKind::MeasureDefinition | NodeKind::FunctionDefinition => return false,
            NodeKind::CallExpression => {}
            _ => return true,
        }
        match b.target(call) {
            Some(Target::Builtin("ROW")) => true,
            Some(Target::Builtin("CALCULATE")) => {
                tree.argument_slots(call).nth(1) == Some(Some(node))
            }
            Some(Target::Builtin("CALCULATETABLE")) => {
                let mut args = tree.argument_slots(call);
                args.nth(1)
                    .flatten()
                    .is_some_and(|id| filters.contains(tree.trimmed_span(id).text(text)))
                    && args.next().is_none()
            }
            Some(Target::Builtin(name)) => lookup(name).is_some_and(|f| {
                f.returns == Return::Scalar
                    && f.volatility() == Volatility::Stable
                    && f.iteration() == Iteration::None
                    && f.filter_effect() == FilterEffect::Unchanged
                    && f.implicit_context() == ImplicitContext::None
            }),
            _ => false,
        }
    })
}

// A returned classic date table doesn't need the calendar's clearing rules.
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

fn possible_blank_row(model: &Model, table: &str) -> bool {
    model
        .relationships
        .iter()
        .any(|r| r.to.as_ref().is_some_and(|to| to.table == table))
}

fn physical_dates<'a>(
    model: &Model,
    fixtures: Option<&'a Fixtures>,
    table: &str,
    column: &str,
) -> Result<BTreeSet<&'a str>, &'static str> {
    let Some(fixtures) = fixtures else {
        return Err("requires physical dates");
    };
    let dates = fixtures
        .modern_dates(table, column, false)
        .ok_or("requires a nonblank physical date column at midnight in 1901-9998")?;
    if fixtures.complete_calendar(model, table, column, &dates) {
        return Ok(dates);
    }
    if possible_blank_row(model, table)
        || model.tables.iter().filter(|t| t.name == table).any(|t| {
            t.columns
                .iter()
                .any(|c| c.name == column && (c.is_key || c.is_unique))
        })
    {
        return Err("date keys and possible relationship blank rows require Power BI");
    }
    Ok(dates)
}

pub(super) struct Calendar<'a> {
    pub name: &'a str,
    pub groups: &'a [CalendarGroup],
    day: &'a str,
}

pub(super) type Calendars<'a> = HashMap<&'a str, Calendar<'a>>;

// Pass exactly the bindings we verified. Partial groups would silently leave
// filters in place (or remove the wrong ones) during context transition.
pub(super) fn calendars<'a>(
    model: &'a Model,
    fixtures: Option<&Fixtures>,
    semantics: Semantics,
) -> Calendars<'a> {
    let mut result = HashMap::new();
    let (Some(preview), Some(fixtures), Semantics::Import) = (&model.preview, fixtures, semantics)
    else {
        return result;
    };
    for table in &model.tables {
        let [cal] = table.calendars.as_slice() else {
            continue;
        };
        let key = dax_model::facts::path(&["calendar", &table.name, &cal.name]);
        let Some(groups) = preview.calendar_groups.get(&key) else {
            continue;
        };
        if groups.len() != 4
            || groups.iter().any(|g| !g.associated.is_empty())
            || table.columns.iter().any(|c| c.is_key || c.is_unique)
            || possible_blank_row(model, &table.name)
        {
            continue;
        }
        let primary = |unit: &str, ty| {
            let group = groups.iter().find(|g| g.unit == unit)?;
            table
                .columns
                .iter()
                .find(|c| {
                    c.name == group.primary && c.expression.is_none() && c.data_type == Some(ty)
                })
                .map(|c| c.name.as_str())
        };
        let Some(day) = primary("date", DataType::DateTime) else {
            continue;
        };
        let periods: HashSet<_> = ["month", "quarter", "year"]
            .into_iter()
            .filter_map(|unit| primary(unit, DataType::Int64))
            .collect();
        if periods.len() == 3 && fixtures.modern_dates(&table.name, day, true).is_some() {
            result.insert(
                table.name.as_str(),
                Calendar {
                    name: &cal.name,
                    groups,
                    day,
                },
            );
        }
    }
    result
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

pub(super) fn inspector<'a>(
    model: &'a Model,
    fixtures: Option<&'a Fixtures>,
    semantics: Semantics,
    calendars: Calendars<'a>,
    filters: BTreeSet<String>,
) -> impl FnMut(&Bindings, &str, Option<NodeId>) -> Dependencies + 'a {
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
            (!t.calendars.is_empty() && !calendars.contains_key(t.name.as_str()))
                || t.columns.iter().any(|c| {
                    (c.is_key || c.is_unique)
                        && c.data_type == Some(DataType::DateTime)
                        && (semantics != Semantics::Import
                            || possible_blank_row(model, &t.name)
                            || fixtures
                                .and_then(|f| f.modern_dates(&t.name, &c.name, true))
                                .is_none())
                })
        })
        .map(|t| t.name.as_str())
        .collect();
    let mut dates = HashMap::new();
    move |b: &Bindings, text: &str, initializer: Option<NodeId>| {
        let mut deps = Dependencies::default();
        if !b.syntax.diagnostics.is_empty() {
            deps.reason = Some("Cannot verify time intelligence after syntax recovery.".into());
            return deps;
        }
        // Prepared queries include every model function, even unused ones.
        let used = initializer
            .or_else(|| b.syntax.root())
            .filter(|_| !filters.is_empty())
            .map(|root| super::checks::reachable(b, root).collect::<HashSet<_>>());
        for r in b.syntax.references(text) {
            if used.as_ref().is_some_and(|nodes| !nodes.contains(&r.node)) {
                continue;
            }
            let name = match b.target(r.node) {
                Some(Target::Builtin(name)) => *name,
                Some(Target::Measure(id)) => {
                    deps.calls.push((
                        Call::Measure(id.name.to_lowercase()),
                        filters.is_empty() || contiguous(b, text, r.node, &filters),
                    ));
                    continue;
                }
                Some(Target::Function(name)) if !filters.is_empty() => {
                    deps.calls.push((
                        Call::Function(name.clone()),
                        contiguous(b, text, r.node, &filters),
                    ));
                    continue;
                }
                Some(Target::Unknown | Target::Unresolved | Target::Ambiguous) => {
                    deps.calls
                        .push((Call::Measure(r.name.to_lowercase()), false));
                    continue;
                }
                Some(Target::Calendar { .. }) => {
                    // The call below checks eligibility and arity. Other uses
                    // (e.g. NAMEOF) don't necessarily have a date argument.
                    if let Some(call) = b
                        .syntax
                        .ancestors(r.node)
                        .find(|id| b.syntax.nodes[id.index()].kind == NodeKind::CallExpression)
                        && matches!(
                            b.target(call),
                            Some(Target::Builtin("TOTALYTD" | "TOTALQTD" | "TOTALMTD"))
                        )
                        && b.syntax.argument_slots(call).nth(1) == Some(Some(r.node))
                    {
                        continue;
                    }
                    deps.reason =
                        Some("Named calendar time intelligence requires Power BI.".into());
                    return deps;
                }
                _ => continue,
            };
            if name == "RANKX" && !rank_tables.is_empty() {
                let candidate = b.syntax.nodes[r.node.index()]
                    .parent
                    .and_then(|call| b.syntax.arguments(call).next());
                if candidate.is_some_and(|input| {
                    super::checks::reachable(b, input).any(|id| {
                        matches!(b.target(id), Some(Target::Column {table, ..} | Target::Table(table))
                            if rank_tables.contains(table.as_str()))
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
                | "PREVIOUSMONTH" | "SAMEPERIODLASTYEAR" => 1,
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
                Some(Target::Calendar { table, .. })
                    if matches!(name, "TOTALYTD" | "TOTALQTD" | "TOTALMTD")
                        && args.len() == 2
                        && !args.contains(&None)
                        && calendars.contains_key(table.as_str()) =>
                {
                    None
                }
                Some(Target::Calendar { .. }) => Some("named calendars require Power BI"),
                Some(Target::Column {
                    table,
                    name: column,
                }) if tagged.contains(table.as_str())
                    && (required == 0
                        || ((slot != 0 || !projected(b, call))
                            && !calendars
                                .get(table.as_str())
                                .is_some_and(|cal| cal.day == column))) =>
                {
                    Some("calendar column filters require Power BI")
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
                    Ok(values) if !direct && matches!(name, "DATEADD" | "SAMEPERIODLASTYEAR") => {
                        deps.shift = true;
                        if fixtures
                            .is_some_and(|f| f.complete_calendar(model, table, column, values))
                            && contiguous(b, text, call, &filters)
                        {
                            None
                        } else {
                            Some(DISCONTIGUOUS)
                        }
                    }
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
    }
}
