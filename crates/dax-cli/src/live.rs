//! Both front ends decode their inputs before crossing this boundary. In
//! particular, MCP strings can never select CLI flags, paths or stdin.
use crate::load;
use dax_contract::{Budget, Cell, CommandResult, NodeId, Outcome};
use dax_live::{Dax, Execution, Runner};
use dax_semantics::Input;
use std::path::Path;

#[derive(Default)]
pub struct Limits {
    pub queries: Option<u32>,
    pub rows: Option<u32>,
    pub timeout: Option<u32>,
    pub row_limit: Option<u32>,
}

impl Limits {
    fn apply(self, defaults: Budget) -> Result<dax_debug::Limits, String> {
        let mut limits = dax_debug::Limits::from(Budget {
            queries: self.queries.unwrap_or(defaults.queries),
            rows: self.rows.unwrap_or(defaults.rows),
            time_ms: self.timeout.unwrap_or(defaults.time_ms),
        });
        if let Some(n) = self.row_limit {
            if !(1..=1000).contains(&n) {
                return Err("Expected row limit from 1 to 1000.".into());
            }
            limits.row_limit = n;
        }
        Ok(limits)
    }
}

pub struct Pair<'a> {
    pub left: &'a str,
    pub right: Option<&'a str>,
    pub columns: Vec<&'a str>,
    pub filters: Vec<&'a str>,
    pub query: Option<&'a str>,
}

impl<'a> Pair<'a> {
    fn request(
        self,
        edits: Option<&'a dax_model::Load>,
        tolerance: Option<f64>,
    ) -> Result<dax_test::Request<'a>, String> {
        let candidate = match (self.right, edits) {
            (Some(text), None) => dax_test::Candidate::Expression(text),
            (None, Some(folder)) => dax_test::Candidate::Edits(folder),
            _ => return Err("Supply either right or edits, not both.".into()),
        };
        Ok(dax_test::Request {
            left: self.left,
            candidate,
            columns: self.columns,
            filters: self.filters,
            query: self.query,
            tolerance: tolerance.unwrap_or(dax_test::DEFAULT_TOLERANCE),
        })
    }
}

pub enum Operation<'a> {
    Check(Input<'a>),
    Run(Dax<'a>),
    Test {
        suite: &'a str,
        selected: &'a [String],
    },
    Equiv {
        pair: Pair<'a>,
        tolerance: Option<f64>,
    },
    Diverge {
        pair: Pair<'a>,
        cell: Option<Cell>,
    },
    Probe {
        query: &'a str,
        cell: Cell,
        path: Option<Vec<NodeId>>,
    },
    Explain {
        query: &'a str,
        cell: Cell,
        path: Option<Vec<NodeId>>,
    },
    WhyBlank {
        query: &'a str,
        cell: Cell,
    },
}

impl Operation<'_> {
    pub fn execute(
        self,
        target: Execution<'_>,
        folder: Option<&Path>,
        limits: Limits,
    ) -> Result<CommandResult, String> {
        let limits = limits.apply(match self {
            Self::Check(_) | Self::Run(_) => dax_live::DEFAULT_BUDGET,
            Self::Equiv { .. } | Self::Test { .. } => dax_test::DEFAULT_BUDGET,
            Self::Probe { .. } => dax_debug::DEFAULT_BUDGET,
            _ => dax_debug::EXPLAIN_BUDGET,
        })?;
        if let Self::Probe {
            path: Some(path), ..
        }
        | Self::Explain {
            path: Some(path), ..
        } = &self
            && path.is_empty()
        {
            return Err("Expected a nonempty node path.".into());
        }
        let edits = folder.map(load).transpose()?;
        let edits = edits.as_ref();
        Ok(match self {
            Self::Check(input) => check(target, input, limits.budget),
            Self::Run(input) => dax_live::run(target, input, edits, limits.budget),
            Self::Test { suite, selected } => {
                dax_test::suite::Suite::run_existing(suite, selected, target, edits, limits.budget)?
            }
            Self::Equiv { pair, tolerance } => {
                dax_test::equiv(target, &pair.request(edits, tolerance)?, limits.budget)
            }
            Self::Diverge { pair, cell } => {
                dax_debug::diverge(target, &pair.request(edits, None)?, cell.as_ref(), limits)
            }
            Self::Probe { query, cell, path } => {
                dax_debug::probe(target, query, &cell, path.as_deref(), edits, limits)
            }
            Self::Explain { query, cell, path } => {
                dax_debug::explain(target, query, &cell, path.as_deref(), edits, limits)
            }
            Self::WhyBlank { query, cell } => {
                dax_debug::why_blank(target, query, &cell, edits, limits)
            }
        })
    }
}

fn check(target: Execution<'_>, input: Input<'_>, budget: Budget) -> CommandResult {
    let mut runner = Runner::new(budget);
    match runner.load(target) {
        Ok(live) => check_loaded(runner, live, input),
        Err(reason) => runner.finish(Err(reason)),
    }
}

