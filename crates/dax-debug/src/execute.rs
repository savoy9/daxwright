use super::*;
use dax_contract::{Budget, CommandResult, Outcome};
use dax_live::{Dax, Edits, Execution, LiveModel, Runner};
use dax_model::Load;

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 2,
    rows: 2000,
    time_ms: 30_000,
};

pub(super) fn setup<'a>(
    live: &LiveModel,
    query: &str,
    cell: &Cell,
    folder: Option<&'a Load>,
) -> Result<(Analysis, Edits<'a>)> {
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
    let model = folder.map_or(&live.model, |f| &f.model);
    Ok((analyze_query(model, query, cell)?, edits))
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
        let before = r.snapshot(c)?;
        let live = r.load(c, catalog)?;
        let mut fail = |d: Box<Diagnostic>| {
            let reason = d.message.clone();
            refusal = Some(*d);
            reason
        };
        let (analysis, edits) = setup(&live, query, cell, folder).map_err(&mut fail)?;
        let Some(path) = path else {
            nodes = Some(analysis.nodes);
            return Ok(());
        };
        let at = analysis.occurrence(path).map_err(&mut fail)?;
        if let Some(d) = &analysis.nodes[at].refusal {
            return Err(fail(Box::new(d.clone())));
        }
        code = "probe-prepare";
        let baseline = r.prepare(Dax::Query(query), &edits)?;
        code = "probe-execution";
        r.execute(c, baseline)?;
        if r.truncated() || r.has_engine_warnings() {
            return Err("Baseline truncated or returned an engine warning.".into());
        }
        let row = analysis
            .locate(&r.report().queries[0].result_sets, cell)
            .map_err(&mut fail)?;
        let remaining = budget
            .rows
            .saturating_sub(r.report().used.rows.saturating_mul(2));
        let plan = analysis
            .build(&[at], false, row_limit.min(remaining))
            .map_err(&mut fail)?;
        let replay = r.prepare(Dax::Query(&plan.dax), &edits)?;
        r.execute(c, replay)?;
        if r.truncated() || r.has_engine_warnings() {
            return Err("Probe result truncated or returned an engine warning.".into());
        }
        code = "probe-snapshot";
        if before.changed(r.snapshot(c)?) {
            return Err(
                "The model or its data changed during the probe. Run the probe again.".into(),
            );
        }
        let queries = &r.report().queries;
        let value = plan
            .compare(&queries[0].result_sets, &queries[1].result_sets, cell, row)
            .map_err(fail)?;
        r.charge_rows(value.len())?;
        let mut node = analysis.nodes[at].clone();
        node.parent = None;
        unclassified = analysis.unclassified.contains(&at);
        answer = Some((node, value));
        Ok(())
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
                value.publish(
                    &mut report.queries[1].result_sets[ordinal],
                    &mut node,
                    1,
                    ordinal,
                    cell.column.clone(),
                );
                if let Some(rows) = node.replay.as_ref().and_then(|r| r.rows.as_ref()) {
                    result.truncated |= rows.truncated;
                    report.nodes = Some(vec![node]);
                }
            }
        }
        Outcome::Refused { reason, .. } => {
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
