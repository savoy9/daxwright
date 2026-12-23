use super::*;
use dax_contract::{
    Budget, Column, CommandResult, EngineReport, Outcome, ProbeReplay, ReplayText, ResultSet, Value,
};
use dax_live::{Dax, Execution, Query, Runner};
use dax_model::Load;
use replay::Sample;

pub const EXPLAIN_BUDGET: Budget = Budget {
    queries: 32,
    rows: 20_000,
    time_ms: 90_000,
};

#[derive(Default)]
struct Explanation {
    start: usize,
    nodes: Vec<ProbeNode>,
    values: Vec<(usize, Value)>,
    fallback: Vec<Diagnostic>,
    stop: Option<Diagnostic>,
}

enum Attempt {
    Checked(usize, Vec<Sample>),
    Failed(Box<Diagnostic>),
    Exhausted(Box<Diagnostic>),
}

impl Explanation {
    fn select(&mut self, analysis: &Analysis, path: Option<&[NodeId]>) -> Result<Vec<usize>> {
        self.start = path.map_or(Ok(0), |p| analysis.occurrence(p))?;
        let mut eligible = vec![];
        for (at, node) in analysis.nodes.iter().enumerate().skip(self.start) {
            // Preorder ends the subtree at the first edge back outside it.
            if at != self.start && node.parent.is_none_or(|p| p < self.start) {
                break;
            }
            let mut node = node.clone();
            node.parent = node.parent.and_then(|p| p.checked_sub(self.start));
            if node.refusal.is_none() {
                eligible.push(at);
            }
            self.nodes.push(node);
        }
        if eligible.is_empty() {
            return Err(error(
                "explain-empty",
                "No eligible scalar in the selected subtree.",
            ));
        }
        Ok(eligible)
    }

    fn collect(
        &mut self,
        analysis: &Analysis,
        eligible: &[usize],
        mut attempt: impl FnMut(&[usize]) -> Result<Attempt>,
    ) -> Result<()> {
        for group in eligible.chunks(analysis.width()) {
            let mut pending = group;
            let mut width = group.len();
            while !pending.is_empty() {
                let batch = &pending[..width];
                match attempt(batch)? {
                    Attempt::Exhausted(d) => {
                        self.stop = Some(*d);
                        return Ok(());
                    }
                    Attempt::Failed(mut d) if width > 1 => {
                        d.severity = Severity::Warning;
                        d.message = format!("Discarded batch; retrying separately. {}", d.message);
                        self.fallback.push(*d);
                        width = 1;
                        continue;
                    }
                    Attempt::Failed(d) => {
                        refuse(&mut self.nodes[batch[0] - self.start], *d);
                    }
                    Attempt::Checked(query, samples) => {
                        for sample in samples {
                            let index = sample.at - self.start;
                            let node = &mut self.nodes[index];
                            match sample.value {
                                Ok(value) => {
                                    node.replay = Some(ProbeReplay {
                                        query,
                                        result_set: analysis.visual.result,
                                        column: sample.column,
                                    });
                                    self.values.push((index, value));
                                }
                                Err(d) => refuse(node, *d),
                            }
                        }
                    }
                }
                pending = &pending[width..];
            }
        }
        Ok(())
    }

    fn publish(self, report: &mut EngineReport, count: usize) {
        for (i, value) in self.values {
            let node = &self.nodes[i];
            let replay = node.replay.as_ref().unwrap();
            let sets = &mut report.queries[replay.query].result_sets;
            sets.resize_with(count, || ResultSet {
                columns: vec![],
                rows: vec![],
            });
            let set = &mut sets[replay.result_set];
            set.columns.push(Column {
                name: replay.column.clone(),
                node_id: node.path.last().cloned(),
            });
            if set.rows.is_empty() {
                set.rows.push(vec![]);
            }
            set.rows[0].push(value);
        }
        report.nodes = Some(self.nodes);
    }
}

fn refuse(node: &mut ProbeNode, mut d: Diagnostic) {
    d.span = node.span.clone();
    node.refusal = Some(d);
    node.replay = None;
}

fn allowance(report: &EngineReport, rows: u32) -> Option<Box<Diagnostic>> {
    let message = if report.used.queries >= report.budget.queries {
        "Query budget exhausted."
    } else if report.budget.rows - report.used.rows < rows {
        "Not enough rows left for a complete replay."
    } else {
        return None;
    };
    Some(error("explain-budget", message))
}

