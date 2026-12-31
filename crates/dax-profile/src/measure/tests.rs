use super::*;
use crate::summary::{above_noise, summarize};
use dax_contract::profile::Series;

fn measure(events: &[Event<'_>], cache: Cache, rows: Option<usize>) -> Result<Run> {
    super::measure(events, cache, rows, false)
}

fn event(class: EventClass, sub: i64, start: i64, end: i64, cpu: i64) -> Event<'static> {
    Event {
        class,
        sub: Some(sub),
        activity: Some("a"),
        start_us: Some(start * 1000),
        end_us: Some(end * 1000),
        duration: Some(end - start),
        cpu: Some(cpu),
        text: Some("test"),
    }
}

fn sample(ms: i64) -> Vec<Event<'static>> {
    let mut metrics = event(ExecutionMetrics, 0, 0, ms, 0);
    metrics.text = Some(r#"{"durationMs":200,"totalCpuTimeMs":100,"queryResultRows":1}"#);
    vec![
        event(QueryBegin, 0, 0, 0, 0),
        event(DaxQueryPlan, 1, 0, 0, 0),
        event(DaxQueryPlan, 2, 0, 0, 0),
        event(QueryEnd, 0, 0, ms, 100),
        metrics,
    ]
}

fn measured(events: &[Event<'_>]) -> Timings<u64> {
    let Run::Measured { timings, .. } = measure(events, Cache::Cold, Some(1)).unwrap() else {
        panic!()
    };
    timings
}

#[test]
fn missing_work_is_not_a_zero_even_when_other_scans_survive() {
    let mut events = sample(100);
    assert_eq!(measured(&events).se_ms, 0);
    events[4].text = Some(r#"{"durationMs":100,"totalCpuTimeMs":100,"vertipaqJobCpuTimeMs":60}"#);
    assert!(measure(&events, Cache::Cold, Some(1)).is_err());
    events.push(event(VertiPaqSeQueryEnd, SCAN, 10, 55, 30));
    events.push(event(VertiPaqSeQueryEnd, INTERNAL, 10, 55, 30));
    assert!(measure(&events, Cache::Cold, Some(1)).is_err());
    events.push(event(VertiPaqSeQueryEnd, SCAN, 40, 80, 30));
    events.push(event(VertiPaqSeQueryEnd, INTERNAL, 40, 80, 30));
    events[7].activity = Some("b");
    events[8].activity = Some("b");
    let t = measured(&events);
    assert_eq!(
        (t.se_ms, t.fe_ms, t.scans, t.vertipaq_cpu_ms),
        (70, 30, 2, 60)
    );
    for i in 0..events.len() {
        let missing = events.remove(i);
        assert!(measure(&events, Cache::Cold, Some(1)).is_err(), "event {i}");
        events.insert(i, missing);
    }
    events[5].duration = None;
    assert!(measure(&events, Cache::Cold, Some(1)).is_err());
}

#[test]
fn explicit_zero_metrics_allow_absent_storage_events_but_positive_work_does_not() {
    let mut events = sample(100);
    events[4].text = Some(
        r#"{"durationMs":100,"totalCpuTimeMs":100,"vertipaqJobCpuTimeMs":0,"directQueryTotalTimeMs":0,"directQueryRequestCount":0}"#,
    );
    assert_eq!(measured(&events).scans, 0);
    for metrics in [
        r#"{"durationMs":100,"totalCpuTimeMs":100,"vertipaqJobCpuTimeMs":1}"#,
        r#"{"durationMs":100,"totalCpuTimeMs":100,"directQueryTotalTimeMs":1}"#,
    ] {
        events[4].text = Some(metrics);
        assert!(measure(&events, Cache::Warm, Some(1)).is_err());
    }
}

#[test]
fn storage_must_fit_the_query_within_timer_resolution() {
    let mut events = sample(100);
    events.push(event(DirectQueryEnd, 0, 10, 200, 0));
    assert!(measure(&events, Cache::Cold, Some(1)).is_err());
    events[5] = event(DirectQueryEnd, 0, -17, 90, 0);
    assert!(measure(&events, Cache::Cold, Some(1)).is_err());
    events[5] = event(DirectQueryEnd, 0, -16, 116, 0);
    assert_eq!(measured(&events).se_ms, 100);
}

#[test]
fn overlapping_storage_engines_share_elapsed_time_but_not_cpu_or_source_waits() {
    let mut events = sample(100);
    events[4].text = Some(
        r#"{"durationMs":100,"totalCpuTimeMs":100,"vertipaqJobCpuTimeMs":20,"directQueryTotalTimeMs":40,"directQueryRequestCount":2}"#,
    );
    for start in [10, 60] {
        events.extend([
            event(VertiPaqSeQueryEnd, INTERNAL, start, start + 20, 10),
            event(VertiPaqSeQueryEnd, SCAN, start, start + 20, 10),
            event(DirectQueryEnd, 0, start + 10, start + 30, 0),
        ]);
    }
    let t = measured(&events);
    assert_eq!((t.se_ms, t.fe_ms), (60, 40));
    assert_eq!((t.vertipaq_cpu_ms, t.direct_query_ms), (20, 40));
}

#[test]
fn cached_scan_still_needs_a_cache_match_and_a_measured_cpu() {
    let mut events = sample(100);
    events[2].text = Some("Cache: #Records=1");
    assert!(measure(&events, Cache::Warm, Some(1)).is_err());
    events.push(event(VertiPaqSeQueryEnd, SCAN, 10, 10, 0));
    assert!(measure(&events, Cache::Warm, Some(1)).is_err());
    events.push(event(VertiPaqSeQueryCacheMatch, 199, 10, 10, 0));
    assert_eq!(measured(&events).cache_hits, 1);
    events[5].cpu = None;
    assert!(measure(&events, Cache::Warm, Some(1)).is_err());
}

#[test]
fn a_batch_does_not_charge_its_enclosed_scans_twice() {
    let mut events = sample(100);
    events[4].text = Some(r#"{"durationMs":100,"totalCpuTimeMs":100,"vertipaqJobCpuTimeMs":40}"#);
    events.extend([
        event(VertiPaqSeQueryBegin, BATCH, 10, 10, 0),
        event(VertiPaqSeQueryEnd, INTERNAL, 15, 45, 30),
        event(VertiPaqSeQueryEnd, SCAN, 15, 45, 30),
        event(VertiPaqSeQueryEnd, BATCH, 10, 60, 40),
    ]);
    let t = measured(&events);
    assert_eq!((t.se_ms, t.vertipaq_cpu_ms, t.scans), (50, 40, 2));
    events.pop();
    assert!(measure(&events, Cache::Warm, Some(1)).is_err());
}

#[test]
fn direct_query_reports_each_source_wait_not_fabricated_cpu() {
    let mut events = sample(100);
    events[4].text = Some(
        r#"{"durationMs":100,"totalCpuTimeMs":100,"directQueryTotalTimeMs":90,"directQueryRequestCount":2}"#,
    );
    events.push(event(DirectQueryEnd, 0, 10, 60, 0));
    assert!(measure(&events, Cache::Warm, Some(1)).is_err());
    events.push(event(DirectQueryEnd, 0, 40, 80, 0));
    events[5].cpu = None;
    let Run::Measured {
        timings,
        source_query_ms,
        top_scans,
        ..
    } = measure(&events, Cache::Warm, Some(1)).unwrap()
    else {
        panic!()
    };
    assert_eq!(source_query_ms, [50, 40]);
    assert_eq!(top_scans[0].cpu_ms, None);
    assert_eq!(
        (
            timings.direct_query_ms,
            timings.se_ms,
            timings.vertipaq_cpu_ms
        ),
        (90, 70, 0)
    );
}

#[test]
fn details_add_storage_text_only_to_top_scans_without_changing_measurements() {
    let mut events = sample(100);
    events[2].text = Some("Spool: #Records=7");
    for ms in 1..=6 {
        let mut source = event(DirectQueryEnd, 0, 10, 10 + ms, 0);
        source.text = Some(if ms == 1 {
            "omitted"
        } else {
            "SELECT [Stock].[Qty], $$[private].[value]$$ /* /* nested */ [hidden].[literal] */"
        });
        events.push(source);
    }
    let plain = measure(&events, Cache::Warm, Some(1)).unwrap();
    let json = serde_json::to_string(&plain).unwrap();
    assert!(!json.contains("private") && !json.contains("Spool"));
    let Run::Measured {
        timings,
        top_scans,
        plan,
        ..
    } = super::measure(&events, Cache::Warm, Some(1), true).unwrap()
    else {
        panic!()
    };
    assert_eq!(timings, measured(&events));
    assert_eq!(top_scans.len(), 5);
    assert!(
        top_scans.iter().all(|s| s.direct_query
            && s.columns.is_empty()
            && s.query.as_deref() == events[6].text)
    );
    assert_eq!(plan.top_operators[0].records, 7);
}

#[test]
fn performance_counts_include_callbacks_outside_the_top_five_and_use_the_worst_run() {
    use crate::performance::assess;
    use dax_contract::{TestVerdict, profile::Profile};
    let mut events = sample(100);
    for ms in 1..=6 {
        let mut scan = event(VertiPaqSeQueryEnd, SCAN, 10, 10 + ms, 0);
        if ms == 1 {
            scan.text = Some("[CallbackDataID(ROUND(...))]");
        }
        events.extend([event(VertiPaqSeQueryEnd, INTERNAL, 10, 10 + ms, 0), scan]);
    }
    let run = measure(&events, Cache::Cold, Some(1)).unwrap();
    assert!(matches!(&run, Run::Measured { top_scans, .. }
            if top_scans.len() == 5 && top_scans.iter().all(|s| !s.callback)));
    let plain = measure(&sample(100), Cache::Cold, Some(1)).unwrap();
    let mut profile = Profile {
        cache_policy: String::new(),
        baseline: Series {
            runs: vec![plain.clone(), run, plain],
            ..Default::default()
        },
        candidate: None,
        ranking: None,
        saved_ms: None,
        hint: None,
    };
    summarize(&mut profile.baseline);
    let limits =
        serde_json::from_str(r#"{"cache":"cold","maxScans":5,"maxCallbackScans":0}"#).unwrap();
    let (verdict, message) = assess(&profile, &limits).unwrap();
    assert_eq!(verdict, TestVerdict::Failed);
    assert!(message.contains("at most 5, measured up to 6"));
    assert!(message.contains("callback scans: expected at most 0, measured up to 1"));
    let exact =
        serde_json::from_str(r#"{"cache":"cold","maxScans":6,"maxCallbackScans":1}"#).unwrap();
    assert_eq!(assess(&profile, &exact).unwrap().0, TestVerdict::Passed);
    profile.baseline.runs.pop();
    assert!(assess(&profile, &exact).is_err());
}

#[test]
fn performance_compares_both_directions_above_noise_and_requires_every_pair() {
    use crate::performance::assess;
    use dax_contract::{TestVerdict::*, profile::Profile};
    let series = |times: [i64; 3]| {
        let mut series = Series {
            runs: times
                .iter()
                .map(|&ms| measure(&sample(ms), Cache::Warm, Some(1)).unwrap())
                .collect(),
            ..Default::default()
        };
        summarize(&mut series);
        series
    };
    let limit = serde_json::from_str(r#"{"cache":"warm","noSlowerThan":"deployed"}"#).unwrap();
    let mut profile = Profile {
        cache_policy: String::new(),
        baseline: series([95, 100, 105]),
        candidate: None,
        ranking: None,
        saved_ms: None,
        hint: None,
    };
    for (times, expected, label) in [
        ([70, 71, 72], Passed, "faster"),
        ([119, 121, 123], Failed, "slower"),
        ([117; 3], NotRun, "inconclusive"),
        ([115, 120, 125], NotRun, "inconclusive"),
    ] {
        profile.candidate = Some(series(times));
        let (verdict, message) = assess(&profile, &limit).unwrap();
        assert_eq!(verdict, expected);
        assert!(message.contains("baseline 100 ms") && message.ends_with(label));
    }
    profile.baseline.runs[1] = Run::Failed {
        cache: Cache::Warm,
        reason: MISSING.into(),
    };
    assert_eq!(assess(&profile, &limit).unwrap_err(), MISSING);
    profile.baseline = series([100; 3]);
    profile.candidate.as_mut().unwrap().runs.pop();
    assert!(assess(&profile, &limit).is_err());
}

#[test]
fn query_timeout_keeps_earlier_measurements() {
    use crate::series::{self, Pending};
    let runs = series::run(
        2,
        2,
        Cache::Warm,
        &dax_live::Cancellation::default(),
        |index| {
            if index == 1 {
                return Err("Timeout".into());
            }
            Ok(Pending {
                id: xmla_rs::trace::ActivityId::new_v4(),
                rows: Some(1),
            })
        },
        |job| measure(&sample(100), Cache::Warm, job.rows).map_err(String::from),
    );
    assert!(
        matches!(runs.as_slice(), [(0, Run::Measured { .. }), (1, Run::Failed { reason, .. })] if reason == "Timeout")
    );
}

#[test]
fn ranking_orders_only_complete_savings_above_noise() {
    use dax_contract::profile::ColumnCost;
    let column = |name: &str, times: &[i64]| ColumnCost {
        column: name.into(),
        runs: times
            .iter()
            .map(|&ms| measure(&sample(ms), Cache::Warm, Some(1)).unwrap())
            .collect(),
        ..Default::default()
    };
    let mut baseline = Series {
        runs: column("", &[120, 119, 121]).runs,
        ..Default::default()
    };
    summarize(&mut baseline);
    let ranking = crate::summary::rank(
        &baseline,
        vec![
            column("flat", &[120, 120, 120]),
            column("shared", &[115, 115, 115]),
            column("partial", &[60]),
            column("variable", &[60, 89, 110]),
            column("slow", &[89, 90, 91]),
            column("missing", &[]),
        ],
        3,
    );
    assert!(!ranking.complete);
    let columns = ranking.columns;
    assert_eq!(columns[0].column, "slow");
    assert_eq!(columns[0].saved_ms, Some(30.0));
    assert_eq!(columns[0].saving_above_noise, Some(true));
    assert!(
        columns[1..5]
            .iter()
            .all(|c| c.saving_above_noise == Some(false))
    );
    assert_eq!(columns[1].column, "flat");
    assert!(columns[3].reason.is_some());
    assert!(columns[5].reason.is_some() && columns[5].saved_ms.is_none());
}

#[test]
fn failed_runs_never_enter_medians_or_qualify_for_hints() {
    let series = |times: &[i64]| {
        let mut s = Series::default();
        for &ms in times {
            s.runs
                .push(measure(&sample(ms), Cache::Warm, Some(1)).unwrap());
        }
        summarize(&mut s);
        s
    };
    let a = series(&[120, 119, 121]);
    let mut b = series(&[90, 89, 88, 91]);
    assert_eq!(b.median.unwrap().total_ms, 89.5);
    assert!(!above_noise(&a, &b, 30.5));
    b.runs.pop();
    summarize(&mut b);
    assert!(above_noise(&a, &b, 31.0));
    assert!(!above_noise(&a, &b, 16.0));
    assert!(!above_noise(&a, &series(&[60, 89, 110]), 31.0));
    b.runs[1] = Run::Failed {
        cache: Cache::Warm,
        reason: MISSING.into(),
    };
    summarize(&mut b);
    assert_eq!(b.median.unwrap().total_ms, 89.0);
    assert!(!above_noise(&a, &b, 31.0));
}
