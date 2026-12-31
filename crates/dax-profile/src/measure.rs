use crate::summary::{add_plan, include_query, scan};
use dax_contract::profile::{Cache, Plan, Run, Timings};
use std::collections::HashMap;
use xmla_rs::trace::{
    EventClass::{self, *},
    TraceEvent,
};

pub const CLASSES: &[EventClass] = &[
    QueryBegin,
    QueryEnd,
    ExecutionMetrics,
    DaxQueryPlan,
    VertiPaqSeQueryBegin,
    VertiPaqSeQueryEnd,
    VertiPaqSeQueryCacheMatch,
    DirectQueryBegin,
    DirectQueryEnd,
];

// DISCOVER_TRACE_EVENT_CATEGORIES uses class-local IDs, not the AMO enum.
const SCAN: i64 = 0;
const INTERNAL: i64 = 10;
const BATCH: i64 = 5;
const MISSING: &str = "Incomplete trace: missing or invalid timing fields.";
const STORAGE: &str = "Incomplete trace: storage events disagree with reported work.";
const METRICS: &str = "Incomplete trace: missing or invalid ExecutionMetrics.";
type Result<T> = std::result::Result<T, &'static str>;

// The driver has already matched query/request IDs and balanced begin/end pairs.
// Borrow text only for this calculation; never format or serialize an event.
pub struct Event<'a> {
    class: EventClass,
    sub: Option<i64>,
    activity: Option<&'a str>,
    start_us: Option<i64>,
    end_us: Option<i64>,
    duration: Option<i64>,
    cpu: Option<i64>,
    text: Option<&'a str>,
}

impl<'a> From<&'a TraceEvent> for Event<'a> {
    fn from(e: &'a TraceEvent) -> Self {
        Self {
            class: e.class,
            sub: e.subclass(),
            activity: e.activity_id(),
            start_us: e.start_time().map(|t| t.and_utc().timestamp_micros()),
            end_us: e.end_time().map(|t| t.and_utc().timestamp_micros()),
            duration: e.duration(),
            cpu: e.cpu_time(),
            text: e.text_data(),
        }
    }
}

#[derive(Clone, Copy)]
struct Interval {
    start: i64,
    end: i64,
    ms: u64,
}

fn number(value: Option<i64>) -> Result<u64> {
    value
        .and_then(|n| u32::try_from(n).ok())
        .map(u64::from)
        .ok_or(MISSING)
}

impl Event<'_> {
    fn interval(&self) -> Result<Interval> {
        let start = self.start_us.ok_or(MISSING)?;
        let mut end = self.end_us.ok_or(MISSING)?;
        let duration = number(self.duration)?;
        let span = end.checked_sub(start).filter(|&s| s >= 0).ok_or(MISSING)?;
        if span == 0 {
            end = start.checked_add(duration as i64 * 1000).ok_or(MISSING)?;
        }
        Ok(Interval {
            start,
            end,
            ms: duration.max((span as u64 + 500) / 1000),
        })
    }
}

// Use duration for a full scan and only the uncovered tail for overlapping scans.
fn elapsed(intervals: &mut [Interval]) -> u64 {
    intervals.sort_by_key(|i| (i.start, i.end));
    let mut last = i64::MIN;
    let mut ms = 0;
    for i in intervals {
        if i.start >= last {
            ms += i.ms;
        } else if i.end > last {
            ms += i.end.abs_diff(last) / 1000;
        }
        last = last.max(i.end);
    }
    ms
}

#[derive(Default)]
struct Work {
    outer: usize,
    internal: usize,
    hits: usize,
}

fn check_metrics(
    text: &str,
    timings: &Timings<u64>,
    vp_count: usize,
    rows: Option<usize>,
) -> Result<()> {
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(text).map_err(|_| METRICS)?;
    let field = |key: &str| {
        object
            .get(key)
            .map(|v| v.as_u64().ok_or(METRICS))
            .transpose()
    };
    let cpu = field("totalCpuTimeMs")?.ok_or(METRICS)?;
    let duration = field("durationMs")?.ok_or(METRICS)?;
    // Metrics and QueryEnd can straddle a timer tick. A nonzero counter
    // without the corresponding kind of event is never a rounding error.
    if cpu.abs_diff(timings.cpu_ms) > 16
        || duration.saturating_add(16) < timings.total_ms
        || field("queryResultRows")?
            .zip(rows)
            .is_some_and(|(n, rows)| n != rows as u64)
    {
        return Err(METRICS);
    }
    match field("vertipaqJobCpuTimeMs")? {
        Some(n) if (vp_count == 0 && n != 0) || n.abs_diff(timings.vertipaq_cpu_ms) > 16 => {
            return Err(STORAGE);
        }
        None if timings.vertipaq_cpu_ms != 0 => return Err(STORAGE),
        _ => {}
    }
    for key in [
        "directQueryTotalTimeMs",
        "directQueryExecutionTimeMs",
        "externalQueryExecutionTimeMs",
    ] {
        if let Some(ms) = field(key)?
            && ms != 0
            && (timings.scans == vp_count as u64 || ms > timings.direct_query_ms + 16)
        {
            return Err(STORAGE);
        }
    }
    if field("directQueryRequestCount")?.is_some_and(|n| n != timings.scans - vp_count as u64) {
        return Err(STORAGE);
    }
    Ok(())
}