/// Explain the projected occurrence, or only the subtree rooted at `path`.
pub fn explain<'a>(
    target: impl Into<Execution<'a>>,
    query: &str,
    cell: &Cell,
    path: Option<&[NodeId]>,
    folder: Option<&Load>,
    budget: Budget,
) -> CommandResult {
    let mut runner = Runner::new(budget);
    let mut tree = Explanation::default();
    let mut count = 0;
    let mut failure = None;
    let result = runner.with_catalog(target, |r, c, catalog| {
        let before = r.snapshot(c)?;
        let live = r.load(c, catalog)?;
        let work = (|| -> Result<()> {
            let (analysis, edits) = execute::setup(&live, query, cell, folder)?;
            count = analysis.visual.count;
            let eligible = tree.select(&analysis, path)?;
            let mut execute = |r: &mut Runner, prepared| {
                let sets = r
                    .execute_replay(c, prepared)
                    .map_err(|s| error("probe-execution", &s))?;
                if before
                    .clone()
                    .changed(r.snapshot(c).map_err(|s| error("probe-snapshot", &s))?)
                {
                    return Err(error(
                        "probe-snapshot",
                        "The model or its data changed during explain.",
                    ));
                }
                Ok(sets)
            };
            let base = execute(r, Query::prepare(Dax::Query(query), &edits)?)?;
            if r.truncated() {
                return Err(error(
                    "probe-truncated",
                    "Baseline exceeded the row budget.",
                ));
            }
            if base.is_empty() {
                return Err(error(
                    "probe-execution",
                    "Baseline rejected or returned a warning.",
                ));
            }
            let row = analysis.locate(&base, cell)?;
            let rows = r.report().used.rows;
            tree.collect(&analysis, &eligible, |indices| {
                if let Some(d) = allowance(r.report(), rows) {
                    return Ok(Attempt::Exhausted(d));
                }
                let plan = match analysis.batch(indices) {
                    Ok(plan) => plan,
                    Err(d) => return Ok(Attempt::Failed(d)),
                };
                let prepared = match Query::prepare(Dax::Query(&plan.dax), &edits) {
                    Ok(query) => query,
                    Err(d) => return Ok(Attempt::Failed(d)),
                };
                let query = r.report().queries.len();
                let sets = execute(r, prepared)?;
                if r.truncated() {
                    return Ok(Attempt::Exhausted(error(
                        "probe-truncated",
                        "Replay exceeded the row budget.",
                    )));
                }
                if sets.is_empty() {
                    return Ok(Attempt::Failed(error(
                        "probe-execution",
                        "Replay rejected or returned a warning.",
                    )));
                }
                Ok(match plan.compare_all(&base, &sets, cell, row) {
                    Ok(samples) => Attempt::Checked(query, samples),
                    Err(d) => Attempt::Failed(d),
                })
            })
        })();
        work.map_err(|d| {
            let message = d.message.clone();
            failure = Some(*d);
            message
        })
    });
    finish(runner, tree, count, result, failure)
}

