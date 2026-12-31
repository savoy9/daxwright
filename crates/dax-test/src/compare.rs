use dax_contract::{
    Cell, Coverage, Difference, DifferenceKind, QueryPair, QueryResult, ResultSet, RowComparison,
    Value,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default, Clone, Copy)]
pub(crate) struct Tolerance {
    pub absolute: f64,
    pub relative: f64,
    pub currency: u64,
}

impl Tolerance {
    pub(crate) fn equal(self, x: &Value, y: &Value) -> bool {
        if x == y {
            return true;
        }
        match (x, y) {
            (Value::Currency(a), Value::Currency(b)) => a.abs_diff(*b) <= self.currency,
            (Value::Double(a), Value::Double(b)) if a.is_finite() && b.is_finite() => {
                let delta = (a - b).abs();
                let scale = a.abs().max(b.abs());
                let relative = if delta.is_infinite() {
                    (a / scale - b / scale).abs()
                } else {
                    delta / scale
                };
                delta <= self.absolute || (self.relative > 0. && relative <= self.relative)
            }
            _ => false,
        }
    }
}

fn key_cell(cell: &Value) -> Result<&Value, String> {
    if matches!(cell, Value::Double(n) if !n.is_finite()) {
        return Err("Non-finite row key.".into());
    }
    Ok(normalized(cell))
}

pub(crate) fn normalized(cell: &Value) -> &Value {
    match cell {
        Value::Double(0.0) => &Value::Double(0.0),
        cell => cell,
    }
}

fn leftovers(
    diff: &mut RowComparison,
    unmatched: Vec<usize>,
    mut extra: impl Iterator<Item = usize>,
) {
    for i in unmatched {
        if let Some(j) = extra.next() {
            diff.changed.push((i, j));
        } else {
            diff.missing.push(i);
        }
    }
    diff.extra.extend(extra);
}

fn exact_group(
    left: &[usize],
    right: &[usize],
    expected: &[Vec<Value>],
    actual: &[Vec<Value>],
    diff: &mut RowComparison,
) -> Result<(), String> {
    let key = |row: &[Value]| {
        serde_json::to_vec(&row.iter().map(normalized).collect::<Vec<_>>())
            .map_err(|e| e.to_string())
    };
    let mut positions = BTreeMap::<_, Vec<usize>>::new();
    for &j in right.iter().rev() {
        positions.entry(key(&actual[j])?).or_default().push(j);
    }
    let mut unmatched = Vec::new();
    for &i in left {
        if positions
            .get_mut(&key(&expected[i])?)
            .and_then(Vec::pop)
            .is_some()
        {
            diff.matched += 1;
        } else {
            unmatched.push(i);
        }
    }
    let mut extra: Vec<_> = positions.into_values().flatten().collect();
    extra.sort_unstable();
    leftovers(diff, unmatched, extra.into_iter());
    Ok(())
}

// Greedy pairing can steal the only match for another row within tolerance.
// Find an augmenting path, iteratively so large duplicate groups cannot overflow the stack.
fn tolerant_group(
    left: &[usize],
    right: &[usize],
    equal: impl Fn(usize, usize) -> bool,
    diff: &mut RowComparison,
    remaining: &mut usize,
) -> Result<(), String> {
    let mut owner: Vec<Option<usize>> = vec![None; right.len()];
    let mut unmatched = Vec::new();
    for &start in left {
        let mut queue = VecDeque::from([(start, None)]);
        let mut via = vec![None; right.len()];
        let found = 'search: loop {
            let Some((i, previous)) = queue.pop_front() else {
                break false;
            };
            *remaining = remaining.checked_sub(right.len()).ok_or(
                "Tolerance matching budget exhausted. Add exact keys or use ordered results.",
            )?;
            for (j, &row) in right.iter().enumerate() {
                if via[j].is_some() || !equal(i, row) {
                    continue;
                }
                via[j] = Some((i, previous));
                if let Some(other) = owner[j] {
                    queue.push_back((other, Some(j)));
                } else {
                    let mut next = Some(j);
                    while let Some(k) = next {
                        let (i, prev) = via[k].unwrap();
                        owner[k] = Some(i);
                        next = prev;
                    }
                    break 'search true;
                }
            }
        };
        if found {
            diff.matched += 1;
        } else {
            unmatched.push(start);
        }
    }
    let extra = right
        .iter()
        .zip(owner)
        .filter_map(|(&j, i)| i.is_none().then_some(j));
    leftovers(diff, unmatched, extra);
    Ok(())
}

