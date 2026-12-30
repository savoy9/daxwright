//! Compare complete XMLA rowsets, not scalar projections or sampled prefixes.
use crate::compare::{Tolerance, normalized, rows};
use dax_contract::{
    Budget, CommandResult, Comparison, Coverage, Difference, DifferenceKind, QueryPair, ResultSet,
    ScalarType, Value, Verdict,
};
use dax_core::{NodeKind, ParseOptions, SourceKind, parse};
use dax_live::{Dax, Edits, Execution, Parameters, Runner, Sessions};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

#[cfg(test)]
mod tests;

pub struct Request<'a> {
    pub left: &'a str,
    pub right: &'a str,
    pub keys: Vec<String>,
    pub filters: Vec<&'a str>,
    pub parameter_sets: Vec<Parameters>,
}

struct Statement<'a> {
    text: &'a str,
    expressions: Vec<Range<usize>>,
    orders: Vec<Vec<String>>,
}

impl<'a> Statement<'a> {
    fn new(runner: &mut Runner, text: &'a str) -> Result<Self, String> {
        runner.prepare(Dax::Query(text), &Edits::default())?;
        let tree = parse(
            text,
            ParseOptions {
                source_kind: SourceKind::Query,
                ..Default::default()
            },
        );
        let mut orders = Vec::new();
        let mut expressions = Vec::new();
        for id in tree
            .children(tree.root().ok_or("Missing query.")?)
            .iter()
            .filter_map(|c| c.node())
            .filter(|id| tree.nodes[id.index()].kind == NodeKind::EvaluateStatement)
        {
            let span = tree.trimmed_span(
                tree.expression(id)
                    .ok_or("Expected an EVALUATE expression.")?,
            );
            expressions.push(span.start as usize..span.end() as usize);
            let mut order = Vec::new();
            for item in tree.order_by_items(id) {
                let item = tree.order_by_item(item).ok_or("Cannot read ORDER BY.")?;
                let reference = tree.references(text)
                    .find(|r| {
                        r.node == item.expression
                            && (tree.qualified_name(r.node).is_some()
                                || tree.nodes[r.node.index()].kind == NodeKind::BracketedName)
                    })
                    .ok_or("ORDER BY must use projected columns. Project the sort expression and order by its name.")?;
                order.push(format!(
                    "{}[{}]",
                    reference.qualifier.as_deref().unwrap_or_default(),
                    reference.name
                ));
            }
            orders.push(order);
        }
        Ok(Self {
            text,
            expressions,
            orders,
        })
    }

    fn filtered(&self, filter: Option<&str>) -> String {
        let mut text = self.text.to_owned();
        if let Some(filter) = filter {
            for range in self.expressions.iter().rev() {
                text.replace_range(
                    range.clone(),
                    &format!(
                        "CALCULATETABLE(\n{},\nKEEPFILTERS(\n{filter}\n))",
                        &self.text[range.clone()]
                    ),
                );
            }
        }
        text
    }
}

fn probe_inputs<'a>(cells: impl Iterator<Item = &'a Value>) -> Option<(Vec<String>, Parameters)> {
    let mut strings = BTreeSet::new();
    let mut bytes = 0;
    for cell in cells {
        if let Value::String(s) = cell
            && strings.insert(s)
        {
            bytes += s.len();
            if strings.len() > 256 || bytes > 65536 || s.contains('\r') {
                return None;
            }
        }
    }
    let strings: Vec<_> = strings.into_iter().cloned().collect();
    let parameters = Parameters::text_sequence(&strings).ok()?;
    Some((strings, parameters))
}

