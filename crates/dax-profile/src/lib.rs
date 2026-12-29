//! Timings come only from the engine. Only explicit details may include
//! storage queries; never return replay DAX, cells or raw trace events.
mod measure;
mod ownership;
mod query;
mod series;
mod summary;

use dax_contract::{
    Budget, CommandResult, Outcome, Verdict,
    profile::{Cache, Profile, Run, Series},
};
use dax_live::{Cancellation, Execution, Runner, ServiceCache, Target};
use dax_model::Load;
use std::time::{Duration, Instant};
use xmla_rs::{Connection, Rowset, trace::ActivityId};

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 32,
    rows: 100_000,
    time_ms: 120_000,
};

#[derive(Clone, Copy)]
pub enum Comparison<'a> {
    Single,
    Rank,
    Query(&'a str),
    Without(&'a str),
    Equiv {
        left: &'a str,
        right: Option<&'a str>,
    },
}

impl Comparison<'_> {
    pub fn default_runs(self) -> u32 {
        if matches!(self, Self::Rank) { 3 } else { 5 }
    }
}

pub struct Request<'a> {
    pub query: &'a str,
    pub parameters: &'a dax_live::Parameters,
    pub edits: Option<&'a Load>,
    pub comparison: Comparison<'a>,
    pub runs: u32,
    pub cache: Cache,
    pub details: bool,
}

fn clear_cache(connection: &mut Connection) -> Result<(), String> {
    connection.clear_cache().map_err(|_| "Could not clear this model's cache. Clearing it may require more permissions than querying. No cold measurement taken.".into())
}

const REJECTED_OUTPUT: &str =
    "Engine rejected the query without this output. Check dependent expressions and ordering.";

fn time_queries(
    runner: &mut Runner,
    connection: &mut Connection,
    plan: query::Prepared<'_>,
    request: &Request<'_>,
) -> Result<(Profile, bool), String> {
    let query::Prepared {
        versions,
        mut columns,
    } = plan;
    let rank = matches!(request.comparison, Comparison::Rank);
    let mut profile = Profile {
        cache_policy: match request.cache {
            Cache::Warm => "Warm: one discarded warm-up per version, then no cache clears. Cache hits are not guaranteed.",
            Cache::Cold => "Cold: cleared cached results for all users before each run, not columns already in memory.",
        }.into(),
        baseline: Series::default(),
        candidate: (!rank && versions.len() == 2).then(Series::default),
        ranking: None,
        saved_ms: None, hint: None,
    };
    let mut queries = Vec::new();
    for (index, q) in versions {
        if request.cache == Cache::Warm {
            if rank && index != 0 {
                if runner
                    .try_trace_query(connection, &q, ActivityId::new_v4())?
                    .is_none()
                {
                    columns[index - 1].reason = Some(REJECTED_OUTPUT.into());
                    continue;
                }
            } else {
                runner.trace_query(connection, &q, ActivityId::new_v4())?;
            }
        }
        queries.push((index, q));
    }
    let mut comparable = matches!(request.comparison, Comparison::Equiv { .. });
    let mut first: Option<Vec<Rowset>> = None;
    runner.remaining()?;
    ownership::traced(connection, |connection, trace| {
        let cache = request.cache;
        let details = request.details;
        let runs = series::run(
            request.runs,
            queries.len(),
            cache,
            |index| {
                if cache == Cache::Cold {
                    runner.check_query_budget()?;
                    clear_cache(connection)?;
                }
                let id = ActivityId::new_v4();
                let result = if rank && index != 0 {
                    runner
                        .try_trace_query(connection, &queries[index].1, id)?
                        .ok_or(REJECTED_OUTPUT)?
                } else {
                    runner.trace_query(connection, &queries[index].1, id)?
                };
                // ExecutionMetrics does not sum rows across EVALUATE statements.
                let rows = (result.len() == 1).then(|| result[0].rows.len());
                if comparable {
                    if let Some(original) = &first {
                        comparable = *original == result;
                    } else {
                        first = Some(result);
                    }
                }
                let deadline = Instant::now() + runner.remaining()?.min(Duration::from_secs(30));
                Ok(series::Pending { id, rows, deadline })
            },
            |pending| {
                let series::Pending { id, rows, deadline } = pending;
                let timeout = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("Trace deadline elapsed.")?;
                let events = trace.query_events(id, timeout).map_err(|_| {
                    if Instant::now() >= deadline {
                        "Trace deadline elapsed."
                    } else {
                        "Trace lost or incomplete. Check trace permissions and the timeout."
                    }
                })?;
                let projected = events.iter().map(measure::Event::from).collect::<Vec<_>>();
                Ok(
                    measure::measure(&projected, cache, rows, details).unwrap_or_else(|reason| {
                        Run::Failed {
                            cache,
                            reason: reason.into(),
                        }
                    }),
                )
            },
        );
        for (index, run) in runs {
            let version = queries[index].0;
            let runs = if version == 0 {
                &mut profile.baseline.runs
            } else if rank {
                &mut columns[version - 1].runs
            } else {
                &mut profile.candidate.as_mut().unwrap().runs
            };
            runs.push(run);
        }
        Ok(())
    })?;
    summary::summarize(&mut profile.baseline);
    if rank {
        profile.ranking = Some(summary::rank(
            &profile.baseline,
            columns,
            request.runs as usize,
        ));
    }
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
    if !request.parameters.is_empty() {
        // The separate scalar equivalence check cannot replay these bindings.
        return None;
    }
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
    profile_with_cache(target, request, budget, cancellation, None)
}

