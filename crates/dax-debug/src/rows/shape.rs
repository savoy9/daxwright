//! Closed row schemas for the packet projections. Never substitute the
//! expression that defined an alias for a read of the materialized column:
//! SELECTCOLUMNS may preserve lineage; computed aliases need not have any.
use super::*;

fn column(model: &Model, b: &Body<'_>, id: Id) -> Option<Key> {
    let Target::Column { table, name } = b.target(id)? else {
        return None;
    };
    let t = model.tables.iter().find(|t| &t.name == table)?;
    Key::new(table, t.columns.iter().find(|c| &c.name == name)?)
}

fn alias(name: String, id: Id, kind: Option<DataType>) -> Option<Key> {
    if name.is_empty() || name.contains(['[', ']']) {
        return None;
    }
    let reference = dax_core::quote_bracketed_name(&name);
    Some(Key {
        label: reference.clone(),
        reference,
        kind,
        origin: Target::QueryColumn(id),
    })
}

pub(super) fn keys(model: &Model, b: &Body<'_>, id: Id, depth: usize) -> Option<(Vec<Key>, bool)> {
    if depth > 16 {
        return None;
    }
    let input = |n| keys(model, b, n, depth + 1);
    let name = b.call(id);
    let args = b.args(id);
    let mut extended = true;
    let fields = match (name, args.as_slice()) {
        ("", []) if matches!(b.target(id), Some(Target::Table(_))) => {
            let Target::Table(table) = b.target(id)? else {
                return None;
            };
            let t = model.tables.iter().find(|t| &t.name == table)?;
            extended = false;
            t.columns
                .iter()
                .map(|c| Key::new(table, c))
                .collect::<Option<Vec<_>>>()?
        }
        ("VALUES" | "ALL" | "DISTINCT", [arg]) => {
            extended = name == "DISTINCT";
            if matches!(b.target(*arg), Some(Target::Table(_))) {
                input(*arg)?.0
            } else {
                vec![column(model, b, *arg)?]
            }
        }
        ("FILTER", [from, _]) => {
            let (fields, new) = input(*from)?;
            extended = new || b.call(*from) == "FILTER";
            fields
        }
        ("CALCULATETABLE", [from, ..]) => input(*from)?.0,
        ("TOPN", [_, from, _, ..]) => input(*from)?.0,
        ("ALL", cols) if cols.len() > 1 => {
            let mut base = None;
            cols.iter()
                .map(|&id| {
                    let Target::Column { table, .. } = b.target(id)? else {
                        return None;
                    };
                    if base.replace(table).is_some_and(|other| other != table) {
                        return None;
                    }
                    column(model, b, id)
                })
                .collect::<Option<_>>()?
        }
        ("SUMMARIZE", [from, cols @ ..]) => {
            input(*from)?;
            cols.iter()
                .map(|&n| column(model, b, n))
                .collect::<Option<_>>()?
        }
        ("CROSSJOIN", inputs) if inputs.len() >= 2 => {
            let mut all = vec![];
            for &arg in inputs {
                all.extend(input(arg)?.0);
                if all.len() > 16 {
                    return None;
                }
            }
            all
        }
        ("CALENDAR", [_, _]) => vec![alias("Date".into(), id, Some(DataType::DateTime))?],
        (
            "DATESBETWEEN" | "DATESINPERIOD" | "DATESYTD" | "DATESQTD" | "DATESMTD"
            | "SAMEPERIODLASTYEAR" | "DATEADD",
            [date, ..],
        ) => {
            let key = column(model, b, *date)?;
            if key.kind != Some(DataType::DateTime) {
                return None;
            }
            vec![key]
        }
        ("ADDCOLUMNS" | "SELECTCOLUMNS", [from, pairs @ ..]) => {
            let (pairs, rest) = pairs.as_chunks::<2>();
            if pairs.is_empty() || !rest.is_empty() {
                return None;
            }
            let input = input(*from)?.0;
            let mut aliases = vec![];
            for &[label, expr] in pairs {
                if b.kind(label) != N::LiteralExpression || !b.raw(label).starts_with('"') {
                    return None;
                }
                let kind = match b.target(expr) {
                    Some(target @ (Target::Column { .. } | Target::QueryColumn(_))) => {
                        input.iter().find(|k| &k.origin == target)?.kind
                    }
                    Some(Target::Measure(_) | Target::QueryMeasure(_)) => None,
                    _ if matches!(
                        b.kind(expr),
                        N::BinaryExpression
                            | N::LiteralExpression
                            | N::PrefixUnaryExpression
                            | N::CallExpression
                    ) =>
                    {
                        if b.preorder(expr).any(|n| match b.target(n) {
                            Some(Target::Unknown | Target::Unresolved | Target::Ambiguous) => true,
                            Some(t @ Target::QueryColumn(_)) => {
                                !input.iter().any(|k| &k.origin == t)
                            }
                            _ => false,
                        }) {
                            return None;
                        }
                        None
                    }
                    _ => return None,
                };
                aliases.push(alias(b.name(label), label, kind)?);
            }
            if name == "SELECTCOLUMNS" {
                aliases
            } else {
                input.into_iter().chain(aliases).collect()
            }
        }
        _ => return None,
    };
    let mut names = HashSet::new();
    if !(1..=16).contains(&fields.len())
        || !fields.iter().all(|k| names.insert(k.label.to_lowercase()))
    {
        return None;
    }
    Some((fields, extended))
}
