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

// A truncated stream can already have spent the last row on a partial packet.
// Stop collecting, but keep the siblings verified before that stream.
fn packet_charge<T>(
    replay: std::result::Result<T, Failure>,
    charge: std::result::Result<(), Failure>,
) -> std::result::Result<T, Failure> {
    if !matches!(replay, Err(Exhausted(_))) {
        charge?;
    }
    replay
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
        let checked = analysis.needs_proof(at);
        let baseline = base.unwrap_or_else(|| &r.report().queries[0].result_sets);
        let rows: u32 = baseline.iter().map(|s| s.rows.len() as u32).sum();
        let copies = if checked { 2 } else { 1 };
        let needed = rows.saturating_mul(copies);
        let minimum = needed.saturating_add(if analysis.source(at).is_some() && !checked {
            rows
        } else {
            u32::from(checked)
        });
        if explain && let Some(d) = allowance(r, budget, minimum) {
            return Err(Exhausted(d));
        }
        let remaining = budget.rows.saturating_sub(r.report().used.rows);
        if remaining < minimum {
            return Err(Exhausted(error(
                code,
                "Not enough rows left for a complete replay.",
            )));
        }
        // The same packet may occur on every row, including sibling results
        // sharing a DEFINE variable. Reserve an equal share for each copy.
        let spare = remaining.saturating_sub(needed) / copies;
        let cap = spare / rows.max(1);
        let limit = if checked {
            limits.row_limit
        } else {
            limits.row_limit.min(cap)
        };
        let proof = analysis
            .proof_bounded(self.model, at, cell, spare, rows)
            .map_err(Failed)?;
        let plan = analysis
            .build_bounded(indices, explain, limit, cap)
            .map_err(Failed)?;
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
            let charge = r.charge_rows(proof.packet_rows(&sets));
            if r.truncated() {
                let message = "Independent replay exceeded the row budget.";
                return Err(Exhausted(error("probe-truncated", message)));
            }
            charge.map_err(|s| Failed(error(code, &s)))?;
            let baseline = base.unwrap_or_else(|| &r.report().queries[0].result_sets);
            let packet = proof.evidence(baseline, &sets, row).map_err(|mut d| {
                if d.code == "probe-row-limit" {
                    d.code = code.into();
                }
                Failed(d)
            })?;
            let n = rows::proof_size(packet);
            if let Some(mut d) = allowance(r, budget, rows.saturating_add(n)) {
                if !explain {
                    d = error(code, "Insufficient budget for complete iterator rows.");
                }
                return Err(Failed(d));
            }
            Some(packet.to_owned())
        } else {
            None
        };
        let query = r.report().queries.len();
        let (prepared, read) = match prepared {
            Some(q) => (q, Read::Complete),
            None => (prepare(r, &plan.dax)?, Read::Retain),
        };
        let sets = execute(r, prepared, read).map_err(Abort)?;
        let queries = &r.report().queries;
        let (baseline, actual) = match base {
            Some(base) => (base, &sets),
            None => (&queries[0].result_sets[..], &queries[query].result_sets),
        };
        let count = plan.packet_rows(actual);
        let samples = if r.truncated() {
            Err(Exhausted(error(
                "probe-truncated",
                "Replay exceeded the row budget.",
            )))
        } else if actual.is_empty() {
            let d = error("probe-execution", "Replay rejected or returned a warning.");
            Err(Failed(d))
        } else {
            plan.compare_with(baseline, actual, cell, row, evidence.as_deref())
                .map_err(Comparison)
        };
        let charge = r.charge_rows(count).map_err(|s| Abort(error(code, &s)));
        Ok((query, packet_charge(samples, charge)?))
    }
}

#[test]
fn truncated_replay_with_retained_rows_still_stops_as_exhausted() {
    let mut runner = Runner::new(Budget {
        rows: 1,
        ..EXPLAIN_BUDGET
    });
    runner.charge_rows(1).unwrap();
    let charge = runner
        .charge_rows(1)
        .map_err(|s| Abort(error("explain-budget", &s)));
    let truncated = Err::<(), _>(Exhausted(error("probe-truncated", "Replay truncated.")));
    assert!(
        matches!(packet_charge(truncated, charge), Err(Exhausted(d)) if d.code == "probe-truncated")
    );
}
