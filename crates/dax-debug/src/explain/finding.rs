//! Reduce checked explanations to a single observation, never to a guessed cause.
use super::*;
use context::Operation;
use dax_contract::{BlankCause, Finding, FindingKind, Value};
use dax_live::LiveModel;
use dax_test::{Candidate, Request};
use replay::Answer;

mod blank;
mod difference;
pub use blank::why_blank;
#[cfg(test)]
mod tests;

struct Step {
    node: ProbeNode,
    op: Operation,
    applied_filter: bool,
    children: Vec<usize>,
    sample: Option<(usize, String, Answer)>,
}

impl Step {
    fn value(&self) -> Option<&Answer> {
        self.sample.as_ref().map(|(_, _, v)| v)
    }

    fn skipped(&self) -> bool {
        self.node
            .refusal
            .as_ref()
            .is_some_and(|d| d.code == "probe-unreached")
    }

    // Declaration order isn't data flow. Resolve a use only within the
    // same measure occurrence, even if a sibling has identical source.
    fn forwarded(&self, steps: &[Step], at: usize) -> Option<usize> {
        match (&self.op, self.children.as_slice()) {
            (Operation::Syntax(N::ParenthesizedExpression), [body])
            | (Operation::Syntax(N::VariableExpression), [.., body]) => Some(*body),
            (Operation::Variable(id), _) => (0..at).rev().find(|&i| {
                let path = &steps[i].node.path;
                path.last() == Some(id)
                    && path[..path.len() - 1] == self.node.path[..self.node.path.len() - 1]
            }),
            _ => None,
        }
    }

    fn gap(&self, message: &str) -> Diagnostic {
        let mut d = self
            .node
            .refusal
            .clone()
            .unwrap_or_else(|| *error("debug-unmatched", message));
        d.span = self.node.span.clone();
        d.severity = Severity::Warning;
        d
    }
}

struct Tree {
    steps: Vec<Step>,
    truncated: bool,
    warnings: Vec<Diagnostic>,
}

impl Tree {
    fn new(analysis: &Analysis, mut tree: Explanation) -> Result<Self> {
        let mut steps = Vec::<Step>::new();
        for (i, node) in tree.nodes.into_iter().enumerate() {
            if let Some(parent) = node.parent {
                steps[parent].children.push(i);
            }
            let op = analysis
                .operations
                .get(node.path.last().unwrap())
                .cloned()
                .unwrap_or(Operation::Item);
            steps.push(Step {
                node,
                op,
                applied_filter: analysis.source(i).is_some_and(rows::Source::applied_filter),
                children: vec![],
                sample: None,
            });
        }
        let mut truncated = tree.stop.is_some();
        for (i, query, label, value) in tree.values {
            truncated |= matches!(&value, Answer::Rows(_, info, _) if info.truncated);
            steps[i].sample = Some((query, label, value));
        }
        if let Some(stop) = tree.stop {
            for s in &mut steps {
                if s.sample.is_none() && s.node.refusal.is_none() {
                    refuse(&mut s.node, stop.clone());
                }
            }
            tree.fallback.push(stop);
        }
        if steps[0].sample.is_none() {
            return Err(Box::new(
                steps[0].gap("No checked value at the selected root."),
            ));
        }
        if tree.unclassified {
            tree.fallback
                .push(*error("probe-unclassified", UNCLASSIFIED));
        }
        Ok(Self {
            steps,
            truncated,
            warnings: tree.fallback,
        })
    }
}

struct Report {
    finding: Finding,
    selected: Vec<(Step, usize)>,
    warnings: Vec<Diagnostic>,
    truncated: bool,
    evidence: Option<Value>,
}

impl Report {
    fn new(cell: Option<Cell>, contexts: usize, kind: FindingKind) -> Self {
        Self {
            finding: Finding {
                cell,
                kind,
                contexts,
                cause: None,
                gap: None,
                iteration: None,
                keep_filters: None,
                evidence: None,
            },
            selected: vec![],
            warnings: vec![],
            truncated: false,
            evidence: None,
        }
    }

    fn select(&mut self, tree: Tree, at: usize, count: usize) {
        self.selected
            .push((tree.steps.into_iter().nth(at).unwrap(), count));
        self.warnings.extend(tree.warnings);
        self.truncated |= tree.truncated;
    }
}

