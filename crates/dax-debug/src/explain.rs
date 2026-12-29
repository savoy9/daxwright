use super::*;
use dax_contract::{Budget, CommandResult, EngineReport, Outcome, ReplayText, ResultSet};
use dax_live::{Dax, Edits, Execution, LiveModel, Query, Replays, Runner, Sessions};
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
    values: Vec<(usize, Slot, String, replay::Answer)>,
    fallback: Vec<Diagnostic>,
    unclassified: bool,
    stop: Option<Diagnostic>,
}

#[derive(Clone, Copy)]
struct Slot {
    query: usize,
    ordinal: usize,
    count: usize,
}

enum Attempt {
    Checked(usize, Vec<Sample>),
    Packed(usize, Vec<Sample>),
    Narrow(usize),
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
        let (scalars, rows) = eligible.split_at(split);
        let (plain, proof) = rows.split_at(rows.partition_point(|&i| !analysis.needs_proof(i)));
        let pack = if analysis.can_pack() {
            replay::MAX_BATCH
        } else {
            1
        };
        for group in scalars
            .chunks(analysis.width().max(pack))
            .chain(plain.chunks(pack))
            .chain(proof.chunks(1))
        {
            let mut pending = group;
            let mut width = group.len();
            while !pending.is_empty() {
                let batch = &pending[..width];
                match attempt(batch)? {
                    Attempt::Narrow(n) => {
                        width = n;
                        continue;
                    }
                    Attempt::Packed(query, samples) => {
                        let completed = samples.len();
                        for (ordinal, sample) in samples.into_iter().enumerate() {
                            self.record(
                                analysis,
                                Slot {
                                    query,
                                    ordinal,
                                    count: width,
                                },
                                sample,
                            );
                        }
                        // Never replay a completed prefix. An interrupted suffix
                        // must establish its own evidence within the budget.
                        pending = &pending[completed..];
                        width = 1;
                        continue;
                    }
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
                        let slot = Slot {
                            query,
                            ordinal: analysis.visual.result,
                            count: analysis.visual.count,
                        };
                        for sample in samples {
                            self.record(analysis, slot, sample);
                        }
                    }
                }
                pending = &pending[width..];
            }
        }
        Ok(())
    }

    fn record(&mut self, analysis: &Analysis, slot: Slot, sample: Sample) {
        let index = sample.at - self.start;
        match sample.value {
            Ok(value) => {
                self.unclassified |= analysis.unclassified.contains(&sample.at);
                self.values.push((index, slot, sample.column, value));
            }
            Err(d) => {
                if d.code == "explain-budget" {
                    self.stop = Some(*d.clone());
                }
                refuse(&mut self.nodes[index], *d);
            }
        }
    }

    fn publish(mut self, report: &mut EngineReport) {
        for (i, slot, label, value) in self.values {
            value.publish(
                slot.set(report),
                &mut self.nodes[i],
                slot.query,
                slot.ordinal,
                label,
            );
        }
        report.nodes = Some(self.nodes);
    }
}

impl Slot {
    fn set(self, report: &mut EngineReport) -> &mut ResultSet {
        let sets = &mut report.queries[self.query].result_sets;
        sets.resize_with(self.count, || ResultSet {
            columns: vec![],
            rows: vec![],
        });
        &mut sets[self.ordinal]
    }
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
    let result = with_session(
        &mut runner,
        target,
        limits,
        folder.is_some(),
        |session, live| {
            let (analysis, edits) = execute::setup(live, query, cell, folder)?;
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
            )
        },
    );
    finish(runner, tree, result)
}

fn with_session<'a, T>(
    runner: &mut Runner,
    target: impl Into<Execution<'a>>,
    limits: Limits,
    edits: bool,
    work: impl FnOnce(&mut Session<'_>, &LiveModel) -> Result<T>,
) -> Result<T> {
    let mut failure = None;
    let changed = "The model changed during replay.";
    runner
        .with_catalog(target, |r, c, catalog| {
            let mut loaded = false;
            r.on_model(c, catalog, edits, changed, |r, c, live, replays| {
                loaded = true;
                let mut session = Session {
                    runner: r,
                    connection: c,
                    replays,
                    limits,
                };
                work(&mut session, &live).map_err(|d| {
                    let message = d.message.clone();
                    failure = Some(d);
                    message
                })
            })
            .inspect_err(|reason| {
                if loaded && failure.is_none() {
                    failure = Some(error("probe-snapshot", reason));
                }
            })
        })
        .map_err(|reason| failure.unwrap_or_else(|| error("probe-metadata", &reason)))
}

struct Session<'a> {
    runner: &'a mut Runner,
    connection: &'a mut Sessions,
    replays: &'a mut Replays,
    limits: Limits,
}

struct Subject<'a> {
    analysis: Analysis,
    edits: Edits<'a>,
    model: &'a Model,
    edited: bool,
}

