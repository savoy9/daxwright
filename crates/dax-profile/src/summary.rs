use dax_contract::profile::{ColumnCost, Plan, PlanOperator, Ranking, Run, Scan, Series, Timings};

pub fn add_plan(plan: &mut Plan, sub: i64, text: &str, details: bool) -> Result<(), &'static str> {
    let lines = match sub {
        1 | 4 => &mut plan.logical_lines,
        2 => &mut plan.physical_lines,
        3 => &mut plan.source_tree_lines,
        _ => return Ok(()),
    };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        *lines += 1;
        plan.cache_nodes += usize::from(line.starts_with("Cache:"));
        if let Some((prefix, records)) = line.split_once("#Records=")
            && let Ok(n) = records
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse()
        {
            plan.max_records = Some(plan.max_records.unwrap_or(0).max(n));
            if details && sub == 2 {
                let Some((operator, _)) = prefix
                    .split_once(':')
                    .filter(|(name, _)| !name.is_empty() && name.len() <= 128)
                else {
                    plan.more_operators = true;
                    continue;
                };
                let top = &mut plan.top_operators;
                let index = top.partition_point(|op| op.records >= n);
                top.insert(
                    index,
                    PlanOperator {
                        line: *lines,
                        operator: operator.to_owned(),
                        records: n,
                    },
                );
                if top.len() > 5 {
                    top.pop();
                    plan.more_operators = true;
                }
            }
        }
    }
    Ok(())
}

// Delimited identifiers double the closing character to escape it.
fn delimited(text: &str, end: char) -> Option<(&str, &str)> {
    let mut rest = &text[1..];
    loop {
        let (_, tail) = rest.split_once(end)?;
        if let Some(next) = tail.strip_prefix(end) {
            rest = next;
        } else {
            return Some((&text[1..text.len() - tail.len() - 1], tail));
        }
    }
}

