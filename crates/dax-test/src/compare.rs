use dax_contract::{
    Cell, Coverage, Difference, DifferenceKind, QueryPair, QueryResult, ResultSet, Value,
};
use std::collections::{BTreeMap, BTreeSet};

fn index(set: &ResultSet) -> Result<(usize, BTreeMap<String, usize>), String> {
    let mut columns = BTreeMap::new();
    for (i, column) in set.columns.iter().enumerate() {
        if columns.insert(column.name.as_str(), i).is_some() {
            return Err("Duplicate result column. Give each output a unique name.".into());
        }
    }
    let value = columns
        .remove("[value]")
        .ok_or("Expected an output named [value]; every other column is a row key.")?;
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
            let cell = match &row[column] {
                Value::Double(n) if !n.is_finite() => return Err("Non-finite row key.".into()),
                Value::Double(0.0) => &Value::Double(0.0),
                cell => cell,
            };
            key.insert(name, cell);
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
        let (i, left) = index(x)?;
        let (j, right) = index(y)?;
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
        let (ai, ar) = index(a)?;
        let (bi, br) = index(b)?;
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
                if let (Value::Double(x), Value::Double(y)) = (x, y)
                    && (x - y).abs() <= tolerance
                {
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