impl Session<'_> {
    fn execute(&mut self, prepared: Query<'_>) -> Result<Vec<ResultSet>> {
        let sets = self
            .runner
            .execute_replay(self.connection, prepared)
            .map_err(|s| error("probe-execution", &s))?;
        self.check_snapshot()?;
        Ok(sets)
    }

    fn check_snapshot(&mut self) -> Result<()> {
        self.replays
            .check(self.runner, self.connection)
            .map_err(|s| error("probe-snapshot", &s))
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

    fn packed(
        &mut self,
        analysis: &Analysis,
        edits: &Edits<'_>,
        indices: &[usize],
        base: &[ResultSet],
        cell: &Cell,
        row: usize,
    ) -> Result<Attempt> {
        let Limits { budget, row_limit } = self.limits;
        let report = self.runner.report();
        let rows = base[0].rows.len() as u32;
        let minimum = rows.saturating_add(u32::from(analysis.source(indices[0]).is_some()));
        if let Some(d) = allowance(report, budget, minimum) {
            return Ok(Attempt::Exhausted(d));
        }
        let remaining = budget.rows - report.used.rows;
        let fit = (remaining / minimum) as usize;
        if fit < indices.len() {
            return Ok(Attempt::Narrow(fit));
        }
        // Reserve each entire visual and a fair share of decoded rows
        // before sending anything. Proof packets have no such bound.
        let limit = row_limit.min(remaining / indices.len() as u32 - rows);
        let Ok(pack) = analysis.pack(indices, limit) else {
            return Ok(Attempt::Narrow(1));
        };
        let Ok(prepared) = Query::prepare(Dax::Query(&pack.dax), edits) else {
            return Ok(Attempt::Narrow(1));
        };
        let query = report.queries.len();
        let sets = self
            .runner
            .execute_replay_prefix(self.connection, prepared)
            .map_err(|s| error("probe-execution", &s))?;
        self.check_snapshot()?;
        if sets.is_empty() && !self.runner.truncated() {
            return Ok(Attempt::Failed(error(
                "probe-execution",
                "Packed replay rejected or returned a warning.",
            )));
        }
        let mut samples = pack.compare(base, &sets, cell, row, self.runner.truncated());
        for sample in &mut samples {
            if let Ok(answer) = &sample.value
                && let Err(reason) = self.runner.charge_rows(answer.len())
            {
                sample.value = Err(error("explain-budget", &reason));
            }
        }
        Ok(Attempt::Packed(query, samples))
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
            if indices.len() > 1 && (row_probe || analysis.width() == 1) {
                return self.packed(analysis, edits, indices, base, cell, row);
            }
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

fn finish(runner: Runner, mut tree: Explanation, result: Result<()>) -> CommandResult {
    let mut result = result.map_err(|failure| {
        let reason = failure.message.clone();
        if runner.timed_out() {
            tree.stop = Some(*error("explain-budget", &reason));
        }
        let d = tree.stop.clone().unwrap_or(*failure);
        for node in &mut tree.nodes {
            if node.refusal.is_none() {
                refuse(node, d.clone());
            }
        }
        if tree.stop.is_none() {
            tree.fallback.push(d);
        }
        reason
    });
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
    tree.publish(engine.as_mut().unwrap());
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
    use dax_contract::{Column, QueryResult, Value::Integer};

    fn base() -> [ResultSet; 1] {
        [ResultSet {
            columns: vec![Column {
                name: "[v]".into(),
                node_id: None,
            }],
            rows: vec![vec![Integer(3)]],
        }]
    }

    fn observed(at: usize, value: i64) -> ResultSet {
        let names = ["value", "reached", "root", "sentinel", "rebuilt"];
        ResultSet {
            columns: std::iter::once("[v]".into())
                .chain(names.map(|name| format!("[__dwp{at}_{name}]")))
                .map(|name| Column {
                    name,
                    node_id: None,
                })
                .collect(),
            rows: vec![
                vec![3, value, 1, 3, 7, 3]
                    .into_iter()
                    .map(Integer)
                    .collect(),
            ],
        }
    }

    #[test]
    fn packed_steps_check_the_visual_and_their_own_labels_independently() {
        let q = "/* EVALUATE */ EVALUATE ROW(\"v\",1+2) // tail";
        let a = analyze(&fixture(), q, &cell(0)).unwrap();
        let pack = a.pack(&[0, 1, 2], 100).unwrap();
        Query::prepare(Dax::Query(&pack.dax), &Edits::default()).unwrap();
        let mut sets = [observed(0, 3), observed(1, 1), observed(2, 2)];
        sets[1].rows[0][0] = Integer(4);
        let check = |sets: &[ResultSet]| pack.compare(&base(), sets, &cell(0), 0, false);
        let samples = check(&sets);
        assert_eq!(samples[0].value, Ok(replay::Answer::Scalar(Integer(3))));
        assert_eq!(samples[1].value.as_ref().unwrap_err().code, "probe-changed");
        assert_eq!(samples[2].value, Ok(replay::Answer::Scalar(Integer(2))));
        sets.swap(0, 2);
        assert!(check(&sets).iter().all(|s| s.value.is_err()));
    }

    #[test]
    fn late_rejection_keeps_the_prefix_and_only_attempts_the_suffix_if_affordable() {
        let a = analyze(&fixture(), r#"EVALUATE ROW("v",1+2)"#, &cell(0)).unwrap();
        let base = base();
        for exhausted in [true, false] {
            let mut tree = Explanation::default();
            let eligible = tree.select(&a, None).unwrap();
            let Outcome::Ok {
                engine: Some(mut report),
            } = Runner::new(EXPLAIN_BUDGET).finish(Ok(())).outcome
            else {
                panic!()
            };
            tree.collect(&a, &eligible, |group| {
                if report.queries.is_empty() {
                    assert_eq!(group, [0, 1, 2]);
                    let pack = a.pack(group, 100)?;
                    let samples = pack.compare(&base, &[observed(0, 3)], &cell(0), 0, false);
                    report.queries.push(QueryResult {
                        dax: pack.dax,
                        result_sets: vec![],
                    });
                    return Ok(Attempt::Packed(0, samples));
                }
                assert_eq!(group, [2]);
                if exhausted {
                    return Ok(Attempt::Exhausted(error(
                        "explain-budget",
                        "No more queries.",
                    )));
                }
                let plan = a.build(group, true, 100)?;
                let samples = plan.compare_all(&base, &[observed(2, 2)], &cell(0), 0)?;
                report.queries.push(QueryResult {
                    dax: plan.dax,
                    result_sets: vec![],
                });
                Ok(Attempt::Checked(1, samples))
            })
            .unwrap();
            assert_eq!(
                tree.nodes[1].refusal.as_ref().unwrap().code,
                "probe-execution"
            );
            assert_eq!(tree.stop.is_some(), exhausted);
            tree.publish(&mut report);
            let nodes = report.nodes.unwrap();
            assert_eq!(report.queries[0].result_sets.len(), 3);
            assert_eq!(report.queries[0].result_sets[0].rows[0], [Integer(3)]);
            assert!(
                report.queries[0].result_sets[1..]
                    .iter()
                    .all(|s| s.rows.is_empty())
            );
            if exhausted {
                assert!(nodes[2].replay.is_none());
            } else {
                assert_eq!(nodes[2].replay.as_ref().unwrap().query, 1);
                assert_eq!(report.queries[1].result_sets[0].rows[0], [Integer(2)]);
            }
        }
    }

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

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires a synthetic service model on DAX_WORKSPACE and DAX_MODEL"]
    fn packed_replays_keep_budgeted_values_and_blank_evidence_addressable() {
        use dax_live::{ServiceCache, Target};
        let target = Target::Service {
            workspace: &std::env::var("DAX_WORKSPACE").unwrap(),
            model: &std::env::var("DAX_MODEL").unwrap(),
        };
        let cache = ServiceCache::default();
        let run = || Execution::from(target).reuse_service(&cache);
        let budget = Budget {
            queries: 2,
            rows: 3,
            ..EXPLAIN_BUDGET
        };
        let out = explain(
            run(),
            r#"EVALUATE ROW("v",1+2)"#,
            &cell(0),
            None,
            None,
            budget,
        );
        assert!(out.truncated);
        let Outcome::Degraded {
            engine: Some(report),
            ..
        } = out.outcome
        else {
            panic!()
        };
        assert_eq!((report.used.queries, report.used.rows), (2, 3));
        let nodes = report.nodes.unwrap();
        let sets = &report.queries[1].result_sets;
        assert_eq!(sets.len(), 2);
        for (i, expected) in [3, 1].into_iter().enumerate() {
            let replay = nodes[i].replay.as_ref().unwrap();
            assert_eq!((replay.query, replay.result_set), (1, i));
            assert_eq!(sets[i].rows, [[Integer(expected)]]);
        }
        assert_eq!(nodes[2].refusal.as_ref().unwrap().code, "explain-budget");

        let out = why_blank(
            run(),
            r#"EVALUATE ROW("v",DIVIDE(1,1-1))"#,
            &cell(0),
            None,
            EXPLAIN_BUDGET,
        );
        let Outcome::Ok {
            engine: Some(report),
        } = out.outcome
        else {
            panic!()
        };
        let node = report.nodes.unwrap()[0].replay.clone().unwrap();
        let evidence = report.finding.unwrap().evidence.unwrap();
        assert_eq!(node.query, evidence.query);
        assert_ne!(node.result_set, evidence.result_set);
        let sets = &report.queries[node.query].result_sets;
        assert_eq!(sets[node.result_set].rows, [[dax_contract::Value::Blank]]);
        assert_eq!(sets[evidence.result_set].rows, [[Integer(0)]]);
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
        let out = finish(Runner::new(EXPLAIN_BUDGET), tree, Ok(()));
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
        let out = finish(Runner::new(EXPLAIN_BUDGET), tree, Err(d));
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