pub fn scan(text: &str, duration_ms: u64, cpu_ms: Option<u64>, direct_query: bool) -> Scan {
    let mut columns = Vec::new();
    let mut more_columns = false;
    let mut callback = false;
    // Only xmSQL has known quoting rules. Source SQL can hide bracketed
    // text inside dialect-specific literals, comments and aliases.
    let mut text = if direct_query { "" } else { text };
    // Keep predicates, literals and comments out of the default summary.
    while !text.is_empty() {
        if text.starts_with("[CallbackDataID(") {
            callback = true;
            text = &text[1..];
            continue;
        }
        if text.starts_with("--") || text.starts_with("//") {
            text = text.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        if text.starts_with("/*") {
            text = text.split_once("*/").map_or("", |(_, rest)| rest);
            continue;
        }
        let first = text.chars().next().unwrap();
        if !matches!(first, '[' | '\'' | '"') {
            callback |= text.starts_with("CallbackDataID(");
            text = &text[first.len_utf8()..];
            continue;
        }
        let Some((table, tail)) = delimited(text, if first == '[' { ']' } else { first }) else {
            break;
        };
        text = tail;
        let column = match first {
            '[' => text.strip_prefix('.').filter(|t| t.starts_with('[')),
            '\'' if text.starts_with('[') => Some(text),
            _ => None,
        };
        if let Some((column, tail)) = column.and_then(|t| delimited(t, ']')) {
            text = tail;
            if table.is_empty() || column.is_empty() || table.len() > 512 || column.len() > 512 {
                more_columns = true;
                continue;
            }
            let table = if first == '[' {
                table.replace("]]", "]")
            } else {
                table.replace("''", "'")
            };
            let name = format!("{}[{column}]", dax_core::quote_table_name(&table));
            if !columns.contains(&name) {
                if columns.len() < 32 {
                    columns.push(name);
                } else {
                    more_columns = true;
                }
            }
        }
    }
    Scan {
        duration_ms,
        cpu_ms,
        direct_query,
        columns,
        more_columns,
        callback,
        query: None,
        query_truncated: false,
        estimated_rows: None,
        estimated_bytes: None,
    }
}

pub fn include_query(scan: &mut Scan, text: &str) {
    const MAX_BYTES: usize = 4096;
    let text = text.trim();
    if !scan.direct_query
        && let Some(footer) = text.lines().next_back()
        && let Some(size) = footer.strip_prefix("[Estimated size (volume, marshalling bytes): ")
        && let Some((rows, bytes)) = size.strip_suffix(']').and_then(|s| s.split_once(", "))
        && let (Ok(rows), Ok(bytes)) = (rows.parse(), bytes.parse())
    {
        scan.estimated_rows = Some(rows);
        scan.estimated_bytes = Some(bytes);
    }
    let mut prefix = &text[..text.floor_char_boundary(MAX_BYTES)];
    scan.query_truncated = prefix.len() < text.len();
    if scan.query_truncated
        && let Some(end) = prefix.rfind(char::is_whitespace)
        && end >= MAX_BYTES / 2
    {
        prefix = &prefix[..end];
    }
    scan.query = (!prefix.is_empty()).then(|| prefix.trim_end().to_owned());
}

pub fn summarize(series: &mut Series) {
    let samples: Vec<_> = series
        .runs
        .iter()
        .filter_map(|run| match run {
            Run::Measured { timings, .. } => Some(timings),
            Run::Failed { .. } => None,
        })
        .collect();
    let n = samples.len();
    if n == 0 {
        return;
    }
    let median = |field: fn(&Timings<u64>) -> u64| {
        let mut values: Vec<_> = samples.iter().copied().map(field).collect();
        values.sort_unstable();
        (values[(n - 1) / 2] as f64 + values[n / 2] as f64) / 2.0
    };
    series.median = Some(Timings {
        total_ms: median(|t| t.total_ms),
        fe_ms: median(|t| t.fe_ms),
        se_ms: median(|t| t.se_ms),
        cpu_ms: median(|t| t.cpu_ms),
        vertipaq_cpu_ms: median(|t| t.vertipaq_cpu_ms),
        scans: median(|t| t.scans),
        callback_scans: median(|t| t.callback_scans),
        cache_hits: median(|t| t.cache_hits),
        direct_query_ms: median(|t| t.direct_query_ms),
    });
    let totals = samples.iter().map(|t| t.total_ms);
    series.range_ms = Some(totals.clone().max().unwrap() - totals.min().unwrap());
}

pub fn above_noise(a: &Series, b: &Series, saved: f64) -> bool {
    a.runs.len() >= 3
        && a.runs.len() == b.runs.len()
        && a.runs
            .iter()
            .chain(&b.runs)
            .all(|run| matches!(run, Run::Measured { .. }))
        && matches!((a.range_ms, b.range_ms), (Some(x), Some(y)) if saved > x.saturating_add(y).max(17) as f64)
}

pub fn failure(run: &Run) -> Option<String> {
    match run {
        Run::Failed { reason, .. } => Some(reason.clone()),
        Run::Measured { .. } => None,
    }
}

pub fn rank(baseline: &Series, mut columns: Vec<ColumnCost>, rounds: usize) -> Ranking {
    let baseline_complete = baseline.runs.len() == rounds
        && baseline
            .runs
            .iter()
            .all(|r| matches!(r, Run::Measured { .. }));
    for column in &mut columns {
        if column.reason.is_some() {
            continue;
        }
        let mut series = Series {
            runs: std::mem::take(&mut column.runs),
            ..Default::default()
        };
        summarize(&mut series);
        column.measured = series
            .runs
            .iter()
            .filter(|r| matches!(r, Run::Measured { .. }))
            .count();
        column.range_ms = series.range_ms;
        if column.measured != rounds || !baseline_complete {
            column.reason = Some(series.runs.iter().find_map(failure).unwrap_or_else(|| {
                if series.runs.is_empty() {
                    "Not tried before profiling stopped.".into()
                } else {
                    "Incomplete measurement or baseline.".into()
                }
            }));
        }
        if let (Some(a), Some(b)) = (baseline.median, series.median) {
            let saved = a.total_ms - b.total_ms;
            column.saved_ms = Some(saved);
            column.saving_above_noise =
                Some(column.reason.is_none() && above_noise(baseline, &series, saved));
        }
        column.runs = series.runs;
    }
    // Do not break ties between inconclusive estimates with timer noise.
    let score = |c: &ColumnCost| {
        c.saved_ms
            .filter(|_| c.saving_above_noise == Some(true))
            .unwrap_or_default()
    };
    columns.sort_by(|a, b| score(b).total_cmp(&score(a)));
    Ranking {
        complete: baseline_complete && columns.iter().all(|c| c.reason.is_none()),
        note: "Only savings above noise are ranked; other outputs are inconclusive. Omissions can change rows. Shared costs do not add up. Grouping keys stay in place.".into(),
        columns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_only_and_bounded_plan() {
        let s = scan(
            r#"SELECT [Stock].[Qty], [Stock].[Qty], [CallbackDataID('It''s'[Qty])] WHERE [Stock].[Sku] = "[secret].[data]" /* [private].[name] */"#,
            42,
            Some(55),
            false,
        );
        assert_eq!(s.columns, ["'Stock'[Qty]", "'It''s'[Qty]", "'Stock'[Sku]"]);
        assert!(s.callback);
        let mut plan = Plan::default();
        add_plan(
            &mut plan,
            2,
            &"Cache: secret #Records=4321 foo\n".repeat(30_000),
            false,
        )
        .unwrap();
        assert_eq!(plan.cache_nodes, 30_000);
        assert_eq!(plan.max_records, Some(4321));
        assert!(serde_json::to_string(&plan).unwrap().len() < 128);
    }

    #[test]
    fn a_counted_but_unnamed_operator_makes_details_incomplete() {
        for name in [
            "no separator".into(),
            ":".into(),
            format!("{}:", "x".repeat(129)),
        ] {
            let mut plan = Plan::default();
            add_plan(&mut plan, 2, &format!("{name} #Records=2"), true).unwrap();
            assert!(plan.more_operators);
            assert!(plan.top_operators.is_empty());
            assert_eq!(plan.max_records, Some(2));
        }
    }

    #[test]
    fn rank_physical_operators_across_plans_and_keep_line_order_for_ties() {
        let mut plan = Plan::default();
        add_plan(&mut plan, 1, "Logical: #Records=900", true).unwrap();
        add_plan(&mut plan, 2, "\nNoCount:\nSmall: #Records=1\nA: #Records=50\nB: #Records=50\nC: #Records=2\nD: #Records=3", true).unwrap();
        add_plan(
            &mut plan,
            2,
            "Spool: IterPhyOp #Records=85 #KeyCols=1",
            true,
        )
        .unwrap();
        assert_eq!(plan.max_records, Some(900));
        assert!(plan.more_operators);
        assert_eq!(
            plan.top_operators
                .iter()
                .map(|op| (op.line, op.operator.as_str(), op.records))
                .collect::<Vec<_>>(),
            [
                (7, "Spool", 85),
                (3, "A", 50),
                (4, "B", 50),
                (6, "D", 3),
                (5, "C", 2)
            ]
        );
    }

    #[test]
    fn a_long_scan_keeps_its_estimates_and_a_valid_utf8_prefix() {
        let mut s = scan("", 1, None, false);
        let text = format!(
            "SELECT {}\n[Estimated size (volume, marshalling bytes): 74, 1184]",
            "界".repeat(2000)
        );
        include_query(&mut s, &text);
        let prefix = s.query.unwrap();
        assert!(s.query_truncated && prefix.len() <= 4096 && text.starts_with(&prefix));
        assert_eq!(
            (s.estimated_rows, s.estimated_bytes),
            (Some(74), Some(1184))
        );
    }
}
