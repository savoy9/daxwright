//! Independent engine replays of the same bounded filter contexts.
use dax_contract::{
    Budget, CommandResult, Comparison, Diagnostic, Outcome, Severity, Source, SourceSpan, Verdict,
};
use dax_live::{Dax, Edits, Execution, Runner};
use dax_model::Load;
use plan::{generate, plan};

mod compare;
mod plan;
pub mod queries;
pub mod suite;
pub use compare::first_cell;
pub use plan::{debug_pair, substitute};
#[cfg(test)]
mod tests;

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 16,
    rows: 1000,
    time_ms: 30_000,
};
pub const DEFAULT_TOLERANCE: f64 = 1e-9;

pub enum Candidate<'a> {
    Expression(&'a str),
    Edits(&'a Load),
}

pub struct Request<'a> {
    pub left: &'a str,
    pub candidate: Candidate<'a>,
    pub columns: Vec<&'a str>,
    pub filters: Vec<&'a str>,
    pub query: Option<&'a str>,
    pub tolerance: f64,
}

fn prepare(runner: &mut Runner, request: &Request<'_>) -> Result<(), String> {
    if !request.tolerance.is_finite() || request.tolerance < 0.0 {
        return Err("Expected a finite nonnegative absolute tolerance.".into());
    }
    if request.columns.len() > 4 {
        return Err("Supply at most four columns per comparison.".into());
    }
    let plain = Edits::default();
    runner.prepare(Dax::Expression(request.left), &plain)?;
    match request.candidate {
        Candidate::Expression(text) => {
            runner.prepare(Dax::Expression(text), &plain)?;
        }
        Candidate::Edits(folder) if folder.has_errors() => {
            return Err("Cannot compare an incomplete TMDL model. Check the folder first.".into());
        }
        Candidate::Edits(_) => {}
    }
    for filter in &request.filters {
        runner.prepare(Dax::Expression(filter), &plain)?;
    }
    if let Some(query) = request.query {
        substitute(query, request.left)?;
    }
    Ok(())
}

pub struct ComparisonResult {
    comparison: Comparison,
    cut: bool,
    clean: bool,
}

impl ComparisonResult {
    /// A partial comparison is useful in a report, never as rewrite evidence.
    pub fn matched_contexts(&self) -> Option<usize> {
        if self.cut || !self.clean || self.comparison.verdict != Verdict::NoDifferenceFound {
            return None;
        }
        let mut count = 0;
        for pair in &self.comparison.pairs {
            if pair.coverage.is_empty() || pair.differences != 0 {
                return None;
            }
            for context in &pair.coverage {
                if context.matched == 0 {
                    return None;
                }
                count += context.matched;
            }
        }
        (count > 0).then_some(count)
    }
}

pub fn compare(
    runner: &mut Runner,
    target: Execution<'_>,
    request: &Request<'_>,
) -> Result<ComparisonResult, String> {
    let (comparison, cut) = run(runner, target, request)?;
    Ok(ComparisonResult {
        comparison,
        cut,
        clean: runner.is_clean(),
    })
}

fn run(
    runner: &mut Runner,
    target: Execution<'_>,
    request: &Request<'_>,
) -> Result<(Comparison, bool), String> {
    prepare(runner, request)?;
    let edits = matches!(request.candidate, Candidate::Edits(_));
    let changed = "The model changed during the comparison. Run the comparison again.";
    runner.with_model(target, edits, changed, |runner, connection, live, _| {
        let plan = plan(&live, request)?;
        let mut cautions = plan.cautions;
        let mut report = Comparison {
            verdict: Verdict::Inconclusive,
            summary: String::new(),
            columns: plan.columns,
            skipped: plan.skipped,
            pairs: Vec::new(),
            tolerance: request.tolerance,
        };
        let mut cut = false;
        let plain = Edits::default();
        for (a, b) in &plan.subjects {
            let subject = match request.candidate {
                Candidate::Expression(_) => "expressions",
                Candidate::Edits(_) => a,
            };
            for template in std::iter::once(None).chain(request.query.map(Some)) {
                let kind = if template.is_some() {
                    "custom"
                } else {
                    "generated"
                };
                let engine = runner.report();
                let left = engine.queries.len();
                if cut
                    || engine.budget.queries - engine.used.queries < 2
                    || engine.used.rows == engine.budget.rows
                {
                    cut = true;
                    report
                        .skipped
                        .push(format!("{subject} {kind}: query or row budget."));
                    continue;
                }
                let (x, y, contexts) = if let Some(query) = template {
                    (
                        substitute(query, a)?,
                        substitute(query, b)?,
                        vec!["custom".into()],
                    )
                } else {
                    let (x, contexts) = generate(&report.columns, &request.filters, a, left == 0);
                    (
                        x,
                        generate(&report.columns, &request.filters, b, left == 0).0,
                        contexts,
                    )
                };
                let x = runner.prepare_generated(&x, &plain)?;
                let y = runner.prepare_generated(&y, &plan.edits)?;
                runner.execute_side(connection, x)?;
                if !runner.truncated() && runner.report().used.rows < runner.report().budget.rows {
                    runner.execute_side(connection, y)?;
                }
                let queries = &runner.report().queries;
                if runner.truncated() || queries.len() != left + 2 {
                    report.skipped.push(format!(
                        "{subject} {kind}: incomplete pair discarded at row cap."
                    ));
                    cut = true;
                    continue;
                }
                let pair = compare::compare(subject, left, queries, &contexts, request.tolerance)?;
                if left == 0 {
                    report
                        .skipped
                        .extend(sample_limits(&report.columns, &pair, queries)?);
                }
                if pair.coverage.is_empty() {
                    let side = match (
                        queries[left].result_sets.is_empty(),
                        queries[left + 1].result_sets.is_empty(),
                    ) {
                        (true, true) => "both sides",
                        (true, false) => "left",
                        _ => "right",
                    };
                    report.skipped.push(format!(
                        "{subject} {kind}: DAX error on {side}; no paired rows."
                    ));
                    cautions.insert("Engine rejection. See diagnostics.".into());
                }
                for c in pair.coverage.iter().filter(|c| c.matched == 0) {
                    report
                        .skipped
                        .push(format!("{subject} {}: no matching keys.", c.context));
                }
                if template.is_none()
                    && !pair.coverage.is_empty()
                    && !report.columns.is_empty()
                    && pair
                        .coverage
                        .iter()
                        .skip(1 + report.columns.len())
                        .take(report.columns.len())
                        .all(|c| c.matched == 0)
                {
                    cautions.insert("No comparable nonblank single-value groups.".into());
                }
                report.pairs.push(pair);
            }
        }
        if cut {
            cautions.insert("Query or row budget cut coverage.".into());
        }
        if report.columns.is_empty() {
            report
                .skipped
                .push("Blank and single-value filters unavailable.".into());
        }
        summarize(&mut report, &cautions.into_iter().collect::<Vec<_>>());
        Ok((report, cut))
    })
}