// Ask the same session to partition the actual strings by strict DAX equality.
// Bind them: neither result text nor parameter values belong in replay DAX.
fn text_classes(
    runner: &mut Runner,
    connection: &mut Sessions,
) -> Result<(BTreeMap<String, String>, &'static str), String> {
    let cells = runner
        .report()
        .queries
        .iter()
        .flat_map(|q| &q.result_sets)
        .flat_map(|s| &s.rows)
        .flatten();
    let Some((strings, parameters)) = probe_inputs(cells) else {
        return Ok((
            BTreeMap::new(),
            "Text assumed byte-exact (outside the engine text probe's limits).",
        ));
    };
    if strings.len() < 2 {
        return Ok((BTreeMap::new(), ""));
    }
    let tuples = (0..strings.len())
        .map(|i| format!("({i},@s{i})"))
        .collect::<Vec<_>>()
        .join(",");
    let query = format!(
        "EVALUATE VAR __texts = {{{tuples}}}
        RETURN SELECTCOLUMNS(__texts, \"id\", [Value1], \"group\",
            VAR __s = [Value2] RETURN MINX(FILTER(__texts, [Value2] == __s), [Value1]))"
    );
    runner.set_parameters(&parameters);
    let query = runner.prepare_generated(&query, &Edits::default())?;
    runner.execute_tables(connection, query)?;
    let rows = &runner.report().queries.last().unwrap().result_sets[0].rows;
    let invalid = "Incomplete engine text comparison.";
    let mut classes = BTreeMap::new();
    for row in rows {
        let [Value::Integer(i), Value::Integer(group)] = row.as_slice() else {
            return Err(invalid.into());
        };
        let value = |n: i64| {
            strings
                .get(usize::try_from(n).map_err(|_| invalid)?)
                .cloned()
                .ok_or(invalid)
        };
        classes.insert(value(*i)?, value(*group)?);
    }
    if classes.len() != strings.len()
        || rows.len() != strings.len()
        || classes
            .values()
            .any(|group| classes.get(group) != Some(group))
    {
        return Err(invalid.into());
    }
    Ok((classes, "Text compared by Power BI (==)."))
}

fn canonical<'a>(
    set: &'a ResultSet,
    classes: &BTreeMap<String, String>,
) -> std::borrow::Cow<'a, ResultSet> {
    if classes.is_empty() {
        return std::borrow::Cow::Borrowed(set);
    }
    let mut set = set.clone();
    for value in set.rows.iter_mut().flatten() {
        if let Value::String(s) = value
            && let Some(group) = classes.get(s)
        {
            s.clone_from(group);
        }
    }
    std::borrow::Cow::Owned(set)
}

fn run(
    runner: &mut Runner,
    target: Execution<'_>,
    request: &Request<'_>,
) -> Result<Comparison, String> {
    let statements = [
        Statement::new(runner, request.left)?,
        Statement::new(runner, request.right)?,
    ];
    let default = target.parameters().clone();
    let sets = if request.parameter_sets.is_empty() {
        std::slice::from_ref(&default)
    } else {
        &request.parameter_sets
    };
    for (i, parameters) in sets.iter().enumerate() {
        for (side, statement) in ["left", "right"].into_iter().zip(&statements) {
            runner
                .validate_parameters(Dax::Query(statement.text), parameters)
                .map_err(|e| format!("Parameter set {}, {side}: {e}", i + 1))?;
        }
    }
    for filter in &request.filters {
        runner.prepare(Dax::Expression(filter), &Edits::default())?;
    }
    let required = sets.len() * (1 + request.filters.len()) * 2;
    if required > runner.report().budget.queries as usize {
        return Err(format!(
            "Query budget too small: need {required} executions before text comparison."
        ));
    }
    runner.with_connection(target, |runner, connection| {
        let mut cases = Vec::new();
        for (i, parameters) in sets.iter().enumerate() {
            runner.set_parameters(parameters);
            for filter in std::iter::once(None).chain(request.filters.iter().copied().map(Some)) {
                let label = format!(
                    "Parameter set {}, {}",
                    i + 1,
                    filter.unwrap_or("unfiltered")
                );
                let mut schemas = Vec::new();
                for (side, statement) in ["left", "right"].into_iter().zip(&statements) {
                    let text = statement.filtered(filter);
                    let query = if filter.is_some() {
                        runner.prepare_generated(&text, &Edits::default())?
                    } else {
                        runner.prepare(Dax::Query(&text), &Edits::default())?
                    };
                    let schema = runner
                        .execute_tables(connection, query)
                        .map_err(|e| format!("{label}, {side}: {e}"))?;
                    if schema.len() != statement.orders.len() {
                        return Err("Incomplete EVALUATE coverage.".into());
                    }
                    schemas.push(schema);
                }
                cases.push((label, schemas));
            }
        }
        let (classes, text) = text_classes(runner, connection)?;
        let mut pairs = Vec::new();
        for (n, (label, schemas)) in cases.into_iter().enumerate() {
            let mut pair = QueryPair {
                subject: label,
                left: n * 2,
                right: n * 2 + 1,
                coverage: vec![],
                differences: 0,
                first_differences: vec![],
            };
            let queries = &runner.report().queries;
            let a = &queries[pair.left].result_sets;
            let b = &queries[pair.right].result_sets;
            if a.len() != b.len() {
                pair.differences += 1;
                pair.first_differences.push(Difference {
                    kind: DifferenceKind::ResultSets,
                    detail: Some(format!("{} vs {} EVALUATE results.", a.len(), b.len())),
                    result_set: None,
                    left_row: None,
                    right_row: None,
                });
            }
            for (j, (x, y)) in a.iter().zip(b).enumerate() {
                compare_set(
                    &mut pair,
                    Table {
                        set: &canonical(x, &classes),
                        types: &schemas[0][j],
                        order: &statements[0].orders[j],
                    },
                    Table {
                        set: &canonical(y, &classes),
                        types: &schemas[1][j],
                        order: &statements[1].orders[j],
                    },
                    &request.keys,
                    format!(
                        "EVALUATE {}: {} vs {} rows",
                        j + 1,
                        x.rows.len(),
                        y.rows.len()
                    ),
                )?;
            }
            pairs.push(pair);
        }
        let count = pairs.len();
        let (verdict, mut summary) = match pairs.iter().find(|p| p.differences > 0) {
            Some(p) => (
                Verdict::Different,
                format!(
                    "Difference in {}. {}",
                    p.subject,
                    p.first_differences[0].detail.as_deref().unwrap()
                ),
            ),
            None => (
                Verdict::NoDifferenceFound,
                format!(
                    "No difference found in {count} query case{}. Evidence, not proof.",
                    if count == 1 { "" } else { "s" }
                ),
            ),
        };
        if !text.is_empty() {
            summary.push(' ');
            summary.push_str(text);
        }
        Ok(Comparison {
            verdict,
            summary,
            tolerance: 0.,
            columns: request.keys.clone(),
            skipped: vec![],
            pairs,
        })
    })
}

