//! Reduce checked explanations to a single observation, never to a guessed cause.
use super::*;
use context::Operation;
use dax_contract::{BlankCause, Finding, FindingKind, Value};
use dax_test::{Candidate, Request};
use replay::Answer;

mod blank;
mod difference;
pub use blank::{why_blank, why_blank_at};
#[cfg(test)]
mod tests;

struct Step {
    node: ProbeNode,
    op: Operation,
    applied_filter: bool,
    children: Vec<usize>,
    sample: Option<(Slot, String, Answer)>,
}

fn binding_path(node: &ProbeNode, op: &Operation) -> Option<Vec<NodeId>> {
    let (Operation::Variable(id) | Operation::Argument(id)) = op else {
        return None;
    };
    let mut path = node.path.clone();
    *path.last_mut()? = id.clone();
    Some(path)
}

// An initializer can precede the selected subtree, and a bound argument
// follows the body. Follow only links in the same call occurrence.
pub(super) fn dependencies(a: &Analysis, selected: usize) -> HashSet<usize> {
    let mut needed = HashSet::new();
    let mut pending = vec![selected];
    while let Some(root) = pending.pop() {
        for (i, node) in a.nodes.iter().enumerate().skip(root) {
            if i != root && node.parent.is_none_or(|p| p < root) {
                break;
            }
            if needed.insert(i)
                && let Some(path) = binding_path(node, &a.operations[i])
                && let Ok(at) = a.occurrence(&path)
            {
                pending.push(at);
            }
        }
    }
    needed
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
    fn forwarded(&self, steps: &[Step]) -> Option<usize> {
        match (&self.op, self.children.as_slice()) {
            (Operation::Syntax(N::ParenthesizedExpression), [body])
            | (Operation::Function, [body, ..])
            | (Operation::Syntax(N::VariableExpression), [.., body]) => Some(*body),
            _ => {
                let path = binding_path(&self.node, &self.op)?;
                steps.iter().position(|s| s.node.path == path)
            }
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
            let at = tree.start + i;
            let op = analysis.operations[at].clone();
            steps.push(Step {
                node,
                op,
                applied_filter: analysis
                    .source(at)
                    .is_some_and(rows::Source::applied_filter),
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
        if steps[tree.focus].sample.is_none() {
            return Err(Box::new(
                steps[tree.focus].gap("No checked value at the selected root."),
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
    selected: Vec<Step>,
    warnings: Vec<Diagnostic>,
    truncated: bool,
    evidence: Option<(Slot, Value)>,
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
                operators: None,
                evidence: None,
            },
            selected: vec![],
            warnings: vec![],
            truncated: false,
            evidence: None,
        }
    }

    fn select(&mut self, tree: Tree, at: usize) {
        self.selected.push(tree.steps.into_iter().nth(at).unwrap());
        self.warnings.extend(tree.warnings);
        self.truncated |= tree.truncated;
    }
}

fn diagnose<'a>(
    target: impl Into<Execution<'a>>,
    limits: Limits,
    folder: Option<&Load>,
    work: impl FnOnce(&mut Session<'_>, &LiveModel) -> Result<Report>,
) -> CommandResult {
    if let Some(result) = execute::incomplete_edits(folder, limits.budget) {
        return result;
    }
    let mut runner = Runner::new(limits.budget);
    let mut report = match with_session(&mut runner, target, limits, folder.is_some(), work) {
        Ok(report) => report,
        Err(d) => {
            let mut d = *d;
            d.severity = Severity::Error;
            let truncated = runner.timed_out()
                || matches!(d.code.as_str(), "explain-budget" | "probe-truncated");
            let queries = execute::replay_text(&runner);
            let mut out = runner.finish(Err(d.message.clone()));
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
    if report.finding.cell.is_some() {
        let mut nodes = vec![];
        if let (Some(proof), Some((slot, value))) = (&report.finding.evidence, report.evidence) {
            let set = slot.set(data);
            set.columns.push(dax_contract::Column {
                name: proof.column.clone().unwrap(),
                node_id: None,
            });
            set.rows.push(vec![value]);
        }
        for mut step in report.selected {
            let (slot, label, value) = step.sample.unwrap();
            step.node.parent = None;
            value.publish(
                slot.set(data),
                &mut step.node,
                slot.query,
                slot.ordinal,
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

fn first_budget(budget: Budget, used: Budget) -> Budget {
    Budget {
        queries: used.queries + budget.queries.saturating_sub(used.queries) / 2,
        rows: used.rows + budget.rows.saturating_sub(used.rows) / 2,
        ..budget
    }
}

fn retain_replay_keys(cell: &mut Cell, analysis: &Analysis) {
    let visual = &analysis.visual;
    cell.row
        .retain(|name, _| visual.keys.contains(name) || visual.secondary.contains(name));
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
    let (right, folder) = match request.candidate {
        Candidate::Expression(right) => (right, None),
        Candidate::Edits(folder) => (request.left, Some(folder)),
    };
    diagnose(target, limits.into(), folder, |session, live| {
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
        if let Some(d) = allowance(session.runner, session.limits.budget, 1) {
            return Err(d);
        }
        let right = session.baseline(&b, &edits)?;
        let (contexts, selected) = match cell {
            Some(cell) => (1, Some(cell.clone())),
            None => dax_test::first_cell(&left, &right, generated).map_err(invalid)?,
        };
        let automatic_template = cell.is_none() && request.query.is_some();
        let Some(mut cell) = selected else {
            return Ok(Report::new(None, contexts, FindingKind::NoDifferenceFound));
        };
        let budget = session.limits.budget;
        let mut lhs = analyze_query(&live.model, &a, &cell)?;
        if automatic_template {
            retain_replay_keys(&mut cell, &lhs);
        }
        let candidate = folder.map_or(&live.model, |f| &f.model);
        let mut rhs = analyze_query(candidate, &b, &cell)?;
        difference::pair_filters(&mut lhs, &mut rhs, generated || request.query.is_some());
        let mut trees = vec![];
        for (analysis, base, edits, preview) in
            [(lhs, left, plain, None), (rhs, right, edits, folder)]
        {
            // Reserve half the remaining requests and rows for the second explanation.
            session.limits.budget = if trees.is_empty() {
                first_budget(budget, session.runner.report().used)
            } else {
                budget
            };
            let model = preview.map_or(&live.model, |f| &f.model);
            let mut subject = Subject {
                analysis,
                edits,
                model,
                edited: preview.is_some(),
            };
            let mut tree = Explanation::default();
            session.observe(&mut tree, &mut subject, &cell, None, Some(&base))?;
            trees.push(Tree::new(&subject.analysis, tree)?);
        }
        let right = trees.pop().unwrap();
        let left = trees.pop().unwrap();
        let mut report = Report::new(Some(cell), contexts, FindingKind::Difference);
        let (i, j) = difference::locate(&left.steps, &right.steps, &mut report.finding, [&a, &b])?;
        if report.finding.kind == FindingKind::NoDifferenceFound && generated {
            return Err(error(
                "probe-changed",
                "Checked roots did not confirm the counterexample.",
            ));
        }
        report.select(left, i);
        report.select(right, j);
        Ok(report)
    })
}