fn sample_limits(
    columns: &[String],
    pair: &dax_contract::QueryPair,
    queries: &[dax_contract::QueryResult],
) -> Result<Option<String>, String> {
    if pair.coverage.is_empty() {
        return Ok((!columns.is_empty()).then(|| {
            "Nonblanks: only the first 3 values per column are sampled; counts unavailable.".into()
        }));
    }
    let mut limits = Vec::new();
    for (i, column) in columns.iter().enumerate() {
        let count = |side: usize| {
            let sets = &queries[side].result_sets;
            let sampled = sets[1 + columns.len() + i].rows.len();
            let total = match sets[0].rows.first().and_then(|row| row.get(i + 1)) {
                Some(dax_contract::Value::Integer(n)) => usize::try_from(*n).ok(),
                Some(dax_contract::Value::Blank) => Some(0),
                _ => None,
            }
            .ok_or("Missing grouping column count.")?;
            Ok::<_, String>((sampled, total))
        };
        let (a, b) = (count(pair.left)?, count(pair.right)?);
        for (side, (sampled, total)) in [(" left", a), (" right", b)] {
            if sampled < total {
                let label = if a == b { "" } else { side };
                limits.push(format!(
                    "{column}{label}: {sampled}/{total} sampled, {} skipped",
                    total - sampled
                ));
            }
            if a == b {
                break;
            }
        }
    }
    Ok((!limits.is_empty()).then(|| {
        format!(
            "Nonblanks (first 3): {}. Target other values with --filter (MCP: filters).",
            limits.join("; ")
        )
    }))
}

fn summarize(report: &mut Comparison, cautions: &[String]) {
    let contexts: usize = report
        .pairs
        .iter()
        .flat_map(|p| &p.coverage)
        .map(|c| c.matched)
        .sum();
    let differences: usize = report.pairs.iter().map(|p| p.differences).sum();
    let empty = report
        .pairs
        .iter()
        .any(|p| p.coverage.iter().all(|c| c.both_blank == c.matched));
    let mut message = if differences != 0 {
        report.verdict = Verdict::Different;
        let noun = if differences == 1 {
            "difference"
        } else {
            "differences"
        };
        format!("{differences} {noun} found. Compared {contexts} matched rows.")
    } else if contexts == 0 {
        "Inconclusive: no paired rows.".into()
    } else if empty {
        "Inconclusive: a query pair has no matching rows or only blank values.".into()
    } else if !cautions.is_empty() {
        format!("Inconclusive after {contexts} paired contexts.")
    } else {
        report.verdict = Verdict::NoDifferenceFound;
        format!("No difference found in {contexts} contexts. Evidence, not proof.")
    };
    for caution in cautions {
        message.push(' ');
        message.push_str(caution);
    }
    report.summary = message;
}

pub fn equiv<'a>(
    target: impl Into<Execution<'a>>,
    request: &Request<'_>,
    budget: Budget,
) -> CommandResult {
    let mut runner = Runner::new(budget);
    let result = match compare(&mut runner, target.into(), request) {
        Err(reason) => return runner.finish(Err(reason)),
        Ok(result) => result,
    };
    finish(runner, result.comparison, result.cut)
}

fn finish(runner: Runner, comparison: Comparison, cut: bool) -> CommandResult {
    let mut result = runner.finish(Ok(()));
    result.truncated |= cut;
    if comparison.verdict != Verdict::NoDifferenceFound {
        let difference = comparison.verdict == Verdict::Different;
        result.diagnostics.push(Diagnostic {
            code: if difference {
                "equiv-difference"
            } else {
                "equiv-inconclusive"
            }
            .into(),
            severity: if difference {
                Severity::Error
            } else {
                Severity::Warning
            },
            span: SourceSpan {
                source: Source::Dax,
                start: 0,
                end: 0,
            },
            message: comparison.summary.clone(),
            location: None,
            fix: None,
        });
        result.outcome = match result.outcome {
            Outcome::Ok { engine } => Outcome::Degraded {
                reason: comparison.summary.clone(),
                engine,
            },
            Outcome::Degraded { reason, engine } => Outcome::Degraded {
                reason: format!("{} {reason}", comparison.summary),
                engine,
            },
            refused => refused,
        };
    }
    if let Outcome::Ok {
        engine: Some(engine),
    }
    | Outcome::Degraded {
        engine: Some(engine),
        ..
    } = &mut result.outcome
    {
        engine.comparison = Some(comparison);
    }
    result
}