fn diagnose<'a>(
    target: impl Into<Execution<'a>>,
    limits: Limits,
    work: impl FnOnce(&mut Session<'_>, &LiveModel) -> Result<Report>,
) -> CommandResult {
    let mut runner = Runner::new(limits.budget);
    let mut failure = None;
    let result = runner.with_catalog(target, |r, c, catalog| {
        let (before, live) = r.snapshot_and_load(c, catalog)?;
        let mut session = Session {
            runner: r,
            connection: c,
            before,
            limits,
        };
        work(&mut session, &live)
            .and_then(|report| {
                session.verify()?;
                Ok(report)
            })
            .map_err(|d| {
                let message = d.message.clone();
                failure = Some(*d);
                message
            })
    });
    let mut report = match result {
        Ok(report) => report,
        Err(reason) => {
            let mut d = failure.unwrap_or_else(|| *error("probe-metadata", &reason));
            d.severity = Severity::Error;
            let truncated = runner.timed_out()
                || matches!(d.code.as_str(), "explain-budget" | "probe-truncated");
            let queries = runner
                .report()
                .queries
                .iter()
                .map(|q| ReplayText { dax: q.dax.clone() })
                .collect();
            let mut out = runner.finish(Err(reason));
            if let Outcome::Refused {
                engine: Some(usage),
                ..
            } = &mut out.outcome
            {
                usage.queries = Some(queries);
            }
            out.truncated |= truncated;
            out.diagnostics.push(d);
            return out;
        }
    };
    let mut out = runner.finish(Ok(()));
    out.truncated |= report.truncated;
    let mut reasons = vec![];
    if let Some(gap) = &report.finding.gap {
        reasons.push(format!(
            "The origin could be in an unchecked step. {}",
            gap.message
        ));
    }
    for mut d in report.warnings.drain(..) {
        d.severity = Severity::Warning;
        if !reasons.contains(&d.message) {
            reasons.push(d.message.clone());
            out.diagnostics.push(d);
        }
    }
    let mut engine = match out.outcome {
        Outcome::Ok { engine } => engine,
        Outcome::Degraded { reason, engine } => {
            reasons.push(reason);
            engine
        }
        Outcome::Refused { .. } => unreachable!(),
    };
    let data = engine.as_mut().unwrap();
    if let Some(cell) = &report.finding.cell {
        let ordinal = cell.result_set as usize;
        let mut nodes = vec![];
        if let (Some(proof), Some(value)) = (&report.finding.evidence, report.evidence) {
            let set = replay_set(data, proof.query, report.selected[0].1, proof.result_set);
            set.columns.push(dax_contract::Column {
                name: proof.column.clone().unwrap(),
                node_id: None,
            });
            set.rows.push(vec![value]);
        }
        for (mut step, count) in report.selected {
            let (query, label, value) = step.sample.unwrap();
            step.node.parent = None;
            value.publish(
                replay_set(data, query, count, ordinal),
                &mut step.node,
                query,
                ordinal,
                label,
            );
            nodes.push(step.node);
        }
        data.nodes = Some(nodes);
    }
    data.finding = Some(Box::new(report.finding));
    out.outcome = if reasons.is_empty() {
        Outcome::Ok { engine }
    } else {
        Outcome::Degraded {
            reason: reasons.join(" "),
            engine,
        }
    };
    out
}

/// With an explicit cell, compare original queries (or an equiv template).
/// Otherwise search generated contexts or a template's `[value]` rows.
/// Comparisons are exact; the equivalence tolerance does not apply.
pub fn diverge<'a>(
    target: impl Into<Execution<'a>>,
    request: &Request<'_>,
    cell: Option<&Cell>,
    limits: impl Into<Limits>,
) -> CommandResult {
    diagnose(target, limits.into(), |session, live| {
        let (right, folder) = match request.candidate {
            Candidate::Expression(right) => (right, None),
            Candidate::Edits(folder) => (request.left, Some(folder)),
        };
        let edits = execute::preview(live, folder)?;
        let invalid = |s: String| error("diverge-input", &s);
        let generated = cell.is_none() && request.query.is_none();
        if !generated && !(request.filters.is_empty() && request.columns.is_empty()) {
            return Err(invalid(
                "Use --column and --filter only with generated contexts.".into(),
            ));
        }
        let plain = Edits::default();
        if generated || request.query.is_some() {
            for text in [request.left, right]
                .into_iter()
                .chain(request.filters.iter().copied())
            {
                Query::prepare(Dax::Expression(text), &plain)?;
            }
        }
        let [a, b] = if let Some(template) = request.query {
            [
                dax_test::substitute(template, request.left).map_err(invalid)?,
                dax_test::substitute(template, right).map_err(invalid)?,
            ]
        } else if generated {
            dax_test::debug_pair(live, request).map_err(invalid)?
        } else {
            [request.left.to_owned(), right.to_owned()]
        };
        if session.limits.budget.queries < 2 {
            return Err(error("explain-budget", "Need both original queries."));
        }
        let left = session.baseline(&a, &plain)?;
        if let Some(d) = allowance(session.runner.report(), session.limits.budget, 1) {
            return Err(d);
        }
        let right = session.baseline(&b, &edits)?;
        let (contexts, selected) = match cell {
            Some(cell) => (1, Some(cell.clone())),
            None => dax_test::first_cell(&left, &right, generated).map_err(invalid)?,
        };
        let Some(cell) = selected else {
            return Ok(Report::new(None, contexts, FindingKind::NoDifferenceFound));
        };
        let budget = session.limits.budget;
        let mut lhs = analyze_query(&live.model, &a, &cell)?;
        let candidate = folder.map_or(&live.model, |f| &f.model);
        let mut rhs = analyze_query(candidate, &b, &cell)?;
        difference::pair_filters(&mut lhs, &mut rhs, generated || request.query.is_some());
        let mut trees = vec![];
        for (analysis, base, edits, preview) in
            [(lhs, left, plain, None), (rhs, right, edits, folder)]
        {
            // Reserve half the remaining requests for the second explanation.
            let used = session.runner.report().used;
            session.limits.budget = budget;
            if trees.is_empty() {
                session.limits.budget.queries = used.queries + (budget.queries - used.queries) / 2;
            }
            let model = preview.map_or(&live.model, |f| &f.model);
            let mut subject = Subject {
                analysis,
                edits,
                model,
                edited: preview.is_some(),
            };
            let mut tree = Explanation::default();
            session.observe(&mut tree, &mut subject, &cell, None, Some(&base))?;
            trees.push((
                Tree::new(&subject.analysis, tree)?,
                subject.analysis.visual.count,
            ));
        }
        let (right, right_count) = trees.pop().unwrap();
        let (left, left_count) = trees.pop().unwrap();
        let mut report = Report::new(Some(cell), contexts, FindingKind::Difference);
        let (i, j) = difference::locate(&left.steps, &right.steps, &mut report.finding, [&a, &b])?;
        if report.finding.kind == FindingKind::NoDifferenceFound && generated {
            return Err(error(
                "probe-changed",
                "Checked roots did not confirm the counterexample.",
            ));
        }
        report.select(left, i, left_count);
        report.select(right, j, right_count);
        Ok(report)
    })
}