fn finish(
    runner: Runner,
    mut tree: Explanation,
    count: usize,
    mut result: std::result::Result<(), String>,
    failure: Option<Diagnostic>,
) -> CommandResult {
    if let Err(reason) = &result {
        if runner.timed_out() {
            tree.stop = Some(*error("explain-budget", reason));
        }
        let d = tree
            .stop
            .clone()
            .or(failure)
            .unwrap_or_else(|| *error("probe-metadata", reason));
        for node in &mut tree.nodes {
            if node.refusal.is_none() {
                refuse(node, d.clone());
            }
        }
        if tree.stop.is_none() {
            tree.fallback.push(d);
        }
    }
    if let Some(stop) = &tree.stop {
        for node in &mut tree.nodes {
            if node.replay.is_none() && node.refusal.is_none() {
                refuse(node, stop.clone());
            }
        }
        tree.fallback.push(stop.clone());
    }
    if result.is_ok() && tree.values.is_empty() {
        result = Err(tree.stop.as_ref().map_or_else(
            || "No selected step produced a verified value. See node refusals.".into(),
            |d| d.message.clone(),
        ));
    }
    let texts = result.is_err().then(|| {
        runner
            .report()
            .queries
            .iter()
            .map(|q| ReplayText { dax: q.dax.clone() })
            .collect()
    });
    let mut output = runner.finish(result);
    output.truncated |= tree.stop.is_some();
    let mut reasons = vec![];
    if let Some(stop) = &tree.stop {
        reasons.push(stop.message.clone());
    }
    if tree
        .fallback
        .iter()
        .any(|d| d.severity == Severity::Warning)
    {
        reasons.push("Discarded a batch and fell back to single probes.".into());
    }
    output.diagnostics.append(&mut tree.fallback);
    if let Outcome::Refused {
        engine: Some(usage),
        ..
    } = &mut output.outcome
    {
        usage.queries = texts;
        usage.nodes = Some(tree.nodes);
        return output;
    }
    if tree.values.len() < tree.nodes.len() {
        reasons.push("Partial explanation. See each missing step's refusal.".into());
    }
    let mut engine = match output.outcome {
        Outcome::Ok { engine } => engine,
        Outcome::Degraded { reason, engine } => {
            reasons.push(reason);
            engine
        }
        Outcome::Refused { .. } => unreachable!(),
    };
    tree.publish(engine.as_mut().unwrap(), count);
    output.outcome = if reasons.is_empty() {
        Outcome::Ok { engine }
    } else {
        Outcome::Degraded {
            reason: reasons.join(" "),
            engine,
        }
    };
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{card, cell, fixture};

    #[test]
    fn subtree_keeps_only_descendants_and_rebases_parents() {
        let q = card("([Total Units]+1) + ([Total Units]+1)");
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        let root = a
            .nodes
            .iter()
            .rev()
            .find(|n| n.expression == "[Total Units]+1")
            .unwrap();
        let mut tree = Explanation::default();
        let indices = tree.select(&a, Some(&root.path)).unwrap();
        assert_eq!(indices.len(), 4);
        assert_eq!(tree.nodes[0].path, root.path);
        assert_eq!(
            tree.nodes.iter().map(|n| n.parent).collect::<Vec<_>>(),
            [None, Some(0), Some(1), Some(0)]
        );
        assert_eq!(tree.nodes[2].path[0], tree.nodes[1].path[0]);
        assert!(
            a.batch(&indices)
                .unwrap()
                .dax
                .contains(&q[q.find("EVALUATE").unwrap()..q.find("IGNORE").unwrap()])
        );
    }

    #[test]
    fn failed_batch_retries_singly_and_budget_lists_every_unfinished_node() {
        let a = analyze(&fixture(), &card("1+2+3+4+5"), &cell(0)).unwrap();
        let mut tree = Explanation::default();
        let eligible = tree.select(&a, None).unwrap();
        let mut attempts = vec![];
        tree.collect(&a, &eligible, |group| {
            attempts.push(group.to_vec());
            Ok(match attempts.len() {
                1 => Attempt::Failed(error("probe-changed", "Changed result.")),
                2 => Attempt::Failed(error("probe-root", "Wrong root.")),
                _ => Attempt::Exhausted(error("explain-budget", "No more queries.")),
            })
        })
        .unwrap();
        assert_eq!(attempts, [eligible[..8].to_vec(), vec![0], vec![1]]);
        let out = finish(Runner::new(EXPLAIN_BUDGET), tree, 1, Ok(()), None);
        assert!(out.truncated);
        let Outcome::Refused {
            engine: Some(usage),
            ..
        } = out.outcome
        else {
            panic!()
        };
        let nodes = usage.nodes.unwrap();
        assert_eq!(nodes.len(), 9);
        assert_eq!(nodes[0].refusal.as_ref().unwrap().code, "probe-root");
        assert!(
            nodes[1..]
                .iter()
                .all(|n| n.refusal.as_ref().unwrap().code == "explain-budget")
        );
    }

    #[test]
    fn drift_invalidates_earlier_batches_without_retry() {
        let a = analyze(&fixture(), &card("1+2+3+4+5"), &cell(0)).unwrap();
        let mut tree = Explanation::default();
        let eligible = tree.select(&a, None).unwrap();
        let d = tree
            .collect(&a, &eligible, |group| {
                if group.len() == 8 {
                    return Ok(Attempt::Checked(
                        1,
                        group
                            .iter()
                            .map(|&at| Sample {
                                at,
                                column: format!("[{at}]"),
                                value: Ok(Value::Blank),
                            })
                            .collect(),
                    ));
                }
                Err(error("probe-snapshot", "Changed."))
            })
            .unwrap_err();
        let out = finish(
            Runner::new(EXPLAIN_BUDGET),
            tree,
            1,
            Err(d.message.clone()),
            Some(*d),
        );
        let Outcome::Refused {
            engine: Some(usage),
            ..
        } = out.outcome
        else {
            panic!()
        };
        assert!(usage.nodes.unwrap().iter().all(|n| n.replay.is_none()
            && n.refusal.as_ref().unwrap().code == "probe-snapshot"));
    }
}
