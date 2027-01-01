//! Both front ends decode their inputs before crossing this boundary. In
//! particular, MCP query text can never select CLI flags, paths or stdin.
use crate::execution_model;
use dax_contract::{Budget, Cell, CommandResult, NodeId, Outcome};
use dax_live::{Dax, Execution, Parameters, Runner};
use dax_semantics::{Coverage, Input};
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

pub enum Check<'a> {
    One(Input<'a>),
    Files(&'a [(String, String)]),
}

pub enum Operation<'a> {
    Check(Check<'a>, &'a Parameters, bool),
    Run(Dax<'a>),
    Test(dax_test::suite::Catalog),
    Equiv {
        pair: Pair<'a>,
        tolerance: Option<f64>,
    },
    Queries(dax_test::queries::Request<'a>),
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
        path: Option<Vec<NodeId>>,
    },
}

impl Operation<'_> {
    pub fn defaults(&self) -> Budget {
        match self {
            Self::Check(..) | Self::Run(_) => dax_live::DEFAULT_BUDGET,
            Self::Equiv { .. } | Self::Test(_) | Self::Queries(_) => dax_test::DEFAULT_BUDGET,
            Self::Probe { .. } => dax_debug::DEFAULT_BUDGET,
            _ => dax_debug::EXPLAIN_BUDGET,
        }
    }

    pub fn execute(
        self,
        target: Execution<'_>,
        folder: Option<&Path>,
        limits: Limits,
    ) -> Result<CommandResult, String> {
        let limits = limits.apply(self.defaults())?;
        if let Self::Probe {
            path: Some(path), ..
        }
        | Self::Explain {
            path: Some(path), ..
        }
        | Self::WhyBlank {
            path: Some(path), ..
        } = &self
            && path.is_empty()
        {
            return Err("Expected a nonempty node path.".into());
        }
        if let Self::Probe { query, .. }
        | Self::Explain { query, .. }
        | Self::WhyBlank { query, .. } = &self
        {
            let mut runner = Runner::new(limits.budget);
            if let Err(reason) = runner.validate_parameters(Dax::Query(query), target.parameters())
            {
                return Ok(runner.finish(Err(reason)));
            }
        }
        let edits = folder.map(execution_model).transpose()?;
        let edits = edits.as_ref();
        Ok(match self {
            Self::Check(input, parameters, strict) => {
                check(target, input, limits.budget, parameters, strict)
            }
            Self::Run(input) => dax_live::run(target, input, edits, limits.budget),
            Self::Test(suite) => suite
                .with_profiling(dax_profile::test_case, false)
                .run_existing(&[], target, edits, limits.budget)?,
            Self::Equiv { pair, tolerance } => {
                dax_test::equiv(target, &pair.request(edits, tolerance)?, limits.budget)
            }
            Self::Queries(request) => dax_test::queries::equiv(target, &request, limits.budget),
            Self::Diverge { pair, cell } => {
                dax_debug::diverge(target, &pair.request(edits, None)?, cell.as_ref(), limits)
            }
            Self::Probe { query, cell, path } => {
                dax_debug::probe(target, query, &cell, path.as_deref(), edits, limits)
            }
            Self::Explain { query, cell, path } => {
                dax_debug::explain(target, query, &cell, path.as_deref(), edits, limits)
            }
            Self::WhyBlank { query, cell, path } => {
                dax_debug::why_blank_at(target, query, &cell, path.as_deref(), edits, limits)
            }
        })
    }
}

fn check(
    target: Execution<'_>,
    input: Check<'_>,
    budget: Budget,
    parameters: &Parameters,
    strict: bool,
) -> CommandResult {
    let mut runner = Runner::new(budget);
    match runner.load(target) {
        Ok(live) => check_loaded(runner, live, input, parameters, strict),
        Err(reason) => runner.finish(Err(reason)),
    }
}

pub fn check_input(
    load: &dax_model::Load,
    input: Check<'_>,
    coverage: Coverage,
    parameters: &Parameters,
) -> CommandResult {
    let check = |input| dax_semantics::check_with_coverage(load, input, coverage);
    let (result, errors) = match input {
        Check::One(Input::Model) if !parameters.is_empty() => {
            return crate::refused("Parameters require query or expression input.".into());
        }
        Check::One(Input::Model) => return check(Input::Model),
        Check::One(Input::Expression(text)) => (
            check(Input::Expression(text)),
            parameters.diagnostics(Dax::Expression(text)),
        ),
        Check::One(Input::Query(text)) => (
            check(Input::Query(text)),
            parameters.diagnostics(Dax::Query(text)),
        ),
        Check::Files(files) => {
            let mut combined = None::<CommandResult>;
            for (path, text) in files {
                let mut result = check(Input::Query(text));
                if load.has_errors() {
                    if let Some(counts) = &mut result.coverage {
                        counts.skipped.insert("queries".into(), files.len());
                    }
                    return result;
                }
                result.diagnostics.retain_mut(|d| {
                    if d.span.source == dax_contract::Source::Dax {
                        d.span.source = dax_contract::Source::DaxFile { path: path.clone() };
                        true
                    } else {
                        combined.is_none()
                    }
                });
                merge_check(&mut combined, result);
            }
            let errors = parameters.check_inputs(
                files
                    .iter()
                    .map(|(path, text)| (Some(path.as_str()), Dax::Query(text))),
            );
            (combined.expect("nonempty query file list"), errors)
        }
    };
    with_parameter_errors(result, errors)
}

