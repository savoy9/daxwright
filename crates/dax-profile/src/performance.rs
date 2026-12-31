use crate::{Timing, query::Prepared, summary, time_queries};
use dax_contract::{
    TestVerdict,
    profile::{Cache, Profile, Run},
};
use dax_live::{Query, Runner, Sessions};
use dax_test::suite::{Performance, ProfileError};

const RUNS: u32 = 3;
const INCOMPLETE: &str = "Incomplete performance measurement.";

/// Use the case's parameter bindings, isolated connection and remaining budget.
pub fn test_case<'a>(
    runner: &mut Runner,
    sessions: &mut Sessions,
    candidate: Query<'a>,
    baseline: Option<Query<'a>>,
    expectation: &Performance,
) -> Result<(TestVerdict, String), ProfileError> {
    let cache = expectation.cache;
    let versions = baseline
        .into_iter()
        .chain([candidate])
        .enumerate()
        .collect::<Vec<_>>();
    let required = (RUNS + u32::from(cache == Cache::Warm)) * versions.len() as u32;
    if runner.report().budget.queries - runner.report().used.queries < required {
        return Err(ProfileError::Incomplete(
            "Query budget too small for the performance runs and warm-ups.".into(),
        ));
    }
    let plan = Prepared {
        versions,
        columns: vec![],
    };
    let timing = Timing {
        runs: RUNS,
        cache,
        details: false,
        rank: false,
        check_results: false,
    };
    let (profile, _) = runner.trace_session(sessions, |r, c, cancel| {
        time_queries(r, c, plan, timing, cancel)
    })?;
    assess(&profile, expectation).map_err(ProfileError::from)
}

pub(super) fn assess(
    profile: &Profile,
    expectation: &Performance,
) -> Result<(TestVerdict, String), String> {
    use TestVerdict::{Failed, NotRun, Passed};
    if profile.candidate.is_some() != expectation.no_slower_than.is_some() {
        return Err(INCOMPLETE.into());
    }
    // Detail limits trim top_scans, not the counters collected from all events.
    for series in std::iter::once(&profile.baseline).chain(&profile.candidate) {
        if let Some(reason) = series.runs.iter().find_map(summary::failure) {
            return Err(reason);
        }
        if series.runs.len() != RUNS as usize
            || !series
                .runs
                .iter()
                .all(|r| matches!(r, Run::Measured { cache, .. } if *cache == expectation.cache))
        {
            return Err(INCOMPLETE.into());
        }
    }
    let candidate = profile.candidate.as_ref().unwrap_or(&profile.baseline);
    let mut scans = 0;
    let mut callbacks = 0;
    for run in &candidate.runs {
        let Run::Measured { timings, .. } = run else {
            return Err(INCOMPLETE.into());
        };
        scans = scans.max(timings.scans);
        callbacks = callbacks.max(timings.callback_scans);
    }
    let mut messages = Vec::new();
    let mut verdict = Passed;
    for (name, limit, actual) in [
        ("scans", expectation.max_scans, scans),
        ("callback scans", expectation.max_callback_scans, callbacks),
    ] {
        if let Some(limit) = limit {
            messages.push(format!(
                "{name}: expected at most {limit}, measured up to {actual}"
            ));
            if actual > u64::from(limit) {
                verdict = Failed;
            }
        }
    }
    if let Some(candidate) = &profile.candidate {
        let baseline = &profile.baseline;
        let expected = baseline.median.ok_or(INCOMPLETE)?.total_ms;
        let actual = candidate.median.ok_or(INCOMPLETE)?.total_ms;
        let ranges = (
            baseline.range_ms.ok_or(INCOMPLETE)?,
            candidate.range_ms.ok_or(INCOMPLETE)?,
        );
        let comparison = if !summary::above_noise(baseline, candidate, (expected - actual).abs()) {
            if verdict == Passed {
                verdict = NotRun;
            }
            "inconclusive"
        } else if actual > expected {
            verdict = Failed;
            "slower"
        } else {
            "faster"
        };
        messages.push(format!(
            "median total: expected no slower than baseline {expected} ms (range {} ms), measured {actual} ms (range {} ms): {comparison}",
            ranges.0, ranges.1
        ));
    }
    Ok((verdict, messages.join("; ")))
}