fn runs(profile: &Profile) -> impl Iterator<Item = &Run> {
    std::iter::once(&profile.baseline)
        .chain(&profile.candidate)
        .flat_map(|s| &s.runs)
        .chain(
            profile
                .ranking
                .iter()
                .flat_map(|r| &r.columns)
                .flat_map(|c| &c.runs),
        )
}

pub fn profile_with_cache(
    target: Target<'_>,
    request: Request<'_>,
    budget: Budget,
    cancellation: Cancellation,
    cache: Option<&ServiceCache>,
) -> CommandResult {
    let mut runner = Runner::new(budget).cancellable(cancellation.clone());
    let expanded = match query::expand_equiv(&request) {
        Ok(pair) => pair,
        Err(reason) => return runner.finish(Err(reason)),
    };
    // Validate and time the same statements. Keep the template for the scalar check.
    let inputs = match &expanded {
        Some([left, right]) => &Request {
            query: left,
            comparison: Comparison::Query(right),
            ..request
        },
        None => &request,
    };
    if let Err(reason) =
        runner.validate_parameters(dax_live::Dax::Query(inputs.query), inputs.parameters)
    {
        return runner.finish(Err(reason));
    }
    if let Comparison::Query(other) = inputs.comparison
        && let Err(reason) =
            runner.validate_parameters(dax_live::Dax::Query(other), request.parameters)
    {
        return runner.finish(Err(format!("Comparison query: {reason}")));
    }
    runner.set_parameters(request.parameters);
    runner.record_inputs(
        dax_live::Dax::Query(request.query),
        match request.comparison {
            Comparison::Query(other) => Some(other),
            _ => None,
        },
    );
    if !(1..=100).contains(&request.runs) {
        return runner.finish(Err("Expected 1 to 100 runs per version.".into()));
    }
    let warm = u32::from(request.cache == Cache::Warm);
    let required = match request.comparison {
        Comparison::Rank => 1 + warm,
        Comparison::Single => request.runs + warm,
        _ => 2 * (request.runs + warm),
    };
    if required > budget.queries {
        return runner.finish(Err(
            "Query budget too small for all versions, runs and warm-ups.".into(),
        ));
    }
    let _slot = match cache.map(|c| c.profile_slot(target, &runner)).transpose() {
        Ok(slot) => slot,
        Err(reason) => return runner.finish(Err(reason)),
    };
    let hint = |runner: &mut Runner, profile: &mut Profile, comparable: bool| {
        if comparable && saving_above_noise(profile) == Some(true) {
            let mut execution = Execution::from(target).cancellable(cancellation.clone());
            if let Some(cache) = cache {
                execution = execution.reuse_service(cache);
            }
            profile.hint = check_rewrite(runner, execution, &request);
        }
    };
    let result = runner.with_profile_connection(
        target,
        cache,
        request.edits.is_some(),
        |runner, connection, model| {
            // Reserve a measured pass before spending the budget on warm-ups.
            let plan = query::prepare(
                inputs,
                model.as_ref(),
                (budget.queries / (1 + warm)) as usize,
            )?;
            let (mut profile, comparable) = time_queries(runner, connection, plan, &request)?;
            // An edited hint must refer to the same model as the measurements.
            if model.is_some() {
                hint(runner, &mut profile, comparable);
            }
            let clean = runs(&profile).all(|r| matches!(r, Run::Measured { .. }))
                && profile.ranking.as_ref().is_none_or(|r| r.complete);
            Ok(((profile, comparable), clean))
        },
    );
    let (mut profile, comparable) = match result {
        Ok(result) => result,
        Err(reason) => return runner.finish(Err(reason)),
    };
    if request.edits.is_none() {
        hint(&mut runner, &mut profile, comparable);
    }
    let incomplete = profile.ranking.as_ref().is_some_and(|r| !r.complete);
    let failed = if incomplete && let Err(reason) = runner.remaining() {
        Some(reason)
    } else {
        runs(&profile).find_map(summary::failure).or_else(|| {
            incomplete.then(|| "Partial ranking. Check column reasons and the query budget.".into())
        })
    };
    let truncated = incomplete || profile.baseline.runs.len() < request.runs as usize
        || profile.candidate.as_ref().is_some_and(|c| c.runs.len() < request.runs as usize)
        || runs(&profile).any(|run| {
        matches!(run, Run::Measured { top_scans, timings, plan, .. } if timings.scans > top_scans.len() as u64 || plan.more_operators || top_scans.iter().any(|s| s.more_columns || s.query_truncated))
    });
    if let Some(reason) = &failed
        && runs(&profile).all(|r| matches!(r, Run::Failed { .. }))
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
    }
    | Outcome::Degraded {
        engine: Some(report),
        ..
    } = &mut result.outcome
    {
        report.profile = Some(Box::new(profile));
    }
    if let Some(reason) = failed {
        match &mut result.outcome {
            Outcome::Ok { engine } => {
                result.outcome = Outcome::Degraded {
                    reason,
                    engine: engine.take(),
                }
            }
            Outcome::Degraded {
                reason: warning, ..
            } => *warning = format!("{warning} {reason}"),
            Outcome::Refused { .. } => unreachable!("successful series"),
        }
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
