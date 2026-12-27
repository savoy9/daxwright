use super::*;
use dax_contract::{Budget, CommandResult, EngineReport, Outcome, ReplayText, ResultSet};
use dax_live::{Dax, Edits, Execution, Query, Runner, Sessions, Snapshot};
use dax_model::Load;
use replay::Sample;

mod finding;
pub use finding::{diverge, why_blank};

pub const EXPLAIN_BUDGET: Budget = Budget {
    queries: 32,
    rows: 20_000,
    time_ms: 90_000,
};

#[derive(Default)]
struct Explanation {
    start: usize,
    nodes: Vec<ProbeNode>,
    values: Vec<(usize, usize, String, replay::Answer)>,
    fallback: Vec<Diagnostic>,
    unclassified: bool,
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
                "No eligible probe in the selected subtree.",
            ));
        }
        // Do not let a large row probe crowd scalar siblings out of the budget.
        eligible.sort_by_key(|&i| (analysis.source(i).is_some(), analysis.needs_proof(i)));
        Ok(eligible)
    }

    fn collect(
        &mut self,
        analysis: &Analysis,
        eligible: &[usize],
        mut attempt: impl FnMut(&[usize]) -> Result<Attempt>,
    ) -> Result<()> {
        let split = eligible.partition_point(|&i| analysis.source(i).is_none());
        for group in eligible[..split]
            .chunks(analysis.width())
            .chain(eligible[split..].chunks(1))
        {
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
                        if d.code == "explain-budget" {
                            // One large row bag need not crowd out smaller siblings.
                            self.stop = Some(*d.clone());
                        }
                        refuse(&mut self.nodes[batch[0] - self.start], *d);
                    }
                    Attempt::Checked(query, samples) => {
                        for sample in samples {
                            let index = sample.at - self.start;
                            let node = &mut self.nodes[index];
                            match sample.value {
                                Ok(value) => {
                                    self.unclassified |= analysis.unclassified.contains(&sample.at);
                                    self.values.push((index, query, sample.column, value));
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

    fn publish(mut self, report: &mut EngineReport, count: usize, ordinal: usize) {
        for (i, query, label, value) in self.values {
            value.publish(
                replay_set(report, query, count, ordinal),
                &mut self.nodes[i],
                query,
                ordinal,
                label,
            );
        }
        report.nodes = Some(self.nodes);
    }
}

fn replay_set(
    report: &mut EngineReport,
    query: usize,
    count: usize,
    ordinal: usize,
) -> &mut ResultSet {
    let sets = &mut report.queries[query].result_sets;
    sets.resize_with(count, || ResultSet {
        columns: vec![],
        rows: vec![],
    });
    &mut sets[ordinal]
}

fn refuse(node: &mut ProbeNode, mut d: Diagnostic) {
    d.span = node.span.clone();
    node.refusal = Some(d);
    node.replay = None;
}

fn allowance(report: &EngineReport, budget: Budget, rows: u32) -> Option<Box<Diagnostic>> {
    let message = if report.used.queries >= budget.queries {
        "Query budget exhausted."
    } else if budget.rows.saturating_sub(report.used.rows) < rows {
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
    limits: impl Into<Limits>,
) -> CommandResult {
    let limits = limits.into();
    let mut runner = Runner::new(limits.budget);
    let mut tree = Explanation::default();
    let mut count = 0;
    let mut failure = None;
    let result = runner.with_catalog(target, |r, c, catalog| {
        let (before, live) = r.snapshot_and_load(c, catalog)?;
        let mut session = Session {
            runner: r,
            connection: c,
            before,
            limits,
        };
        let work = (|| {
            let (analysis, edits) = execute::setup(&live, query, cell, folder)?;
            count = analysis.visual.count;
            session.observe(
                &mut tree,
                &mut Subject {
                    analysis,
                    edits,
                    model: folder.map_or(&live.model, |f| &f.model),
                    edited: folder.is_some(),
                },
                cell,
                path,
                None,
            )?;
            session.verify()
        })();
        work.map_err(|d| {
            let message = d.message.clone();
            failure = Some(*d);
            message
        })
    });
    finish(
        runner,
        tree,
        count,
        cell.result_set as usize,
        result,
        failure,
    )
}

struct Session<'a> {
    runner: &'a mut Runner,
    connection: &'a mut Sessions,
    before: Snapshot,
    limits: Limits,
}

struct Subject<'a> {
    analysis: Analysis,
    edits: Edits<'a>,
    model: &'a Model,
    edited: bool,
}

impl Session<'_> {
    fn verify(self) -> Result<()> {
        if !self.connection.needs_final_snapshot() {
            return Ok(());
        }
        let after = self
            .runner
            .snapshot(self.connection)
            .map_err(|s| error("probe-snapshot", &s))?;
        if self.before.model_changed(after) {
            return Err(error("probe-snapshot", "The model changed during replay."));
        }
        Ok(())
    }

    fn execute(&mut self, prepared: Query<'_>) -> Result<Vec<ResultSet>> {
        let sets = self
            .runner
            .execute_replay(self.connection, prepared)
            .map_err(|s| error("probe-execution", &s))?;
        if self
            .runner
            .replay_changed(self.connection, &self.before)
            .map_err(|s| error("probe-snapshot", &s))?
        {
            return Err(error("probe-snapshot", "The model changed during replay."));
        }
        Ok(sets)
    }

    fn baseline(&mut self, query: &str, edits: &Edits<'_>) -> Result<Vec<ResultSet>> {
        let sets = self.execute(Query::prepare(Dax::Query(query), edits)?)?;
        if self.runner.truncated() {
            return Err(error(
                "probe-truncated",
                "Baseline exceeded the row budget.",
            ));
        }
        if sets.is_empty() {
            return Err(error(
                "probe-execution",
                "Baseline rejected or returned a warning.",
            ));
        }
        Ok(sets)
    }

    fn observe(
        &mut self,
        tree: &mut Explanation,
        subject: &mut Subject<'_>,
        cell: &Cell,
        path: Option<&[NodeId]>,
        baseline: Option<&[ResultSet]>,
    ) -> Result<()> {
        let Subject {
            analysis,
            edits,
            model,
            edited,
        } = subject;
        let Limits { budget, row_limit } = self.limits;
        let original;
        let base = match baseline {
            Some(sets) => sets,
            None => {
                original = self.baseline(&analysis.query, edits)?;
                &original
            }
        };
        if let Some(query) = analysis.address_query() {
            let sets = self.baseline(&query, edits)?;
            analysis.check_address(base, &sets)?;
        }
        let selection = analysis.selection_plan(model);
        let ordinary = if selection.is_none() {
            Some(tree.select(analysis, path)?)
        } else {
            None
        };
        let row = analysis.locate(base, cell)?;
        let rows = base.iter().map(|s| s.rows.len() as u32).sum();
        if let Some(selection) = selection {
            if let Some(d) = allowance(self.runner.report(), budget, rows) {
                tree.select(analysis, path)?;
                tree.stop = Some(*d);
                return Ok(());
            }
            let sets = self.execute(Query::prepare(Dax::Query(&selection.dax), edits)?)?;
            if self.runner.truncated() {
                return Err(error(
                    "probe-truncated",
                    "Calculation selection replay exceeded the row budget.",
                ));
            }
            if sets.is_empty() {
                // No selection evidence: the ordinary guards still reject
                // transforming items without losing unaffected siblings.
                let mut d = error(
                    "probe-calculation-context",
                    "Selection replay rejected; trying guarded steps without item expansion.",
                );
                d.severity = Severity::Warning;
                tree.fallback.push(*d);
            } else {
                let selected = analysis.selections(base, &sets, row, &selection)?;
                analysis.apply_items(model, &selected, *edited);
            }
        }
        let eligible = match ordinary {
            Some(eligible) => eligible,
            None => tree.select(analysis, path)?,
        };
        tree.collect(analysis, &eligible, |indices| {
            let row_probe = analysis.source(indices[0]).is_some();
            let proof = match analysis.proof(model, indices[0], cell) {
                Ok(proof) => proof,
                Err(d) => return Ok(Attempt::Failed(d)),
            };
            let needed = rows.saturating_mul(if proof.is_some() { 2 } else { 1 });
            if let Some(d) = allowance(
                self.runner.report(),
                budget,
                needed.saturating_add(u32::from(row_probe)),
            ) {
                return Ok(Attempt::Exhausted(d));
            }
            let limit = row_limit.min(budget.rows - self.runner.report().used.rows - needed);
            let plan = match analysis.build(indices, true, limit) {
                Ok(plan) => plan,
                Err(d) => return Ok(Attempt::Failed(d)),
            };
            let prepared = match Query::prepare(Dax::Query(&plan.dax), edits) {
                Ok(query) => query,
                Err(d) => return Ok(Attempt::Failed(d)),
            };
            let evidence = if let Some(proof) = proof {
                if budget.queries - self.runner.report().used.queries < 2 {
                    return Ok(Attempt::Exhausted(error(
                        "explain-budget",
                        "Need two queries to verify iterator rows.",
                    )));
                }
                let check = match Query::prepare(Dax::Query(&proof.plan.dax), edits) {
                    Ok(query) => query,
                    Err(d) => return Ok(Attempt::Failed(d)),
                };
                let sets = self.execute(check)?;
                if self.runner.truncated() {
                    return Ok(Attempt::Exhausted(error(
                        "probe-truncated",
                        "Independent replay exceeded the row budget.",
                    )));
                }
                let packet = match proof.evidence(base, &sets, row) {
                    Ok(packet) => packet,
                    Err(d) => return Ok(Attempt::Failed(d)),
                };
                let n = rows::proof_size(packet);
                if let Err(reason) = self.runner.charge_rows(n) {
                    return Ok(Attempt::Failed(error("explain-budget", &reason)));
                }
                if let Some(d) = allowance(self.runner.report(), budget, rows.saturating_add(n)) {
                    return Ok(Attempt::Failed(d));
                }
                Some(packet.to_owned())
            } else {
                None
            };
            let query = self.runner.report().queries.len();
            let sets = self.execute(prepared)?;
            if self.runner.truncated() {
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
            Ok(
                match plan.compare_with(base, &sets, cell, row, evidence.as_deref()) {
                    Ok(samples) => {
                        for sample in &samples {
                            if let Ok(answer) = &sample.value {
                                self.runner
                                    .charge_rows(
                                        evidence
                                            .as_deref()
                                            .map_or_else(|| answer.len(), rows::proof_size),
                                    )
                                    .map_err(|s| error("explain-budget", &s))?;
                            }
                        }
                        Attempt::Checked(query, samples)
                    }
                    Err(d) => Attempt::Failed(d),
                },
            )
        })
    }
}

fn finish(
    runner: Runner,
    mut tree: Explanation,
    count: usize,
    ordinal: usize,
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
        let done: HashSet<_> = tree.values.iter().map(|v| v.0).collect();
        for (i, node) in tree.nodes.iter_mut().enumerate() {
            if !done.contains(&i) && node.refusal.is_none() {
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
        reasons.push("Discarded a replay and fell back to guarded probes.".into());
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
    if tree.unclassified {
        reasons.push(UNCLASSIFIED.into());
    }
    let mut engine = match output.outcome {
        Outcome::Ok { engine } => engine,
        Outcome::Degraded { reason, engine } => {
            reasons.push(reason);
            engine
        }
        Outcome::Refused { .. } => unreachable!(),
    };
    output.truncated |= tree
        .values
        .iter()
        .any(|v| matches!(&v.3, replay::Answer::Rows(_, info, _) if info.truncated));
    tree.publish(engine.as_mut().unwrap(), count, ordinal);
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
        let out = finish(Runner::new(EXPLAIN_BUDGET), tree, 1, 0, Ok(()), None);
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
                                value: Ok(replay::Answer::Scalar(dax_contract::Value::Blank)),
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
            0,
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
