//! Check one replay, including both complete bags when the rows need proof.
use super::*;
use Failure::*;
use dax_contract::{Budget, ResultSet};
use dax_live::{Dax, Edits, Query, Runner};

pub(super) struct Subject<'a> {
    pub analysis: Analysis,
    pub edits: Edits<'a>,
    pub model: &'a Model,
    pub edited: bool,
}

pub(super) enum Step<'a> {
    Probe(usize),
    Explain(&'a [usize], &'a [ResultSet]),
}

pub(super) enum Read {
    Complete,
    Prefix,
    // Probe publishes from the runner's last result instead of detaching it.
    Retain,
}

pub(super) type Execute<'a> =
    dyn FnMut(&mut Runner, Query<'_>, Read) -> Result<Vec<ResultSet>> + 'a;

#[derive(Debug)]
pub(super) enum Failure {
    Failed(Box<Diagnostic>),
    Comparison(Box<Diagnostic>),
    Exhausted(Box<Diagnostic>),
    Abort(Box<Diagnostic>),
}

pub(super) fn allowance(r: &Runner, budget: Budget, rows: u32) -> Option<Box<Diagnostic>> {
    let used = r.report().used;
    let message = if used.queries >= budget.queries {
        "Query budget exhausted."
    } else if budget.rows.saturating_sub(used.rows) < rows {
        "Not enough rows left for a complete replay."
    } else {
        return None;
    };
    Some(error("explain-budget", message))
}

impl Subject<'_> {
    pub fn verify(
        &self,
        r: &mut Runner,
        limits: Limits,
        cell: &Cell,
        row: usize,
        step: Step<'_>,
        execute: &mut Execute<'_>,
    ) -> std::result::Result<(usize, Vec<replay::Sample>), Failure> {
        let analysis = &self.analysis;
        let budget = limits.budget;
        let (indices, base, code) = match &step {
            Step::Probe(at) => (std::slice::from_ref(at), None, "probe-budget"),
            Step::Explain(indices, base) => (*indices, Some(*base), "explain-budget"),
        };
        let explain = base.is_some();
        let at = indices[0];
        let proof = analysis.proof(self.model, at, cell).map_err(Failed)?;
        let baseline = base.unwrap_or_else(|| &r.report().queries[0].result_sets);
        let rows: u32 = baseline.iter().map(|s| s.rows.len() as u32).sum();
        let needed = rows.saturating_mul(if proof.is_some() { 2 } else { 1 });
        let minimum = needed.saturating_add(u32::from(analysis.source(at).is_some()));
        if explain && let Some(d) = allowance(r, budget, minimum) {
            return Err(Exhausted(d));
        }
        let remaining = budget.rows.saturating_sub(r.report().used.rows);
        let limit = limits.row_limit.min(remaining.saturating_sub(needed));
        let plan = analysis.build(indices, explain, limit).map_err(Failed)?;
        let prepare = |r: &mut Runner, text: &str| {
            let dax = Dax::Query(text);
            if explain {
                Query::prepare(dax, &self.edits).map_err(Failed)
            } else {
                r.prepare(dax, &self.edits)
                    .map_err(|s| Abort(error("probe-execution", &s)))
            }
        };
        // Explain must reject a bad plan before spending a query on evidence.
        let prepared = explain.then(|| prepare(r, &plan.dax)).transpose()?;
        let evidence = if let Some(proof) = proof {
            if budget.queries.saturating_sub(r.report().used.queries) < 2 {
                let d = error(code, "Need two queries to verify iterator rows.");
                return Err(Exhausted(d));
            }
            let check = prepare(r, &proof.plan.dax)?;
            let sets = execute(r, check, Read::Complete).map_err(Abort)?;
            if r.truncated() {
                let message = "Independent replay exceeded the row budget.";
                return Err(Exhausted(error("probe-truncated", message)));
            }
            let baseline = base.unwrap_or_else(|| &r.report().queries[0].result_sets);
            let packet = proof.evidence(baseline, &sets, row).map_err(Failed)?;
            let n = rows::proof_size(packet);
            r.charge_rows(n).map_err(|s| Failed(error(code, &s)))?;
            if let Some(mut d) = allowance(r, budget, rows.saturating_add(n)) {
                if !explain {
                    d = error(code, "Insufficient budget for complete iterator rows.");
                }
                return Err(Failed(d));
            }
            Some((packet.to_owned(), n))
        } else {
            None
        };
        let query = r.report().queries.len();
        let (prepared, read) = match prepared {
            Some(q) => (q, Read::Complete),
            None => (prepare(r, &plan.dax)?, Read::Retain),
        };
        let sets = execute(r, prepared, read).map_err(Abort)?;
        if r.truncated() {
            let d = error("probe-truncated", "Replay exceeded the row budget.");
            return Err(Exhausted(d));
        }
        let queries = &r.report().queries;
        let (baseline, actual) = match base {
            Some(base) => (base, &sets),
            None => (&queries[0].result_sets[..], &queries[query].result_sets),
        };
        if actual.is_empty() {
            let d = error("probe-execution", "Replay rejected or returned a warning.");
            return Err(Failed(d));
        }
        let packet = evidence.as_ref().map(|(s, _)| s.as_str());
        let samples = plan
            .compare_with(baseline, actual, cell, row, packet)
            .map_err(Comparison)?;
        for answer in samples.iter().filter_map(|s| s.value.as_ref().ok()) {
            let count = evidence.as_ref().map_or_else(|| answer.len(), |(_, n)| *n);
            r.charge_rows(count).map_err(|s| Abort(error(code, &s)))?;
        }
        Ok((query, samples))
    }
}