pub fn measure(
    events: &[Event<'_>],
    cache: Cache,
    rows: Option<usize>,
    details: bool,
) -> Result<Run> {
    let one = |class| {
        let mut matching = events.iter().filter(|e| e.class == class);
        matching
            .next()
            .filter(|_| matching.next().is_none())
            .ok_or(MISSING)
    };
    one(QueryBegin)?;
    let end = one(QueryEnd)?;
    let query = end.interval()?;
    let metrics = one(ExecutionMetrics)?.text.ok_or(METRICS)?;
    let mut plan = Plan::default();
    let mut work = HashMap::<&str, Work>::new();
    let mut storage = Vec::new();
    let mut source_query_ms = Vec::new();
    let mut scans = Vec::new();
    let mut cpu = 0;
    let mut hits = 0;
    let mut batch = None;
    for e in events {
        match e.class {
            DaxQueryPlan => add_plan(
                &mut plan,
                e.sub.ok_or(MISSING)?,
                e.text.ok_or(MISSING)?,
                details,
            )?,
            VertiPaqSeQueryCacheMatch => {
                work.entry(e.activity.ok_or(STORAGE)?).or_default().hits += 1;
                hits += 1;
            }
            VertiPaqSeQueryBegin if e.sub == Some(BATCH) => {
                if batch.replace(cpu).is_some() {
                    return Err(STORAGE);
                }
            }
            VertiPaqSeQueryEnd => {
                let time = e.interval()?;
                let cost = number(e.cpu)?;
                match e.sub {
                    Some(INTERNAL | 11 | 12) => {
                        work.entry(e.activity.ok_or(STORAGE)?).or_default().internal += 1;
                        continue;
                    }
                    Some(SCAN | 1 | 2 | 30 | 40) => {
                        work.entry(e.activity.ok_or(STORAGE)?).or_default().outer += 1;
                        cpu += cost;
                    }
                    Some(BATCH) => {
                        // Batch CPU already includes work done by enclosed scans.
                        cpu = cpu.max(batch.take().ok_or(STORAGE)? + cost);
                    }
                    _ => return Err(STORAGE),
                }
                storage.push(time);
                let text = e.text.ok_or(STORAGE)?;
                scans.push((scan(text, time.ms, Some(cost), false), text));
            }
            DirectQueryEnd => {
                let time = e.interval()?;
                source_query_ms.push(time.ms);
                storage.push(time);
                let text = e.text.unwrap_or_default();
                scans.push((
                    scan(
                        text,
                        time.ms,
                        e.cpu.map(|n| number(Some(n))).transpose()?,
                        true,
                    ),
                    text,
                ));
            }
            _ => {}
        }
    }
    // Several cache nodes can share one scan. They cannot explain zero
    // storage events, even when the missing scan consumed no CPU.
    if (plan.cache_nodes > 0 && scans.is_empty())
        || batch.is_some()
        || work
            .values()
            .any(|w| w.outer == 0 || w.hits > w.outer || w.internal + w.hits < w.outer)
    {
        return Err(STORAGE);
    }
    if plan.logical_lines == 0 || (plan.physical_lines == 0 && plan.source_tree_lines == 0) {
        return Err("Incomplete trace: missing logical or physical query plan.");
    }
    let mut timings = Timings {
        total_ms: query.ms,
        fe_ms: query.ms,
        se_ms: 0,
        cpu_ms: number(end.cpu)?,
        vertipaq_cpu_ms: cpu,
        scans: scans.len() as u64,
        callback_scans: scans.iter().filter(|(s, _)| s.callback).count() as u64,
        cache_hits: hits,
        direct_query_ms: source_query_ms.iter().sum(),
    };
    let vp_count = storage.len() - source_query_ms.len();
    check_metrics(metrics, &timings, vp_count, rows)?;
    // Preserve the formula engine time outside the first and last scan.
    // Keep sub-millisecond precision until the two outer gaps have been added.
    if let (Some(first), Some(last)) = (
        storage.iter().map(|i| i.start).min(),
        storage.iter().map(|i| i.end).max(),
    ) {
        if first < query.start.saturating_sub(16_000) || last > query.end.saturating_add(16_000) {
            return Err(STORAGE);
        }
        let edges = ((first - query.start).max(0) + (query.end - last).max(0)) as u64 / 1000;
        timings.se_ms = elapsed(&mut storage).min(query.ms.saturating_sub(edges));
        timings.fe_ms -= timings.se_ms;
    }
    let mut warnings = vec![];
    if timings.callback_scans != 0 {
        warnings.push("Row-by-row callback (CallbackDataID): the storage engine calls back into the formula engine; check repeated work on warm runs.".into());
    }
    scans.sort_by_key(|(s, _)| std::cmp::Reverse((s.duration_ms, s.cpu_ms)));
    let top_scans = scans
        .into_iter()
        .take(5)
        .map(|(mut scan, text)| {
            if details {
                include_query(&mut scan, text);
            }
            scan
        })
        .collect();
    Ok(Run::Measured {
        cache,
        timings,
        top_scans,
        source_query_ms,
        plan,
        warnings,
    })
}

#[cfg(test)]
mod tests;
