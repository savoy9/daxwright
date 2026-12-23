use super::*;
use dax_contract::{Budget, Column, CommandResult, Outcome, ResultSet};
use dax_live::{Dax, Edits, Runner, Target as Engine};
use dax_model::Load;

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 2,
    rows: 2000,
    time_ms: 30_000,
};

/// `None` lists the occurrence paths without executing a DAX query.
pub fn probe(
    target: Engine<'_>,
    query: &str,
    cell: &Cell,
    path: Option<&[NodeId]>,
    folder: Option<&Load>,
    budget: Budget,
) -> CommandResult {
    let mut runner = Runner::new(budget);
    let mut nodes = None;
    let mut answer = None;
    let mut refusal = None;
    let mut code = "probe-metadata";
    let result = if !matches!(target, Engine::Desktop(_)) {
        code = "probe-service-untested";
        Err("Service probes are untested. Use a local Desktop Import model.".into())
    } else {
        runner.with_connection(target, |r, c| {
            let before = r.snapshot(c)?;
            let live = r.load(c)?;
            let mut fail = |d: Box<Diagnostic>| {
                let reason = d.message.clone();
                refusal = Some(*d);
                reason
            };
            check_model(&live.model, query).map_err(&mut fail)?;
            if !live.unavailable.is_empty() {
                return Err("Required security or model metadata is unavailable.".into());
            }
            code = "probe-snapshot";
            let before = before.ok_or("Incomplete model or partition version information.")?;
            code = "probe-edits";
            let edits = folder
                .map(|f| Edits::between(&live, f))
                .transpose()?
                .unwrap_or_default();
            let model = folder.map_or(&live.model, |f| &f.model);
            let analysis = analyze_query(model, query, cell).map_err(&mut fail)?;
            let Some(path) = path else {
                nodes = Some(analysis.nodes);
                return Ok(());
            };
            let plan = analysis.plan(path).map_err(&mut fail)?;
            code = "probe-prepare";
            let baseline = r.prepare(Dax::Query(query), &edits)?;
            let replay = r.prepare(Dax::Query(&plan.dax), &edits)?;
            code = "probe-execution";
            r.execute(c, baseline)?;
            if r.truncated() || r.has_engine_warnings() {
                return Err("Baseline truncated or returned an engine warning.".into());
            }
            let row = plan
                .locate(&r.report().queries[0].result_sets, cell)
                .map_err(&mut fail)?;
            r.execute(c, replay)?;
            if r.truncated() || r.has_engine_warnings() {
                return Err("Probe result truncated or returned an engine warning.".into());
            }
            code = "probe-snapshot";
            if Some(before) != r.snapshot(c)? {
                return Err("Model or partition version changed during probing.".into());
            }
            let queries = &r.report().queries;
            let value = plan
                .compare(&queries[0].result_sets, &queries[1].result_sets, cell, row)
                .map_err(|mut d| {
                    d.span = plan.node.span.clone();
                    fail(d)
                })?;
            answer = Some((plan.node.path.last().cloned(), value));
            Ok(())
        })
    };
    let mut result = runner.finish(result);
    match &mut result.outcome {
        Outcome::Ok {
            engine: Some(report),
        }
        | Outcome::Degraded {
            engine: Some(report),
            ..
        } => {
            report.nodes = nodes;
            if let Some((node_id, value)) = answer {
                for query in &mut report.queries {
                    for set in &mut query.result_sets {
                        set.rows.clear();
                        set.columns.clear()
                    }
                }
                report.queries[1].result_sets[cell.result_set as usize] = ResultSet {
                    columns: vec![Column {
                        name: cell.column.clone(),
                        node_id,
                    }],
                    rows: vec![vec![value]],
                };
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