pub fn equiv(target: Execution<'_>, request: &Request<'_>, budget: Budget) -> CommandResult {
    let mut runner = Runner::new(budget);
    match run(&mut runner, target, request).and_then(|report| runner.remaining().map(|_| report)) {
        Err(reason) => runner.finish(Err(reason)),
        Ok(report) => crate::finish(runner, report, false),
    }
}

struct Table<'a> {
    set: &'a ResultSet,
    types: &'a [ScalarType],
    order: &'a [String],
}

fn indices(set: &ResultSet, names: &[String]) -> Result<Vec<usize>, String> {
    names
        .iter()
        .map(|name| {
            let folded = name.to_lowercase();
            let mut found = set.columns.iter().enumerate().filter(|(_, c)| {
                let label = if folded.starts_with('[') {
                    c.name.find('[').map_or(c.name.as_str(), |i| &c.name[i..])
                } else {
                    &c.name
                };
                label.to_lowercase() == folded
            });
            match (found.next(), found.next()) {
                (Some((i, _)), None) => Ok(i),
                _ => Err(format!(
                    "Expected one projected result column named {name} for the key or ORDER BY."
                )),
            }
        })
        .collect()
}

fn grain(data: &[Vec<Value>], keys: &[usize]) -> Result<BTreeMap<String, (usize, usize)>, String> {
    let mut counts = BTreeMap::new();
    for (i, row) in data.iter().enumerate() {
        let values: Vec<_> = if keys.is_empty() {
            row.iter().map(normalized).collect()
        } else {
            keys.iter().map(|&k| normalized(&row[k])).collect()
        };
        let key = serde_json::to_string(&values).map_err(|e| e.to_string())?;
        counts.entry(key).or_insert((0, i)).0 += 1;
    }
    Ok(counts)
}