pub fn merge_check(combined: &mut Option<CommandResult>, result: CommandResult) {
    if let Some(all) = combined {
        if let Some(counts) = result.coverage {
            let total = all.coverage.get_or_insert_default();
            total.external_references += counts.external_references;
            for (totals, incoming) in [
                (&mut total.checked, counts.checked),
                (&mut total.skipped, counts.skipped),
                (&mut total.partial, counts.partial),
            ] {
                for (kind, count) in incoming {
                    *totals.entry(kind).or_default() += count;
                }
            }
        }
        all.truncated |= result.truncated;
        all.diagnostics.extend(result.diagnostics);
        if result.outcome.exit_code() > all.outcome.exit_code() {
            all.outcome = result.outcome;
        }
    } else {
        *combined = Some(result);
    }
}

pub fn with_parameter_errors(
    mut result: CommandResult,
    errors: Vec<dax_contract::Diagnostic>,
) -> CommandResult {
    if !errors.is_empty() {
        result.diagnostics.extend(errors);
        result.outcome = Outcome::Refused {
            reason: "DAX check found errors.".into(),
            engine: None,
        };
    }
    result
}

fn check_loaded(
    runner: Runner,
    live: dax_live::LiveModel,
    input: Check<'_>,
    parameters: &Parameters,
    strict: bool,
) -> CommandResult {
    // Closing the session and checking local DAX can each outlast the deadline.
    if let Err(reason) = runner.remaining() {
        return runner.finish(Err(reason));
    }
    let visible_only = live.visible_only();
    if visible_only && matches!(input, Check::One(Input::Model)) {
        return runner.finish(Err("Checking the deployed model requires Write permission to read measure expressions and other definitions.".into()));
    }
    let coverage = if visible_only {
        Coverage::Visible
    } else if !live.functions_available() {
        Coverage::NoFunctions
    } else {
        Coverage::model(strict)
    };
    let loaded = dax_model::Load {
        model: live.model,
        diagnostics: Vec::new(),
    };
    let mut result = check_input(&loaded, input, coverage, parameters);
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

pub(crate) fn add_check_note(result: &mut CommandResult, note: String) {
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
    fn preview_reissues_callers_after_only_the_sibling_recipe_changes() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("definition");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("T.tmdl"),
            "table T\n\tmeasure Sales = 1\n\tmeasure Gap = [Sales] - [Sales PY]\n",
        )
        .unwrap();
        let recipe = root.path().join("measure-families.json");
        let original = r#"{"families":[{"name":"annual","bases":["Sales"],"variants":[{"suffix":"PY","expression":"${base}"}]}]}"#;
        std::fs::write(&recipe, original).unwrap();
        let live = dax_live::LiveModel {
            model: execution_model(&folder).unwrap().model,
            unavailable: vec![],
        };
        std::fs::write(recipe, original.replace("${base}", "${base} + 1")).unwrap();
        let candidate = execution_model(&folder).unwrap();
        let edits = dax_live::Edits::between(&live, &candidate).unwrap();
        let mut names = edits.measures().collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, [("T", "Gap"), ("T", "Sales PY")]);
    }

    #[test]
    fn parameters_remain_required_when_only_visible_names_are_known() {
        let files = [(
            "page.dax".to_owned(),
            "EVALUATE { @p + [Hidden] }".to_owned(),
        )];
        let result = check_loaded(
            Runner::new(dax_live::DEFAULT_BUDGET),
            dax_live::LiveModel {
                model: Default::default(),
                unavailable: vec!["TMSCHEMA_MODEL"],
            },
            Check::Files(&files),
            &Parameters::default(),
            false,
        );
        assert_eq!(result.outcome.exit_code(), 2);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "missing-parameter"
                    && d.severity == dax_contract::Severity::Error)
        );
        assert!(
            result.diagnostics.iter().any(
                |d| d.code == "unknown-member" && d.severity == dax_contract::Severity::Warning
            )
        );
    }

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
                Check::One(input),
                &Parameters::default(),
                true,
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
        let result = check_loaded(
            runner,
            live,
            Check::One(Input::Expression("[Missing]")),
            &Parameters::default(),
            false,
        );
        assert!(
            matches!(result.outcome, Outcome::Refused { reason, engine: Some(usage) }
                        if reason.contains("time budget exhausted") && usage.used.queries == 0)
        );
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn live_definitions_check_function_signatures_and_keep_counts() {
        let check = |text| {
            let model = dax_model::load_tmdl([("f", "function 'Local.F' = (a) => a\n")]).model;
            check_loaded(
                Runner::new(dax_live::DEFAULT_BUDGET),
                dax_live::LiveModel {
                    model,
                    unavailable: vec![],
                },
                Check::One(Input::Expression(text)),
                &Parameters::default(),
                false,
            )
        };
        for (text, code) in [
            ("Local.F()", "argument-count"),
            ("Local.Gone(1)", "unknown-function"),
        ] {
            let result = check(text);
            assert_eq!(result.outcome.exit_code(), 2);
            assert_eq!(result.diagnostics[0].code, code);
        }
        let result = check("Local.F(1)");
        assert_eq!(result.outcome.exit_code(), 0);
        assert_eq!(result.coverage.unwrap().checked["expressions"], 1);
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
                Check::One(Input::Expression(text)),
                &Parameters::default(),
                true,
            )
        };
        assert!(
            matches!(check("1").outcome, Outcome::Degraded { reason, engine: Some(report) }
                        if reason.contains("TMSCHEMA_FUNCTIONS") && report.queries.is_empty())
        );
        let unknown = check("Local.Gone(1)");
        assert_eq!(unknown.outcome.exit_code(), 1);
        assert!(unknown.diagnostics[0].message.contains("Not checked"));
        let result = check("[Missing]");
        assert!(
            matches!(result.outcome, Outcome::Refused { reason, engine: Some(_) }
                        if reason.contains("TMSCHEMA_FUNCTIONS"))
        );
        assert_eq!(result.diagnostics[0].code, "unknown-member");
    }
}