fn check_loaded(runner: Runner, live: dax_live::LiveModel, input: Input<'_>) -> CommandResult {
    // Closing the session and checking local DAX can each outlast the deadline.
    if let Err(reason) = runner.remaining() {
        return runner.finish(Err(reason));
    }
    let visible_only = live.visible_only();
    if visible_only && matches!(input, Input::Model) {
        return runner.finish(Err("Checking the deployed model requires Write permission to read measure expressions and other definitions.".into()));
    }
    let loaded = dax_model::Load {
        model: live.model,
        diagnostics: Vec::new(),
    };
    let mut result = dax_semantics::check_with_visibility(&loaded, input, visible_only);
    if let Err(reason) = runner.remaining() {
        return runner.finish(Err(reason));
    }
    if let Some(note) = dax_live::availability_note(&live.unavailable) {
        add_check_note(&mut result, note);
    }
    let status = match &result.outcome {
        Outcome::Refused { reason, .. } => Err(reason.clone()),
        _ => Ok(()),
    };
    let metadata = runner.finish(status);
    if let Outcome::Degraded { reason, .. } = &metadata.outcome {
        add_check_note(&mut result, reason.clone());
    }
    match (&mut result.outcome, metadata.outcome) {
        (
            Outcome::Ok { engine } | Outcome::Degraded { engine, .. },
            Outcome::Ok { engine: usage } | Outcome::Degraded { engine: usage, .. },
        ) => *engine = usage,
        (_, outcome) => result.outcome = outcome,
    }
    result
}

fn add_check_note(result: &mut CommandResult, note: String) {
    match &mut result.outcome {
        Outcome::Ok { .. } => {
            result.outcome = Outcome::Degraded {
                reason: note,
                engine: None,
            }
        }
        Outcome::Degraded { reason, .. } | Outcome::Refused { reason, .. } => {
            reason.push(' ');
            reason.push_str(&note);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_names_are_evidence_but_missing_names_are_not_errors() {
        let check = |input| {
            let mut model = dax_model::load_tmdl([("T.tmdl", "table T\n\tmeasure M = 1\n")]).model;
            model.tables[0].measures[0].expression = None;
            check_loaded(
                Runner::new(dax_live::DEFAULT_BUDGET),
                dax_live::LiveModel {
                    model,
                    unavailable: vec!["TMSCHEMA_MODEL"],
                },
                input,
            )
        };
        let known = check(Input::Query("EVALUATE { [M] }"));
        assert!(
            matches!(known.outcome, Outcome::Degraded { reason, .. } if reason.contains("measure expressions"))
        );
        assert!(known.diagnostics.is_empty());
        for text in [
            "EVALUATE { [Hidden] }",
            "EVALUATE 'Missing'",
            "EVALUATE { Lab.Twice(2) }",
        ] {
            let result = check(Input::Query(text));
            assert!(matches!(result.outcome, Outcome::Degraded { .. }));
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.severity == dax_contract::Severity::Warning
                        && d.message.contains("hidden")
                        && d.fix.is_none())
            );
        }
        let wrong = check(Input::Query("EVALUATE [M]"));
        assert!(matches!(wrong.outcome, Outcome::Refused { .. }));
        assert_eq!(wrong.diagnostics[0].code, "evaluate-table");
        assert!(
            matches!(check(Input::Model).outcome, Outcome::Refused { reason, .. } if reason.contains("Write"))
        );
    }

    #[test]
    fn expired_metadata_budget_refuses_instead_of_checking_dax() {
        let runner = Runner::new(Budget {
            time_ms: 0,
            ..dax_live::DEFAULT_BUDGET
        });
        let live = dax_live::LiveModel {
            model: Default::default(),
            unavailable: vec![],
        };
        let result = check_loaded(runner, live, Input::Expression("[Missing]"));
        assert!(
            matches!(result.outcome, Outcome::Refused { reason, engine: Some(usage) }
                        if reason.contains("time budget exhausted") && usage.used.queries == 0)
        );
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn live_usage_preserves_metadata_notes_and_dax_errors() {
        let check = |text| {
            let live = dax_live::LiveModel {
                model: Default::default(),
                unavailable: vec!["TMSCHEMA_FUNCTIONS"],
            };
            check_loaded(
                Runner::new(dax_live::DEFAULT_BUDGET),
                live,
                Input::Expression(text),
            )
        };
        assert!(
            matches!(check("1").outcome, Outcome::Degraded { reason, engine: Some(report) }
                        if reason.contains("TMSCHEMA_FUNCTIONS") && report.queries.is_empty())
        );
        let result = check("[Missing]");
        assert!(
            matches!(result.outcome, Outcome::Refused { reason, engine: Some(_) }
                        if reason.contains("TMSCHEMA_FUNCTIONS"))
        );
        assert_eq!(result.diagnostics[0].code, "unknown-member");
    }
}