fn compare_set(
    pair: &mut QueryPair,
    a: Table<'_>,
    b: Table<'_>,
    keys: &[String],
    context: String,
) -> Result<(), String> {
    let (left, right) = (a.set, b.set);
    let result_set = Some(pair.coverage.len());
    let mut difference = |kind, detail, left_row, right_row| {
        pair.differences += 1;
        pair.first_differences.push(Difference {
            kind,
            detail: Some(detail),
            result_set,
            left_row,
            right_row,
        });
    };
    for table in [&a, &b] {
        let width = table.set.columns.len();
        if width == 0
            || table.types.len() != width
            || table.set.rows.iter().any(|r| {
                r.len() != width
                    || r.iter()
                        .any(|v| matches!(v, Value::Double(n) if !n.is_finite()))
            })
        {
            return Err("Incomplete schema or row, or non-finite double in query result.".into());
        }
    }
    let width = left.columns.len().max(right.columns.len());
    let changed = (0..width).find(|&i| left.columns.get(i) != right.columns.get(i));
    if let Some(i) = changed {
        let name = |set: &ResultSet| {
            set.columns
                .get(i)
                .map_or_else(|| "(absent)".into(), |c| c.name.clone())
        };
        difference(
            DifferenceKind::ColumnNames,
            format!("Column {}: {} vs {}.", i + 1, name(left), name(right)),
            None,
            None,
        );
    }
    if let Some(i) = (0..width).find(|&i| a.types.get(i) != b.types.get(i)) {
        let label = |types: &[ScalarType]| {
            types
                .get(i)
                .map_or_else(|| "(absent)".into(), |t| format!("{t:?}"))
        };
        difference(
            DifferenceKind::ColumnTypes,
            format!(
                "Column {}: {} vs {}.",
                i + 1,
                label(a.types),
                label(b.types)
            ),
            None,
            None,
        );
    }
    let mut matched = 0;
    if changed.is_none() {
        let key = indices(left, keys)?;
        let (x, y) = (&left.rows, &right.rows);
        let diff = rows(x, y, &key, false, Tolerance::default())?;
        matched = diff.matched;
        if matched != x.len() || matched != y.len() {
            let l = grain(x, &key)?;
            let r = grain(y, &key)?;
            if key.is_empty() {
                let counts = |groups: &BTreeMap<String, (usize, usize)>| {
                    let mut sizes: Vec<_> = groups.values().map(|v| v.0).collect();
                    sizes.sort_unstable();
                    sizes
                };
                if counts(&l) != counts(&r) {
                    difference(
                        DifferenceKind::Grain,
                        format!(
                            "Rows (distinct): {} ({}) vs {} ({}); different row count or duplicate multiplicities.",
                            x.len(),
                            l.len(),
                            y.len(),
                            r.len()
                        ),
                        diff.missing.first().copied(),
                        diff.extra.first().copied(),
                    );
                }
            } else if let Some(k) = l
                .keys()
                .chain(r.keys())
                .find(|&k| l.get(k).map(|v| v.0) != r.get(k).map(|v| v.0))
            {
                difference(
                    DifferenceKind::Grain,
                    format!(
                        "Rows for this key: {} vs {}.",
                        l.get(k).map_or(0, |v| v.0),
                        r.get(k).map_or(0, |v| v.0)
                    ),
                    l.get(k).map(|v| v.1),
                    r.get(k).map(|v| v.1),
                );
            }
            let (i, j) = diff.changed.first().map_or_else(
                || (diff.missing.first().copied(), diff.extra.first().copied()),
                |&(i, j)| (Some(i), Some(j)),
            );
            difference(
                DifferenceKind::Rows,
                format!(
                    "Unmatched rows: {} left, {} right.",
                    x.len() - matched,
                    y.len() - matched
                ),
                i,
                j,
            );
        }
        let order = indices(left, a.order)?;
        if order != indices(right, b.order)? {
            difference(
                DifferenceKind::Order,
                format!("ORDER BY keys: {:?} vs {:?}.", a.order, b.order),
                None,
                None,
            );
        } else if !order.is_empty()
            && matched == x.len()
            && matched == y.len()
            && let Some(i) = x
                .iter()
                .zip(y)
                .position(|(x, y)| order.iter().any(|&k| x[k] != y[k]))
        {
            // Equal bags plus equal key sequences imply equal bags in every tie group.
            difference(
                DifferenceKind::Order,
                format!("First different ORDER BY key at row {}.", i + 1),
                Some(i),
                Some(i),
            );
        }
    }
    pair.coverage.push(Coverage {
        context,
        matched,
        both_blank: 0,
        tolerated: 0,
    });
    Ok(())
}
