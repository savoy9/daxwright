use super::*;
use dax_contract::{Budget, CommandResult, Outcome, ReplayText};
use dax_live::{Dax, Edits, Execution, LiveModel, Runner};
use dax_model::Load;
use verify::{Failure::*, Read, Step, Subject};

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 4,
    rows: 2000,
    time_ms: 30_000,
};

pub(super) fn replay_text(runner: &Runner) -> Vec<ReplayText> {
    runner
        .report()
        .queries
        .iter()
        .map(|q| ReplayText { dax: q.dax.clone() })
        .collect()
}

pub(super) fn setup<'a>(
    live: &'a LiveModel,
    query: &str,
    cell: &Cell,
    folder: Option<&'a Load>,
) -> Result<Subject<'a>> {
    let edits = preview(live, folder)?;
    let model = folder.map_or(&live.model, |f| &f.model);
    Ok(Subject {
        analysis: analyze_query(model, query, cell)?,
        edits,
        model,
        edited: folder.is_some(),
    })
}

pub(super) fn preview<'a>(live: &LiveModel, folder: Option<&'a Load>) -> Result<Edits<'a>> {
    if live.visible_only() {
        if live
            .model
            .tables
            .iter()
            .any(|t| t.calculation_group.is_some())
        {
            return Err(error(
                "probe-metadata",
                "Cannot verify calculation item and selection definitions without Write permission.",
            ));
        }
    } else {
        check_model(&live.model)?;
        if !live.unavailable.is_empty() {
            return Err(error(
                "probe-metadata",
                "Required security or model metadata is unavailable.",
            ));
        }
    }
    let edits = folder
        .map(|f| Edits::between(live, f))
        .transpose()
        .map_err(|reason| error("probe-edits", &reason))?
        .unwrap_or_default();
    Ok(edits)
}

pub(super) fn incomplete_edits(folder: Option<&Load>, budget: Budget) -> Option<CommandResult> {
    let folder = folder.filter(|f| f.has_errors())?;
    let mut result = Runner::new(budget).finish(Err(
        "Cannot apply edits from an incomplete TMDL model.".into(),
    ));
    result.diagnostics = dax_semantics::check(folder, dax_semantics::Input::Model).diagnostics;
    Some(result)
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
    let limits = limits.into();
    if let Some(result) = incomplete_edits(folder, limits.budget) {
        return result;
    }
    let mut runner = Runner::new(limits.budget);
    let mut nodes = None;
    let mut answer = None;
    let mut unclassified = false;
    let mut refusal = None;
    let mut code = "probe-metadata";
    let changed = "The model changed during the probe. Run the probe again.";
    let result = runner.with_model(target, folder.is_some(), changed, |r, c, live, _| {
        r.note_metadata(&live);
        let mut fail = |d: Box<Diagnostic>| {
            let reason = d.message.clone();
            refusal = Some(*d);
            reason
        };
        let mut subject = setup(&live, query, cell, folder).map_err(&mut fail)?;
        let model = subject.model;
        let analysis = &mut subject.analysis;
        let edits = &subject.edits;
        let Some(path) = path else {
            analysis
                .list_items_for(model, subject.edited)
                .map_err(&mut fail)?;
            nodes = Some(subject.analysis.nodes);
            code = "probe-snapshot";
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
        let baseline = r.prepare(Dax::Query(query), edits)?;
        code = "probe-execution";
        r.execute(c, baseline)?;
        if r.truncated() || r.has_engine_warnings() {
            return Err("Baseline truncated or returned an engine warning.".into());
        }
        if let Some(query) = analysis.address_query() {
            let prepared = r.prepare(Dax::Query(&query), edits)?;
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
            let prepared = r.prepare(Dax::Query(&selection.dax), edits)?;
            let sets = r.execute_replay(c, prepared)?;
            if r.truncated() || r.has_engine_warnings() {
                return Err("Calculation selection replay was incomplete.".into());
            }
            // A rejected selection supplies no expansion evidence. Ordinary
            // paths still check the active groups at each measure boundary.
            if !sets.is_empty() {
                let selected = analysis
                    .selections(&r.report().queries[0].result_sets, &sets, row, &selection)
                    .map_err(&mut fail)?;
                analysis.apply_items(model, &selected, folder.is_some());
            }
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
        let mut node = analysis.nodes[at].clone();
        let step = Step::Probe(at);
        let run = subject.verify(r, limits, cell, row, step, &mut |r, query, read| {
            let execution = |s: String| error("probe-execution", &s);
            if matches!(read, Read::Complete) {
                let sets = r.execute_replay(c, query).map_err(execution)?;
                if r.truncated() || sets.is_empty() {
                    return Err(execution("Independent row replay was incomplete.".into()));
                }
                return Ok(sets);
            }
            r.execute(c, query).map_err(execution)?;
            if r.truncated() || r.has_engine_warnings() {
                return Err(execution(
                    "Probe result truncated or returned an engine warning.".into(),
                ));
            }
            code = "probe-snapshot";
            Ok(vec![])
        });
        let value = match run {
            Ok((_, mut samples)) => samples.pop().unwrap().value,
            Err(Abort(d)) => return Err(d.message),
            Err(Failed(d) | Exhausted(d)) => return Err(fail(d)),
            Err(Comparison(d)) => Err(d),
        }
        .map_err(|mut d| {
            d.span = node.span.clone();
            fail(d)
        })?;
        node.parent = None;
        unclassified = subject.analysis.unclassified.contains(&at);
        let in_function = subject.analysis.frames[at]
            .iter()
            .any(|frame| matches!(frame, context::Frame::Function(_)));
        answer = Some((node, value, in_function));
        Ok(())
    });
    let texts = result.is_err().then(|| replay_text(&runner));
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
            if let Some((mut node, value, in_function)) = answer {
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
                }
                if in_function
                    || !node.bindings.is_empty()
                    || node.replay.as_ref().is_some_and(|r| r.rows.is_some())
                {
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
