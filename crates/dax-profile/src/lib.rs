//! Timings come only from the engine. Keep DAX, cells and trace fields off the wire.
mod measure;
mod ownership;
mod query;
mod summary;

use dax_contract::{
    Budget, CommandResult, Outcome, Verdict,
    profile::{Cache, Profile, Run, Series},
};
use dax_live::{Cancellation, Execution, Query, Runner, Target};
use dax_model::Load;
use std::time::Duration;
use xmla_rs::{Connection, Rowset, trace::ActivityId};

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 32,
    rows: 100_000,
    time_ms: 120_000,
};

#[derive(Clone, Copy)]
pub enum Comparison<'a> {
    Single,
    Query(&'a str),
    Without(&'a str),
    Equiv {
        left: &'a str,
        right: Option<&'a str>,
    },
}

pub struct Request<'a> {
    pub query: &'a str,
    pub edits: Option<&'a Load>,
    pub comparison: Comparison<'a>,
    pub runs: u32,
    pub cache: Cache,
}

fn clear_cache(connection: &mut Connection) -> Result<(), String> {
    connection.clear_cache().map_err(|_| "Could not clear this model's cache. Clearing it may require more permissions than querying. No cold measurement taken.".into())
}

fn time_queries(
    runner: &mut Runner,
    connection: &mut Connection,
    queries: &[Query<'_>],
    request: &Request<'_>,
) -> Result<(Profile, bool), String> {
    let mut profile = Profile {
        cache_policy: match request.cache {
            Cache::Warm => "Warm: one discarded warm-up per version, then no cache clears. Cache hits are not guaranteed.",
            Cache::Cold => "Cold: cleared cached results for all users before each run, not columns already in memory.",
        }.into(),
        baseline: Series::default(),
        candidate: (queries.len() == 2).then(Series::default),
        saved_ms: None, hint: None,
    };
    if request.cache == Cache::Warm {
        for q in queries {
            runner.trace_query(connection, q, ActivityId::new_v4())?;
        }
    }
    let mut comparable = matches!(request.comparison, Comparison::Equiv { .. });
    let mut first: Option<Vec<Rowset>> = None;
    runner.remaining()?;
    ownership::traced(connection, |connection, trace| {
        // Alternate AB and BA so neither version always gets the first turn.
        for round in 0..request.runs {
            for side in 0..queries.len() {
                let index = (side + round as usize) % queries.len();
                let series = if index == 0 {
                    &mut profile.baseline
                } else {
                    profile.candidate.as_mut().unwrap()
                };
                let cache = request.cache;
                let mut attempt = || -> Result<Run, String> {
                    if cache == Cache::Cold {
                        runner.check_query_budget()?;
                        clear_cache(connection)?;
                    }
                    let id = ActivityId::new_v4();
                    let result = runner.trace_query(connection, &queries[index], id)?;
                    // ExecutionMetrics does not sum rows across EVALUATE statements.
                    let rows = (result.len() == 1).then(|| result[0].rows.len());
                    if comparable {
                        if let Some(original) = &first {
                            comparable = *original == result;
                        } else {
                            first = Some(result);
                        }
                    }
                    let timeout = runner.remaining()?.min(Duration::from_secs(30));
                    let events = trace.query_events(id, timeout).map_err(
                        |_| "Trace lost or incomplete. Check trace permissions and the timeout.",
                    )?;
                    let projected = events.iter().map(measure::Event::from).collect::<Vec<_>>();
                    Ok(
                        measure::measure(&projected, cache, rows).unwrap_or_else(|reason| {
                            Run::Failed {
                                cache,
                                reason: reason.into(),
                            }
                        }),
                    )
                };
                match attempt() {
                    Ok(run) => series.runs.push(run),
                    Err(reason) => {
                        // A broken subscription cannot safely delimit another request.
                        series.runs.push(Run::Failed { cache, reason });
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    })?;
    summary::summarize(&mut profile.baseline);
    if let Some(candidate) = &mut profile.candidate {
        summary::summarize(candidate);
        if let (Some(a), Some(b)) = (profile.baseline.median, candidate.median) {
            profile.saved_ms = Some(a.total_ms - b.total_ms);
        }
    }
    Ok((profile, comparable))
}

fn check_rewrite(
    runner: &mut Runner,
    target: Execution<'_>,
    request: &Request<'_>,
) -> Option<String> {
    let Comparison::Equiv { left, right } = request.comparison else {
        return None;
    };
    let candidate = match (right, request.edits) {
        (Some(right), None) => dax_test::Candidate::Expression(right),
        (None, Some(folder)) => dax_test::Candidate::Edits(folder),
        _ => return None,
    };
    let report = runner.report();
    let budget = Budget {
        queries: report.budget.queries - report.used.queries,
        rows: report.budget.rows - report.used.rows,
        time_ms: runner.remaining().ok()?.as_millis().try_into().ok()?,
    };
    if budget.queries < 4 || budget.rows == 0 || budget.time_ms == 0 {
        return None;
    }
    let result = dax_test::equiv(
        target,
        &dax_test::Request {
            left,
            candidate,
            query: Some(request.query),
            columns: vec![],
            filters: vec![],
            tolerance: 0.0,
        },
        budget,
    );
    let used = match &result.outcome {
        Outcome::Refused { engine, .. } => engine.as_ref()?.used,
        Outcome::Ok { engine } | Outcome::Degraded { engine, .. } => engine.as_ref()?.used,
    };
    runner.charge_usage(used).ok()?;
    let Outcome::Ok {
        engine: Some(engine),
    } = result.outcome
    else {
        return None;
    };
    let comparison = engine.comparison?;
    if result.truncated
        || !result.diagnostics.is_empty()
        || comparison.verdict != Verdict::NoDifferenceFound
    {
        return None;
    }
    let n: usize = comparison
        .pairs
        .iter()
        .flat_map(|p| &p.coverage)
        .map(|c| c.matched)
        .sum();
    Some(format!(
        "Prefer the candidate for this query. Its median improvement exceeded both runs' combined ranges and timer resolution. No difference found in {n} contexts; evidence, not proof."
    ))
}

pub fn profile(target: Target<'_>, request: Request<'_>, budget: Budget) -> CommandResult {
    profile_cancellable(target, request, budget, Cancellation::default())
}

/// This is only the timing gate for a hint, not evidence of equivalence.
pub fn saving_above_noise(profile: &Profile) -> Option<bool> {
    Some(summary::above_noise(
        &profile.baseline,
        profile.candidate.as_ref()?,
        profile.saved_ms?,
    ))
}

pub fn profile_cancellable(
    target: Target<'_>,
    request: Request<'_>,
    budget: Budget,
    cancellation: Cancellation,
) -> CommandResult {
    let mut runner = Runner::new(budget).cancellable(cancellation.clone());
    if !(1..=100).contains(&request.runs) {
        return runner.finish(Err("Expected 1 to 100 runs per version.".into()));
    }
    let count = if matches!(request.comparison, Comparison::Single) {
        1
    } else {
        2
    };
    if count * (request.runs + u32::from(request.cache == Cache::Warm)) > budget.queries {
        return runner.finish(Err(
            "Query budget too small for all versions, runs and warm-ups.".into(),
        ));
    }
    let result = runner.with_trace_connection(target, |runner, connection| {
        let model = request
            .edits
            .map(|_| runner.trace_model(connection, target))
            .transpose()?;
        let queries = query::prepare(&request, model.as_ref())?;
        time_queries(runner, connection, &queries, &request)
    });
    let (mut profile, comparable) = match result {
        Ok(result) => result,
        Err(reason) => return runner.finish(Err(reason)),
    };
    if comparable && saving_above_noise(&profile) == Some(true) {
        profile.hint = check_rewrite(
            &mut runner,
            Execution::from(target).cancellable(cancellation),
            &request,
        );
    }
    let all = std::iter::once(&profile.baseline)
        .chain(&profile.candidate)
        .flat_map(|s| &s.runs);
    let failed = all.clone().find_map(|run| match run {
        Run::Failed { reason, .. } => Some(reason.clone()),
        _ => None,
    });
    let truncated = all.clone().count() < (count * request.runs) as usize || all.clone().any(|run| {
        matches!(run, Run::Measured { top_scans, timings, .. } if timings.scans > top_scans.len() as u64 || top_scans.iter().any(|s| s.more_columns))
    });
    if let Some(reason) = &failed
        && all.clone().all(|r| matches!(r, Run::Failed { .. }))
    {
        let mut result = runner.finish(Err(format!("No valid runs. {reason}")));
        result.truncated = truncated;
        if let Outcome::Refused {
            engine: Some(usage),
            ..
        } = &mut result.outcome
        {
            usage.profile = Some(Box::new(profile));
        }
        return result;
    }
    let mut result = runner.finish(Ok(()));
    result.truncated = truncated;
    if let Outcome::Ok {
        engine: Some(report),
    } = &mut result.outcome
    {
        report.profile = Some(Box::new(profile));
    }
    if let Some(reason) = failed
        && let Outcome::Ok { engine } = result.outcome
    {
        result.outcome = Outcome::Degraded { reason, engine };
    }
    result
}

pub fn cleanup(target: Target<'_>, id: Option<&str>, timeout_ms: u32) -> CommandResult {
    let mut runner = Runner::new(Budget {
        queries: 0,
        rows: 0,
        time_ms: timeout_ms,
    });
    match runner.with_trace_connection(target, |_, c| ownership::cleanup(c, id)) {
        Err(reason) => runner.finish(Err(reason)),
        Ok(cleanup) => {
            let mut result = runner.finish(Ok(()));
            if let Outcome::Ok {
                engine: Some(report),
            } = &mut result.outcome
            {
                report.cleanup = Some(Box::new(cleanup));
            }
            result
        }
    }
}
