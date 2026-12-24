use dax_contract::profile::{Plan, Run, Scan, Series, Timings};

pub fn add_plan(plan: &mut Plan, sub: i64, text: &str) -> Result<(), &'static str> {
    let lines = match sub {
        1 | 4 => &mut plan.logical_lines,
        2 => &mut plan.physical_lines,
        3 => &mut plan.source_tree_lines,
        _ => return Ok(()),
    };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        *lines += 1;
        plan.cache_nodes += usize::from(line.starts_with("Cache:"));
        if let Some((_, records)) = line.split_once("#Records=")
            && let Ok(n) = records
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse()
        {
            plan.max_records = Some(plan.max_records.unwrap_or(0).max(n));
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

pub fn scan(mut text: &str, duration_ms: u64, cpu_ms: Option<u64>, direct_query: bool) -> Scan {
    let mut columns = Vec::new();
    let mut more_columns = false;
    let mut callback = false;
    // Only project qualified identifiers. Do not return snippets of predicates,
    // literals, comments, source SQL, or the DAX inside a callback.
    while !text.is_empty() {
        if !direct_query && text.starts_with("[CallbackDataID(") {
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
            callback |= !direct_query && text.starts_with("CallbackDataID(");
            text = &text[first.len_utf8()..];
            continue;
        }
        let Some((table, tail)) = delimited(text, if first == '[' { ']' } else { first }) else {
            break;
        };
        text = tail;
        let column = match first {
            '[' => text.strip_prefix('.').filter(|t| t.starts_with('[')),
            '\'' if !direct_query && text.starts_with('[') => Some(text),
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
    }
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
        )
        .unwrap();
        assert_eq!(plan.cache_nodes, 30_000);
        assert_eq!(plan.max_records, Some(4321));
        assert!(serde_json::to_string(&plan).unwrap().len() < 128);
    }
}