pub(crate) fn rows(
    expected: &[Vec<Value>],
    actual: &[Vec<Value>],
    keys: &[usize],
    ordered: bool,
    tolerance: Tolerance,
) -> Result<RowComparison, String> {
    let mut groups = BTreeMap::<String, [Vec<usize>; 2]>::new();
    for (side, rows) in [expected, actual].iter().enumerate() {
        for (i, row) in rows.iter().enumerate() {
            let key = if ordered {
                i.to_string()
            } else {
                let key = keys
                    .iter()
                    .map(|&k| key_cell(&row[k]))
                    .collect::<Result<Vec<_>, _>>()?;
                serde_json::to_string(&key).map_err(|e| e.to_string())?
            };
            groups.entry(key).or_default()[side].push(i);
        }
    }
    let equal = |i: usize, j: usize| {
        expected[i]
            .iter()
            .zip(&actual[j])
            .all(|(x, y)| tolerance.equal(x, y))
    };
    let mut diff = RowComparison::default();
    let mut remaining = 4_000_000;
    for [left, right] in groups.values() {
        if tolerance.relative == 0. && tolerance.currency == 0 && tolerance.absolute == 0. {
            exact_group(left, right, expected, actual, &mut diff)?;
        } else {
            tolerant_group(left, right, equal, &mut diff, &mut remaining)?;
        }
    }
    Ok(diff)
}

fn index(
    set: &ResultSet,
    generated_total: bool,
) -> Result<(usize, BTreeMap<String, usize>), String> {
    let mut columns = BTreeMap::new();
    for (i, column) in set.columns.iter().enumerate() {
        if columns.insert(column.name.as_str(), i).is_some() {
            return Err("Duplicate result column. Give each output a unique name.".into());
        }
    }
    let value = columns
        .remove("[value]")
        .ok_or("Expected an output named [value]; every other column is a row key.")?;
    if generated_total {
        // The single total has no keys. Its other outputs describe sampling.
        columns.clear();
    }
    let mut rows = BTreeMap::new();
    for (i, row) in set.rows.iter().enumerate() {
        if row.len() != set.columns.len() {
            return Err("Incomplete result row.".into());
        }
        if matches!(row[value], Value::Double(n) if n.is_nan()) {
            return Err("Cannot establish equality for a NaN result.".into());
        }
        let mut key = BTreeMap::new();
        for (name, &column) in &columns {
            key.insert(name, key_cell(&row[column])?);
        }
        // The wire encoding distinguishes types and preserves all integer digits.
        let key = serde_json::to_string(&key).map_err(|e| e.to_string())?;
        if rows.insert(key, i).is_some() {
            return Err("Duplicate row key. Include all grouping and subtotal columns.".into());
        }
    }
    Ok((value, rows))
}

