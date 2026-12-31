//! Timings come only from the engine. Only explicit details may include
//! storage queries; never return replay DAX, cells or raw trace events.
mod measure;
mod ownership;
mod performance;
pub use performance::test_case;
mod query;
mod series;
mod summary;

use dax_contract::{
    Budget, CommandResult, Outcome,
    profile::{Cache, Cleanup, Profile, Run, Series},
};
use dax_live::{Cancellation, Execution, Runner, ServiceCache, Target};
use dax_model::Load;
use std::time::{Duration, Instant};
use xmla_rs::{Connection, Rowset, trace::ActivityId};

/// Safe to report even when MCP suppresses a cancelled tool's reply.
pub const TRACE_DELETE_FAILED: &str = "Trace cleanup unconfirmed. Check trace permissions and run daxwright cleanup on this model after in-flight work settles.";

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

const REJECTED_OUTPUT: &str =
    "Engine rejected the query without this output. Check dependent expressions and ordering.";

struct Timing {
    runs: u32,
    cache: Cache,
    details: bool,
    rank: bool,
    check_results: bool,
}

fn time_queries(
    runner: &mut Runner,
    connection: &mut Connection,
    plan: query::Prepared<'_>,
    request: Timing,
    cancellation: &Cancellation,
) -> Result<(Profile, bool), dax_test::suite::ProfileError> {
    let query::Prepared {
        versions,
        mut columns,
    } = plan;
    let rank = request.rank;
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
    let mut comparable = request.check_results;
    let mut first: Option<Vec<Rowset>> = None;
    ownership::traced(
        runner,
        connection,
        cancellation,
        |runner, connection, trace| {
            let cache = request.cache;
            let details = request.details;
            let deadline = runner.deadline();
            let cutoff = runner.profile_cutoff();
            let runs = series::run(
                request.runs,
                queries.len(),
                cache,
                cancellation,
                |index| {
                    if cache == Cache::Cold {
                        runner.clear_profile_cache(connection)?;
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
                    Ok(series::Pending { id, rows })
                },
                |pending| {
                    let series::Pending { id, rows } = pending;
                    let events = trace
                    .query_events_until(id, deadline, || {
                        cancellation.is_cancelled() || Instant::now() >= cutoff
                    })
                    .map_err(
                        |_| "Trace lost or incomplete. Check trace permissions and the timeout.",
                    )?
                    .ok_or_else(|| {
                        if cancellation.is_cancelled() {
                            "Request cancelled."
                        } else {
                            "Trace wait interrupted by the profile time budget."
                        }
                    })?;
                    let projected = events.iter().map(measure::Event::from).collect::<Vec<_>>();
                    Ok(
                        measure::measure(&projected, cache, rows, details).unwrap_or_else(
                            |reason| Run::Failed {
                                cache,
                                reason: reason.into(),
                            },
                        ),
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
        },
    )?;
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
    opening: Duration,
) -> Option<usize> {
    let Comparison::Equiv { left, right } = request.comparison else {
        return None;
    };
    let candidate = match (right, request.edits) {
        (Some(right), None) => dax_test::Candidate::Expression(right),
        (None, Some(folder)) => dax_test::Candidate::Edits(folder),
        _ => return None,
    };
    let mut check = runner.profile_check(opening.max(Duration::from_secs(2)))?;
    if check.report().budget.queries < 4 || check.report().budget.rows == 0 {
        return None;
    }
    let result = dax_test::compare(
        &mut check,
        target,
        &dax_test::Request {
            left,
            candidate,
            query: Some(request.query),
            columns: vec![],
            filters: vec![],
            tolerance: 0.0,
        },
    );
    runner.charge_profile_check(check).ok()?;
    result.ok()?.matched_contexts()
}

fn rewrite_hint(n: usize) -> String {
    format!(
        "Prefer the candidate for this query. Its median improvement exceeded both runs' combined ranges and timer resolution. No difference found in {n} contexts; evidence, not proof."
    )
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

fn rank_versions(queries: u32, warm: u32, runs: u32) -> usize {
    let complete = queries / (runs + warm);
    if complete >= 2 {
        complete as usize
    } else {
        // No complete comparison fits. Keep one measured pass for a partial report.
        (queries / (1 + warm)) as usize
    }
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
    // The scalar equivalence check cannot replay parameter bindings.
    let check_hint = matches!(request.comparison, Comparison::Equiv { .. })
        && request.parameters.is_empty()
        && request.runs >= 3
        && budget.queries - required >= 4;
    let start = Instant::now();
    let result = runner.with_profile_connection(
        target,
        cache,
        request.edits.is_some(),
        check_hint,
        |runner, connection, model| {
            let opening = start.elapsed();
            let plan = query::prepare(
                inputs,
                model.as_ref(),
                rank_versions(budget.queries, warm, request.runs),
            )?;
            let timing = Timing {
                runs: request.runs,
                cache: request.cache,
                details: request.details,
                rank: matches!(request.comparison, Comparison::Rank),
                check_results: matches!(request.comparison, Comparison::Equiv { .. }),
            };
            let (profile, comparable) =
                time_queries(runner, connection, plan, timing, &cancellation)
                    .map_err(dax_test::suite::ProfileError::reason)?;
            let comparison =
                if check_hint && comparable && saving_above_noise(&profile) == Some(true) {
                    let mut execution = Execution::from(target).cancellable(cancellation.clone());
                    if let Some(cache) = cache {
                        execution = execution.reuse_service(cache);
                    }
                    check_rewrite(runner, execution, &request, opening)
                } else {
                    None
                };
            let clean = runs(&profile).all(|r| matches!(r, Run::Measured { .. }))
                && profile.ranking.as_ref().is_none_or(|r| r.complete);
            Ok(((profile, comparison), clean))
        },
    );
    let ((mut profile, comparison), verified) = match result {
        Ok(result) => result,
        Err(reason) => return runner.finish(Err(reason)),
    };
    profile.hint = comparison
        .filter(|_| verified && runner.is_clean())
        .map(rewrite_hint);
    let incomplete = profile.ranking.as_ref().is_some_and(|r| !r.complete);
    let failed = if incomplete && let Err(reason) = runner.remaining() {
        Some(reason)
    } else {
        runs(&profile).find_map(summary::failure).or_else(|| {
            incomplete.then(|| "Partial ranking. Check column reasons and the query budget.".into())
        })
    };
    let truncated = runner.truncated() || incomplete || profile.baseline.runs.len() < request.runs as usize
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
    let mut result = completed(runner, failed, |report| {
        report.profile = Some(Box::new(profile))
    });
    result.truncated = truncated;
    result
}

fn completed(
    runner: Runner,
    failed: Option<String>,
    attach: impl FnOnce(&mut dax_contract::EngineReport),
) -> CommandResult {
    let mut result = runner.finish(Ok(()));
    if let Outcome::Ok {
        engine: Some(report),
    }
    | Outcome::Degraded {
        engine: Some(report),
        ..
    } = &mut result.outcome
    {
        attach(report);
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
            } => {
                if !warning.ends_with(&reason) {
                    *warning = format!("{warning} {reason}");
                }
            }
            Outcome::Refused { .. } => unreachable!("completed operation"),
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
    let mut cleanup = Cleanup {
        traces: Default::default(),
        models: None,
    };
    let result = runner.with_trace_connection(target, |r, c| {
        ownership::cleanup(r, c, id, &mut cleanup.traces)
    });
    cleanup_result(runner, cleanup, result)
}

fn cleanup_result(runner: Runner, cleanup: Cleanup, result: Result<(), String>) -> CommandResult {
    let partial = result.is_err();
    if partial && cleanup.traces.removed.is_empty() {
        return runner.finish(result);
    }
    let mut report = completed(runner, result.err(), |r| {
        r.cleanup = Some(Box::new(cleanup))
    });
    report.truncated = partial;
    report
}

#[test]
fn degraded_cleanup_keeps_removed_ids() {
    let mut runner = Runner::new(DEFAULT_BUDGET);
    runner.note_metadata(&dax_live::LiveModel {
        model: Default::default(),
        unavailable: vec!["synthetic"],
    });
    let cleanup = Cleanup {
        traces: dax_contract::profile::TraceCleanup {
            removed: vec!["removed".into()],
            active: vec![],
        },
        models: None,
    };
    let result = cleanup_result(runner, cleanup.clone(), Ok(()));
    assert!(
        matches!(result.outcome, Outcome::Degraded {engine: Some(report), ..}
        if report.cleanup.as_deref() == Some(&cleanup))
    );
    let result = cleanup_result(
        Runner::new(DEFAULT_BUDGET),
        cleanup.clone(),
        Err("timeout".into()),
    );
    assert!(result.truncated);
    assert!(
        matches!(result.outcome, Outcome::Degraded {engine: Some(report), reason}
        if report.cleanup.as_deref() == Some(&cleanup) && reason == "timeout")
    );
}

#[test]
fn optional_hint_cannot_use_the_whole_closing_deadline() {
    let runner = Runner::new(DEFAULT_BUDGET);
    let reserve = Duration::from_secs(4);
    let check = runner.profile_check(reserve).unwrap();
    assert_eq!(check.deadline() + reserve, runner.deadline());
    assert!(runner.profile_check(Duration::from_secs(120)).is_none());
}

#[test]
fn ranking_reserves_complete_series_before_adding_versions() {
    assert_eq!(rank_versions(DEFAULT_BUDGET.queries, 1, 3), 8);
    assert_eq!(rank_versions(6, 0, 3), 2);
    assert_eq!(rank_versions(4, 1, 3), 2);
}
