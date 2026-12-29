use super::*;
use dax_contract::{Budget, CommandResult, Outcome, ReplayText};
use dax_live::{Dax, Edits, Execution, LiveModel, Runner};
use dax_model::Load;

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 4,
    rows: 2000,
    time_ms: 30_000,
};

pub(super) fn setup<'a>(
    live: &LiveModel,
    query: &str,
    cell: &Cell,
    folder: Option<&'a Load>,
) -> Result<(Analysis, Edits<'a>)> {
    let edits = preview(live, folder)?;
    let model = folder.map_or(&live.model, |f| &f.model);
    Ok((analyze_query(model, query, cell)?, edits))
}

pub(super) fn preview<'a>(live: &LiveModel, folder: Option<&'a Load>) -> Result<Edits<'a>> {
    check_model(&live.model)?;
    if !live.unavailable.is_empty() {
        return Err(error(
            "probe-metadata",
            "Required security or model metadata is unavailable.",
        ));
    }
    let edits = folder
        .map(|f| Edits::between(live, f))
        .transpose()
        .map_err(|reason| error("probe-edits", &reason))?
        .unwrap_or_default();
    Ok(edits)
}

/// `None` lists the occurrence paths without executing a DAX query.
pub fn probe<'a>(
    target: impl Into<Execution<'a>>,
    query: &str,
    cell: &Cell,
    path: Option<&[NodeId]>,
    folder: Option<&Load>,
    limits: impl Into<Limits>,
) -> CommandResult {
    let Limits { budget, row_limit } = limits.into();
    let mut runner = Runner::new(budget);
    let mut nodes = None;
    let mut answer = None;
    let mut unclassified = false;
    let mut refusal = None;
    let mut code = "probe-metadata";
    let result = runner.with_catalog(target, |r, c, catalog| {
        let (before, live) = r.snapshot_and_load(c, catalog, folder.is_some())?;
        let mut fail = |d: Box<Diagnostic>| {
            let reason = d.message.clone();
            refusal = Some(*d);
            reason
        };
        let (mut analysis, edits) = setup(&live, query, cell, folder).map_err(&mut fail)?;
        let model = folder.map_or(&live.model, |f| &f.model);
        let Some(path) = path else {
            analysis.list_items(model).map_err(&mut fail)?;
            nodes = Some(analysis.nodes);
            return Ok(());
        };
        let original = analysis.occurrence(path);
        if let Ok(at) = &original {
            if let Some(d) = &analysis.nodes[*at].refusal {
                return Err(fail(Box::new(d.clone())));
            }
        } else if analysis.guard.is_empty() {
            return Err(fail(original.unwrap_err()));
        }
        code = "probe-prepare";
        let baseline = r.prepare(Dax::Query(query), &edits)?;
        code = "probe-execution";
        r.execute(c, baseline)?;
        if r.truncated() || r.has_engine_warnings() {
            return Err("Baseline truncated or returned an engine warning.".into());
        }
        let rows = r.report().used.rows;
        if let Some(query) = analysis.address_query() {
            let prepared = r.prepare(Dax::Query(&query), &edits)?;
            let sets = r.execute_replay(c, prepared)?;
            if r.truncated() {
                return Err(fail(error(
                    "probe-truncated",
                    "Cell address replay truncated.",
                )));
            }
            analysis
                .check_address(&r.report().queries[0].result_sets, &sets)
                .map_err(&mut fail)?;
        }
        let row = analysis
            .locate(&r.report().queries[0].result_sets, cell)
            .map_err(&mut fail)?;
        if let Some(selection) = analysis.selection_plan(model) {
            let prepared = r.prepare(Dax::Query(&selection.dax), &edits)?;
            let sets = r.execute_replay(c, prepared)?;
            if r.truncated() || sets.is_empty() {
                return Err("Calculation selection replay was incomplete.".into());
            }
            let selected = analysis
                .selections(&r.report().queries[0].result_sets, &sets, row, &selection)
                .map_err(&mut fail)?;
            analysis.apply_items(model, &selected, folder.is_some());
        }
        let at = analysis.occurrence(path).map_err(|d| {
            fail(if original.is_ok() {
                error(
                    "probe-calculation-context",
                    "The active item does not evaluate this measure body.",
                )
            } else {
                d
            })
        })?;
        let proof = analysis.proof(model, at, cell).map_err(&mut fail)?;
        let remaining = budget.rows.saturating_sub(
            r.report()
                .used
                .rows
                .saturating_add(rows.saturating_mul(if proof.is_some() { 2 } else { 1 })),
        );
        let plan = analysis
            .build(&[at], false, row_limit.min(remaining))
            .map_err(&mut fail)?;
        let evidence = if let Some(proof) = proof {
            if budget.queries.saturating_sub(r.report().used.queries) < 2 {
                return Err(fail(error(
                    "probe-budget",
                    "Need two queries to verify iterator rows.",
                )));
            }
            let prepared = r.prepare(Dax::Query(&proof.plan.dax), &edits)?;
            let sets = r.execute_replay(c, prepared)?;
            if r.truncated() || sets.is_empty() {
                return Err("Independent row replay was incomplete.".into());
            }
            let packet = proof
                .evidence(&r.report().queries[0].result_sets, &sets, row)
                .map_err(&mut fail)?
                .to_owned();
            let n = rows::proof_size(&packet);
            r.charge_rows(n)
                .map_err(|s| fail(error("probe-budget", &s)))?;
            if budget.rows - r.report().used.rows < rows.saturating_add(n) {
                return Err(fail(error(
                    "probe-budget",
                    "Insufficient budget for complete iterator rows.",
                )));
            }
            Some(packet)
        } else {
            None
        };
        let replay = r.prepare(Dax::Query(&plan.dax), &edits)?;
        r.execute(c, replay)?;
        if r.truncated() || r.has_engine_warnings() {
            return Err("Probe result truncated or returned an engine warning.".into());
        }
        code = "probe-snapshot";
        if before.model_changed(r.snapshot(c)?) {
            return Err("The model changed during the probe. Run the probe again.".into());
        }
        let queries = &r.report().queries;
        let value = plan
            .single(
                &queries[0].result_sets,
                &queries.last().unwrap().result_sets,
                cell,
                row,
                evidence.as_deref(),
            )
            .map_err(fail)?;
        r.charge_rows(
            evidence
                .as_deref()
                .map_or_else(|| value.len(), rows::proof_size),
        )?;
        let mut node = analysis.nodes[at].clone();
        node.parent = None;
        unclassified = analysis.unclassified.contains(&at);
        answer = Some((node, value));
        Ok(())
    });
    let texts = result.is_err().then(|| {
        runner
            .report()
            .queries
            .iter()
            .map(|q| ReplayText { dax: q.dax.clone() })
            .collect()
    });
    let mut result = runner.finish(result);
    if unclassified {
        match &mut result.outcome {
            Outcome::Ok { engine } => {
                result.outcome = Outcome::Degraded {
                    reason: UNCLASSIFIED.into(),
                    engine: engine.take(),
                }
            }
            Outcome::Degraded { reason, .. } => reason.push_str(&format!(" {UNCLASSIFIED}")),
            Outcome::Refused { .. } => (),
        }
    }
    match &mut result.outcome {
        Outcome::Ok {
            engine: Some(report),
        }
        | Outcome::Degraded {
            engine: Some(report),
            ..
        } => {
            report.nodes = nodes;
            if let Some((mut node, value)) = answer {
                for query in &mut report.queries {
                    for set in &mut query.result_sets {
                        set.rows.clear();
                        set.columns.clear()
                    }
                }
                let ordinal = cell.result_set as usize;
                let last = report.queries.len() - 1;
                value.publish(
                    &mut report.queries[last].result_sets[ordinal],
                    &mut node,
                    last,
                    ordinal,
                    cell.column.clone(),
                );
                if let Some(rows) = node.replay.as_ref().and_then(|r| r.rows.as_ref()) {
                    result.truncated |= rows.truncated;
                    report.nodes = Some(vec![node]);
                }
            }
        }
        Outcome::Refused { reason, engine } => {
            if let Some(usage) = engine {
                usage.queries = texts;
            }
            if result.truncated {
                code = "probe-truncated"
            }
            if let Some(d) = refusal {
                result.diagnostics.push(d)
            } else if !result
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
            {
                result.diagnostics.push(*error(code, reason))
            }
        }
        _ => (),
    }
    result
}