/// Pick a replayable counterexample in EVALUATE then typed key order.
/// A row suppressed on one side is not an evaluated blank.
pub fn first_cell(
    a: &[ResultSet],
    b: &[ResultSet],
    generated: bool,
) -> Result<(usize, Option<Cell>), String> {
    if a.len() != b.len() {
        return Err("Cannot pair different result counts.".into());
    }
    let mut matched = 0;
    let mut missing = false;
    for (ordinal, (x, y)) in a.iter().zip(b).enumerate() {
        let (i, left) = index(x, false)?;
        let (j, right) = index(y, false)?;
        missing |= left.keys().ne(right.keys());
        for (key, row) in left {
            let Some(&other) = right.get(&key) else {
                continue;
            };
            matched += 1;
            if x.rows[row][i] != y.rows[other][j] {
                let row = x
                    .columns
                    .iter()
                    .zip(&x.rows[row])
                    .filter(|(c, _)| c.name != "[value]" && !(generated && c.name == "[__keep]"))
                    .map(|(c, v)| (c.name.clone(), v.clone()))
                    .collect();
                return Ok((
                    matched,
                    Some(Cell {
                        result_set: ordinal as u32,
                        column: "[value]".into(),
                        row,
                    }),
                ));
            }
        }
    }
    if matched == 0 || missing {
        return Err("No paired counterexample: empty or unmatched rows. Keep both outputs or specify --cell.".into());
    }
    Ok((matched, None))
}

fn record(pair: &mut QueryPair, difference: Difference) {
    pair.differences += 1;
    if pair.first_differences.len() < 5 {
        pair.first_differences.push(difference);
    }
}

pub(crate) fn compare(
    subject: &str,
    left: usize,
    queries: &[QueryResult],
    contexts: &[String],
    tolerance: f64,
) -> Result<QueryPair, String> {
    let tolerance = Tolerance {
        absolute: tolerance,
        ..Default::default()
    };
    let a = &queries[left].result_sets;
    let b = &queries[left + 1].result_sets;
    let mut pair = QueryPair {
        subject: subject.into(),
        left,
        right: left + 1,
        coverage: Vec::new(),
        differences: 0,
        first_differences: Vec::new(),
    };
    if a.is_empty() || b.is_empty() {
        if a.is_empty() != b.is_empty() {
            record(
                &mut pair,
                Difference {
                    kind: DifferenceKind::EngineError,
                    detail: None,
                    result_set: None,
                    left_row: None,
                    right_row: None,
                },
            );
        }
        return Ok(pair);
    }
    if a.len() != contexts.len() || b.len() != contexts.len() {
        return Err("Cannot compare incomplete result sets.".into());
    }
    for (result_set, context) in contexts.iter().enumerate() {
        let (a, b) = (&a[result_set], &b[result_set]);
        let (ai, ar) = index(a, context == "total")?;
        let (bi, br) = index(b, context == "total")?;
        let names = |set: &ResultSet| {
            set.columns
                .iter()
                .map(|c| c.name.clone())
                .collect::<BTreeSet<_>>()
        };
        if names(a) != names(b) {
            return Err("The two queries returned different key columns.".into());
        }
        let mut coverage = Coverage {
            context: context.clone(),
            matched: 0,
            both_blank: 0,
            tolerated: 0,
        };
        for key in ar.keys().chain(br.keys()).collect::<BTreeSet<_>>() {
            let left_row = ar.get(key).copied();
            let right_row = br.get(key).copied();
            let kind = if let (Some(i), Some(j)) = (left_row, right_row) {
                coverage.matched += 1;
                let (x, y) = (&a.rows[i][ai], &b.rows[j][bi]);
                if x == y {
                    coverage.both_blank += usize::from(*x == Value::Blank);
                    continue;
                }
                if tolerance.equal(x, y) {
                    coverage.tolerated += 1;
                    continue;
                }
                if std::mem::discriminant(x) == std::mem::discriminant(y) {
                    DifferenceKind::Value
                } else {
                    DifferenceKind::Type
                }
            } else {
                DifferenceKind::MissingRow
            };
            record(
                &mut pair,
                Difference {
                    kind,
                    detail: None,
                    result_set: Some(result_set),
                    left_row,
                    right_row,
                },
            );
        }
        pair.coverage.push(coverage);
    }
    Ok(pair)
}
