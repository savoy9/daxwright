use super::{
    Baseline, Case, Catalog, Config, Expect, Fixtures, Performance, ProfileError, Profiler,
    Provider, Reply, Suite, helper, performance, test_result, validate_rows,
};
use dax_contract::{
    Budget, CommandResult, Identity, Outcome, QueryResult, ScalarType, TestKind, TestReport,
    TestSource, TestVerdict, Usage, Value,
};
use dax_live::{
    Cancellation, Dax, Edits, Execution, LiveModel, Parameters, Runner, Sessions, TypedResult,
};
use dax_model::Load;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const CHANGED: &str = "The model changed during the test run. Run the suite again.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    identity: Option<Identity>,
    cases: Vec<Recording>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    id: String,
    kind: TestKind,
    query: String,
    #[serde(default, skip_serializing_if = "Parameters::is_empty")]
    parameters: Parameters,
    types: Vec<ScalarType>,
    replay: QueryResult,
}

pub enum Mode {
    Test,
    Record,
    Compare(Snapshot),
}

pub struct Run<'a> {
    pub config: &'a Config,
    pub folder: &'a std::path::Path,
    pub base: &'a Load,
    pub cancellation: Cancellation,
    pub fixtures: Option<&'a Fixtures>,
    pub edits: Option<&'a Load>,
    pub identity: Identity,
    pub budget: Budget,
    pub mode: Mode,
}

pub(super) struct Live<'a, 'b> {
    pub(super) runner: &'a mut Runner,
    pub(super) sessions: &'a mut Sessions,
    version: Option<&'a mut dax_live::Replays>,
    edits: Edits<'b>,
}

fn comparison_model<'a>(base: &'a Load, edits: Option<&'a Load>) -> Option<&'a Load> {
    edits.or(base.model.has_measure_families.then_some(base))
}

#[test]
fn removing_the_last_base_still_checks_for_stale_deployed_measures() {
    let source = dax_model::load_tmdl([(
        "T.tmdl",
        "table T\n\tmeasure Sales = 1\n\tmeasure Gap = [Sales] - [Sales PY]\n",
    )]);
    assert!(comparison_model(&source, None).is_none());
    let compose = |bases: &str| {
        dax_semantics::families::compose(
        source.clone(), "measure-families.json",
        &r#"{"families":[{"name":"annual","bases":[],"variants":[{"suffix":"PY","expression":"${base}"}]}]}"#.replace("[]", bases),
    )
    };
    let live = LiveModel {
        model: compose(r#"["Sales"]"#).model,
        unavailable: vec![],
    };
    let empty = compose("[]");
    assert!(!empty.has_errors());
    let candidate = comparison_model(&empty, None).unwrap();
    assert!(Edits::between(&live, candidate).is_err());
}

#[test]
fn a_wrong_expected_value_fails_the_run_and_retains_the_case_id() {
    struct One(dax_contract::ResultSet);
    impl Provider for One {
        fn query(&mut self, _: &str, _: &Parameters) -> Result<Reply<'_>, String> {
            Ok(Reply::Rows(&self.0, vec![ScalarType::Integer]))
        }
    }
    let mut provider = One(dax_contract::ResultSet {
        columns: vec![dax_contract::Column {
            name: "[value]".into(),
            node_id: None,
        }],
        rows: vec![vec![Value::Integer(1)]],
    });
    let load = dax_model::load_tmdl([("T.tmdl", "table T\n\tmeasure M = 1\n")]);
    let suite = Suite::parse(r#"{"cases":[{"id":"wrong","kind":"dev model","input":{"measure":{"name":"[M]"}},"expect":{"value":{"kind":"integer","value":"2"}}}]}"#, &load, &[]).unwrap();
    let mut report = suite.checked(&load, None);
    suite
        .execute(
            TestKind::DevModel,
            &mut provider,
            &BTreeMap::new(),
            &mut report,
        )
        .unwrap();
    let result = Suite::finish(Runner::new(crate::DEFAULT_BUDGET), Ok(()), report);
    assert!(matches!(result.outcome, Outcome::Degraded { .. }));
    let tests = result.tests.unwrap();
    assert_eq!(tests.comparisons, 1);
    assert_eq!(tests.cases[0].id, "wrong");
    assert_eq!(tests.cases[0].verdict, TestVerdict::Failed);
}

#[test]
fn confirmed_trace_denial_keeps_later_answers_but_never_retries_or_passes_the_suite() {
    use TestVerdict::*;
    struct Answers {
        row: dax_contract::ResultSet,
        attempts: usize,
        queries: usize,
        denied: bool,
    }
    impl Provider for Answers {
        fn query(&mut self, _: &str, _: &Parameters) -> Result<Reply<'_>, String> {
            self.queries += 1;
            Ok(Reply::Rows(&self.row, vec![ScalarType::Integer]))
        }
        fn profile(
            &mut self,
            _: Profiler,
            _: &str,
            _: &Performance,
        ) -> Result<(TestVerdict, String), ProfileError> {
            self.attempts += 1;
            if self.denied {
                Err(ProfileError::TraceDenied("Trace permission denied.".into()))
            } else {
                Err(ProfileError::Incomplete("Unconfirmed cleanup.".into()))
            }
        }
    }
    let mut answers = Answers {
        row: dax_contract::ResultSet {
            columns: vec![dax_contract::Column {
                name: "[Value]".into(),
                node_id: None,
            }],
            rows: vec![vec![Value::Integer(1)]],
        },
        attempts: 0,
        queries: 0,
        denied: true,
    };
    let load = dax_model::load_tmdl([("T.tmdl", "table T\n\tmeasure M = 1\n")]);
    let suite = Catalog::inline(r#"{"cases":[
        {"id":"first","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}},"performance":{"cache":"warm","maxScans":0}},
        {"id":"wrong","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"2"}},"performance":{"cache":"warm","maxScans":0}},
        {"id":"right","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}}},
        {"id":"again","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}},"performance":{"cache":"warm","maxScans":0}}
    ]}"#).unwrap().with_profiling(|_,_,_,_,_| unreachable!(), false).check(&load, &[]).unwrap();
    let run = |provider: &mut Answers| {
        let mut report = suite.checked(&load, None);
        let status = suite
            .execute(TestKind::DevModel, provider, &BTreeMap::new(), &mut report)
            .and_then(performance_status);
        Suite::finish(Runner::new(crate::DEFAULT_BUDGET), status, report)
    };
    let result = run(&mut answers);
    assert_eq!((answers.queries, answers.attempts), (4, 1));
    assert_eq!(result.outcome.exit_code(), 2);
    assert!(
        matches!(result.outcome, Outcome::Refused {reason,..} if reason.contains("trace permission") || reason.contains("Trace permission"))
    );
    let cases = result.tests.unwrap().cases;
    assert_eq!(
        cases.iter().map(|c| c.verdict).collect::<Vec<_>>(),
        [NotRun, Failed, Passed, NotRun]
    );
    for i in [0, 3] {
        assert!(
            cases[i].message.contains("Answer matched")
                && cases[i].message.contains("trace permission denied")
        );
    }
    answers.denied = false;
    answers.queries = 0;
    let result = run(&mut answers);
    assert_eq!(answers.queries, 1);
    assert!(
        matches!(result.outcome, Outcome::Refused {reason,..} if reason.contains("Unconfirmed cleanup"))
    );
}

impl Provider for Live<'_, '_> {
    fn query(&mut self, dax: &str, parameters: &Parameters) -> Result<Reply<'_>, String> {
        self.runner.set_parameters(parameters);
        let query = self.runner.prepare(Dax::Query(dax), &self.edits)?;
        Ok(match self.runner.execute_typed(self.sessions, query)? {
            TypedResult::Rows(set, types) => Reply::Rows(set, types),
            TypedResult::Rejected(messages) => Reply::Rejected(messages),
        })
    }

    fn profile(
        &mut self,
        profiler: Profiler,
        query: &str,
        performance: &Performance,
    ) -> Result<(TestVerdict, String), ProfileError> {
        let candidate = self.runner.prepare(Dax::Query(query), &self.edits)?;
        let baseline = performance
            .no_slower_than
            .as_ref()
            .map(|baseline| {
                let text = match baseline {
                    Baseline::Deployed => query,
                    Baseline::Query(text) => text,
                };
                self.runner.prepare(Dax::Query(text), &Edits::default())
            })
            .transpose()?;
        let result = profiler(self.runner, self.sessions, candidate, baseline, performance);
        if matches!(result, Err(ProfileError::TraceDenied(_))) {
            self.runner.profile_remaining()?;
            self.runner.check_query_budget()?;
            if let Some(version) = &mut self.version {
                version.check(self.runner, self.sessions)?;
            }
        }
        result
    }
}

impl Run<'_> {
    pub(super) fn with_fixture(
        &self,
        runner: &mut Runner,
        work: impl FnOnce(&mut Live<'_, '_>) -> Result<(), String>,
    ) -> Result<(), String> {
        let fixtures = self.fixtures.ok_or("Fixture cases need --fixtures.")?;
        let edits = if let Some(candidate) = self.edits {
            Edits::between(
                &LiveModel {
                    model: self.base.model.clone(),
                    unavailable: vec![],
                },
                candidate,
            )?
        } else {
            Edits::default()
        };
        let cancel = &self.cancellation;
        helper::run(
            self.config,
            self.folder,
            &self.base.model,
            fixtures,
            self.budget.time_ms,
            cancel,
            |target, marker| {
                let execution = target
                    .view_as(self.identity.roles.clone(), self.identity.user.clone())
                    .cancellable(cancel.clone());
                let mut schema = runner.preflight(&execution, |setup| {
                    setup.with_catalog(
                        Execution::from(target).cancellable(cancel.clone()),
                        |r, s, _| {
                            r.verify_annotation(s, "DaxwrightFixtureOwner", marker)?;
                            let schema = r.replays(s, CHANGED)?;
                            fixtures.verify(self.base, r, s)?;
                            Ok(schema)
                        },
                    )
                })?;
                let start = std::time::Instant::now();
                let status = runner.with_catalog(execution, |runner, sessions, _| {
                    runner.verify_annotation(sessions, "DaxwrightFixtureOwner", marker)?;
                    schema.check(runner, sessions)?;
                    work(&mut Live {
                        runner,
                        sessions,
                        version: None,
                        edits,
                    })?;
                    schema.finish(runner, sessions)
                });
                eprintln!("fixture tests: {} ms", start.elapsed().as_millis());
                status?;
                runner.remaining().map(|_| ())
            },
        )
    }
}

impl Snapshot {
    fn baseline(&self, case: &Case) -> Result<&[Vec<Value>], String> {
        let Expect::Snapshot(columns) = &case.expect else {
            return Err("Expected a snapshot case.".into());
        };
        let mut found = self.cases.iter().filter(|r| r.id == case.id);
        let Some(record) = found.next() else {
            return Err(format!("{}: missing snapshot.", case.id));
        };
        let [set] = record.replay.result_sets.as_slice() else {
            return Err(format!("{}: invalid snapshot result.", case.id));
        };
        if found.next().is_some()
            || record.query != case.query
            || record.parameters != case.parameters
            || record.kind != case.kind
            || columns
                .iter()
                .map(|c| c.ty)
                .ne(record.types.iter().copied())
            || columns
                .iter()
                .map(|c| &c.name)
                .ne(set.columns.iter().map(|c| &c.name))
        {
            return Err(format!(
                "{}: duplicate or stale snapshot; check the query, parameters and schema.",
                case.id
            ));
        }
        validate_rows(columns, &set.rows).map_err(|e| format!("{}: {e}", case.id))?;
        Ok(&set.rows)
    }
}

#[test]
fn snapshot_keeps_exact_values_and_rejects_stale_or_malformed_inputs_offline() {
    use dax_contract::{Column, ResultSet};
    let load = dax_model::load_tmdl([("T.tmdl", "table T\n\tmeasure M = 1\n")]);
    let suite = Suite::parse(r#"{"cases":[{"id":"a","kind":"dev model","input":{"measure":{"name":"[M]"}},"expect":{"snapshot":[{"name":"[value]","type":"currency"}]}}]}"#, &load, &[]).unwrap();
    let case = &suite.cases[0];
    let set = ResultSet {
        columns: vec![Column {
            name: "[value]".into(),
            node_id: None,
        }],
        rows: vec![vec![Value::Currency(i64::MAX)]],
    };
    let snapshot = Snapshot {
        identity: None,
        cases: vec![Recording {
            id: case.id.clone(),
            kind: case.kind,
            query: case.query.clone(),
            parameters: Parameters::default(),
            types: vec![ScalarType::Currency],
            replay: QueryResult {
                dax: case.query.clone(),
                result_sets: vec![set.clone()],
            },
        }],
    };
    let mut snapshot: Snapshot =
        serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
    assert_eq!(snapshot.baseline(case).unwrap(), set.rows);
    let mut changed = set;
    changed.rows[0][0] = Value::Currency(i64::MAX - 1);
    let result = case
        .assess(
            Reply::Rows(&changed, vec![ScalarType::Currency]),
            Some(snapshot.baseline(case).unwrap()),
        )
        .unwrap();
    assert_eq!(result.verdict, TestVerdict::Failed);
    snapshot.cases[0].query.push(' ');
    assert!(snapshot.baseline(case).is_err());
    snapshot.cases[0].query.pop();
    snapshot.cases[0].parameters = serde_json::from_str(r#"{"n":{"kind":"blank"}}"#).unwrap();
    assert!(snapshot.baseline(case).is_err());
    snapshot.cases[0].parameters = Parameters::default();
    snapshot.cases[0].replay.result_sets[0].rows[0].clear();
    assert!(snapshot.baseline(case).is_err());
}

impl Suite {
    /// Read-only entry point: no fixture provider, snapshot files or helper.
    pub fn run_existing(
        text: &str,
        selected: &[String],
        target: Execution<'_>,
        edits: Option<&Load>,
        budget: Budget,
    ) -> Result<CommandResult, String> {
        Catalog::inline(text)?.run_existing(selected, target, edits, budget)
    }
}

#[test]
fn existing_target_binds_only_selected_cases_but_checks_the_whole_catalog() {
    let input = r#"{"cases":[
        {"id":"a","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}}},
        {"id":"b","kind":"fixture","input":{"measure":{"name":"[Hidden]"}},"expect":{"error":"failed"}}
    ]}"#;
    let load = dax_model::load_tmdl([("T.tmdl", "table T\n\tmeasure M = 1\n")]);
    let selected = &["a".to_string()];
    assert!(Suite::parse(input, &load, selected).is_err());
    let catalog = |text: &str| serde_json::from_str::<Catalog>(text).unwrap();
    for visible in [true, false] {
        let suite = catalog(input)
            .select_existing(selected)
            .unwrap()
            .bind(&load, &[], visible)
            .unwrap();
        assert_eq!(suite.cases.len(), 1);
    }
    for bad in [
        input.replace("\"b\"", "\"a\""),
        input.replace("failed", ".*"),
    ] {
        assert!(catalog(&bad).select_existing(selected).is_err());
    }
}

#[test]
fn edited_cases_bind_before_the_connection_is_opened() {
    let input = r#"{"cases":[{"id":"test","kind":"dev model","input":{"measure":{"name":"[Missing]"}},"expect":{"error":"failed"}}]}"#;
    let cancelled = Cancellation::default();
    cancelled.cancel();
    for (text, expected) in [
        ("table T\n\tmeasure M = 1\n", "test:"),
        ("table T\n\tbogusProperty: 1\n", "incomplete TMDL"),
    ] {
        let folder = dax_model::load_tmdl([("T.tmdl", text)]);
        let target = Execution::from(dax_live::Target::Desktop(0)).cancellable(cancelled.clone());
        let result =
            Suite::run_existing(input, &[], target, Some(&folder), crate::DEFAULT_BUDGET).unwrap();
        assert!(
            matches!(&result.outcome, Outcome::Refused {reason, ..} if reason.contains(expected)),
            "{:?}",
            result.outcome
        );
        let report = result.tests.unwrap();
        assert_eq!(report.source, TestSource::Edited);
        assert_eq!(report.cases.len(), 1);
        assert_eq!(report.cases[0].id, "test");
        assert_eq!(report.cases[0].verdict, TestVerdict::NotRun);
    }
}

impl Catalog {
    pub fn inline(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| {
            format!("Invalid test suite at line {}, column {}. Supply a cases array in CLI suite format.", e.line(), e.column())
        })
    }

    pub fn select_existing(mut self, selected: &[String]) -> Result<Self, String> {
        self.validate_ids(selected)?;
        if !selected.is_empty() {
            for case in self.cases.iter().filter(|c| !selected.contains(&c.id)) {
                case.validate_expectation()
                    .map_err(|e| format!("{}: {e}", case.id))?;
            }
            self.cases.retain(|c| selected.contains(&c.id));
        }
        Ok(self)
    }

    pub fn run_existing(
        self,
        selected: &[String],
        target: Execution<'_>,
        edits: Option<&Load>,
        budget: Budget,
    ) -> Result<CommandResult, String> {
        let catalog = self.select_existing(selected)?;
        let trace = performance::tracing(
            catalog
                .cases
                .iter()
                .filter_map(|c| Some((c.id.as_str(), c.performance.as_ref()?))),
            catalog.profiling,
            edits.is_some(),
        )?;
        let target = if trace { target.for_tracing() } else { target };
        let mut unsupported = false;
        let mut report = TestReport {
            fixture_defaults: None,
            semantics: None,
            source: if edits.is_some() {
                TestSource::Edited
            } else {
                TestSource::Deployed
            },
            injected_definitions: 0,
            comparisons: 0,
            cases: catalog
                .cases
                .iter()
                .map(|s| {
                    let reason = if s.kind == TestKind::Fixture {
                        unsupported = true;
                        "Fixture cases need the DuckDB target or CLI fixture setup."
                    } else if matches!(s.expect, Expect::Snapshot(_)) {
                        unsupported = true;
                        "Snapshot cases require the CLI with --model."
                    } else {
                        "Not run."
                    };
                    test_result(&s.id, s.kind, TestVerdict::NotRun, reason)
                })
                .collect(),
        };
        let mut runner = Runner::new(budget);
        let status = if unsupported {
            Err("Use DuckDB for local fixtures or the CLI with --model for Power BI fixtures and snapshots. No cases ran; select only dev model assertions.".into())
        } else {
            enum Binding<'a> {
                Edited(Suite, &'a Load),
                Deployed(Catalog),
            }
            let binding = match edits {
                Some(folder) => match catalog.bind(folder, &[], false) {
                    Ok(suite) => Binding::Edited(suite, folder),
                    Err(reason) => return Ok(Suite::finish(runner, Err(reason), report)),
                },
                None => Binding::Deployed(catalog),
            };
            runner
                .with_model(
                    target,
                    edits.is_some(),
                    CHANGED,
                    |runner, sessions, live, version| {
                        let visible_only = live.visible_only();
                        let (suite, edits) = match binding {
                            Binding::Edited(suite, folder) => {
                                (suite, Edits::between(&live, folder)?)
                            }
                            Binding::Deployed(catalog) => (
                                catalog.bind(
                                    &Load {
                                        model: live.model,
                                        diagnostics: vec![],
                                    },
                                    &[],
                                    visible_only,
                                )?,
                                Edits::default(),
                            ),
                        };
                        report.injected_definitions = edits.definition_count();
                        suite.execute(
                            TestKind::DevModel,
                            &mut Live {
                                runner,
                                sessions,
                                version: Some(version),
                                edits,
                            },
                            &BTreeMap::new(),
                            &mut report,
                        )
                    },
                )
                .and_then(performance_status)
        };
        Ok(Suite::finish(runner, status, report))
    }
}

impl Suite {
    pub fn needs_fixtures(&self) -> bool {
        self.cases.iter().any(|case| case.kind == TestKind::Fixture)
    }

    /// Bind every selected baseline before a provider can authenticate.
    pub fn run(&self, request: Run<'_>) -> Result<(CommandResult, Option<Snapshot>), String> {
        self.run_with(request, &super::DuckDb::default(), None)
    }

    /// Reuse the worker across synthetic fixture variants.
    pub fn run_with(
        &self,
        request: Run<'_>,
        db: &super::DuckDb,
        recipe: Option<&super::Recipe>,
    ) -> Result<(CommandResult, Option<Snapshot>), String> {
        use TestVerdict::*;
        let config = request.config;
        self.check_target(config.target)?;
        let trace = performance::tracing(
            self.cases
                .iter()
                .filter_map(|c| Some((c.id.as_str(), c.performance.as_ref()?))),
            self.profiling,
            request.edits.is_some(),
        )?;
        if trace && (!request.identity.roles.is_empty() || request.identity.user.is_some()) {
            return Err("Engine traces are unavailable under View As.".into());
        }
        let mode = &request.mode;
        let mut baselines = BTreeMap::new();
        let mut snapshots = 0;
        for (i, case) in self.cases.iter().enumerate() {
            if matches!(case.expect, Expect::Snapshot(_)) {
                snapshots += 1;
                match mode {
                    Mode::Test => return Err(format!("{}: use --record or --snapshot.", case.id)),
                    Mode::Compare(snapshot) => {
                        if snapshot.identity.clone().unwrap_or(Identity {
                            roles: vec![],
                            user: None,
                        }) != request.identity
                        {
                            return Err("Snapshot identity overrides differ.".into());
                        }
                        baselines.insert(i, snapshot.baseline(case)?);
                    }
                    Mode::Record => {}
                }
            }
        }
        if snapshots == 0 && !matches!(mode, Mode::Test) {
            return Err("No snapshot cases selected.".into());
        }
        let mut report = TestReport {
            fixture_defaults: self
                .fixture_defaults(request.edits.unwrap_or(request.base), request.fixtures),
            semantics: None,
            source: if request.edits.is_some() {
                TestSource::Edited
            } else {
                TestSource::Deployed
            },
            injected_definitions: 0,
            comparisons: 0,
            cases: self
                .cases
                .iter()
                .map(|c| c.result(NotRun, "Not run."))
                .collect(),
        };
        if config.target == Some(super::Location::DuckDb) {
            return Ok((db.execute(self, &request, recipe, &baselines, report), None));
        }
        if config.semantics.is_some() || recipe.is_some() {
            return Err("Only --target duckdb accepts local semantics.".into());
        }
        let mut runner = Runner::new(request.budget);
        let dev = self
            .cases
            .iter()
            .any(|c| c.kind == TestKind::DevModel)
            .then(|| config.dev_model())
            .transpose()?;
        let mut status = if self.needs_fixtures() {
            request.with_fixture(&mut runner, |provider| {
                report.injected_definitions = provider.edits.definition_count();
                self.execute(TestKind::Fixture, provider, &baselines, &mut report)
                    .map(|_| ())
            })
        } else {
            Ok(())
        };
        if status.is_err() {
            for case in &mut report.cases {
                if case.kind == TestKind::Fixture && case.verdict == NotRun {
                    case.message = "Fixture run incomplete. See private JSON diagnostics.".into();
                }
            }
        }
        if let Some(target) = dev
            && status.is_ok()
        {
            let target = target
                .view_as(request.identity.roles, request.identity.user)
                .cancellable(request.cancellation);
            let target = if trace { target.for_tracing() } else { target };
            status = if let Some(folder) = comparison_model(request.base, request.edits) {
                runner.with_model(target, true, CHANGED, |runner, sessions, live, version| {
                    let edits = Edits::between(&live, folder)?;
                    if request.edits.is_none() && edits.definition_count() != 0 {
                        return Err("The deployed definitions differ from the model with measure families. Use --edits to preview changes.".into());
                    }
                    report.injected_definitions += edits.definition_count();
                    self.execute(
                        TestKind::DevModel,
                        &mut Live {
                            runner,
                            sessions,
                            version: Some(version),
                            edits,
                        },
                        &baselines,
                        &mut report,
                    )
                })
            } else {
                runner.with_connection(target, |runner, sessions| {
                    let mut version = trace
                        .then(|| runner.replays(sessions, CHANGED))
                        .transpose()?;
                    let denied = self.execute(
                        TestKind::DevModel,
                        &mut Live {
                            runner,
                            sessions,
                            version: version.as_mut(),
                            edits: Edits::default(),
                        },
                        &baselines,
                        &mut report,
                    )?;
                    if let Some(version) = version {
                        version.finish(runner, sessions)?;
                    }
                    Ok(denied)
                })
            }.and_then(performance_status);
        }
        let mut result = Self::finish(runner, status, report);
        let report = result.tests.as_mut().unwrap();
        let mut recording = None;
        if let Outcome::Ok {
            engine: Some(engine),
        } = &result.outcome
            && matches!(mode, Mode::Record)
        {
            let cases = self
                .cases
                .iter()
                .zip(&report.cases)
                .filter(|(_, r)| r.verdict == Recorded)
                .map(|(c, r)| Recording {
                    id: c.id.clone(),
                    kind: c.kind,
                    query: c.query.clone(),
                    parameters: c.parameters.clone(),
                    types: r.types.clone(),
                    replay: engine.queries[r.query.unwrap()].clone(),
                })
                .collect();
            recording = Some(Snapshot {
                identity: engine.identity.clone(),
                cases,
            });
        }
        if recording.is_none() {
            for case in report.cases.iter_mut().filter(|c| c.verdict == Recorded) {
                case.verdict = NotRun;
                case.message = "Snapshot not saved.".into();
            }
        }
        Ok((result, recording))
    }

    pub(super) fn finish(
        runner: Runner,
        status: Result<(), String>,
        mut report: TestReport,
    ) -> CommandResult {
        let status = status.and_then(|()| {
            if report
                .cases
                .iter()
                .any(|c| c.verdict == TestVerdict::NotRun)
            {
                Err("Selected cases were not run.".into())
            } else {
                Ok(())
            }
        });
        let mut result = runner.finish(status);
        // Exit 1 is reserved for failed assertions, not a degraded engine run.
        result.outcome = match result.outcome {
            Outcome::Degraded { reason, engine } => Outcome::Refused {
                reason,
                engine: engine.map(|e| Usage {
                    budget: e.budget,
                    used: e.used,
                    fingerprints: e.fingerprints,
                    identity: e.identity,
                    profile: None,
                    queries: None,
                    nodes: None,
                }),
            },
            Outcome::Ok { engine }
                if report
                    .cases
                    .iter()
                    .any(|c| c.verdict == TestVerdict::Failed) =>
            {
                Outcome::Degraded {
                    engine,
                    reason: "Test assertion failed.".into(),
                }
            }
            other => other,
        };
        if matches!(result.outcome, Outcome::Refused { .. }) {
            for case in &mut report.cases {
                case.query = None;
            }
        }
        result.tests = Some(report);
        result
    }

    fn execute(
        &self,
        kind: TestKind,
        provider: &mut dyn Provider,
        baselines: &BTreeMap<usize, &[Vec<Value>]>,
        report: &mut TestReport,
    ) -> Result<Option<String>, String> {
        let mut denied = None;
        let offset = report
            .cases
            .iter()
            .filter(|case| case.query.is_some())
            .count();
        let mut query = offset;
        for (i, case) in self
            .cases
            .iter()
            .enumerate()
            .filter(|(_, c)| c.kind == kind)
        {
            if let Some(reason) = &case.blocked {
                report.cases[i] = case.result(TestVerdict::NotRun, reason);
                continue;
            }
            let reply = provider
                .query(&case.query, &case.parameters)
                .map_err(|e| format!("{}: {e}", case.id))?;
            let mut result = case.assess(reply, baselines.get(&i).copied())?;
            if let Some(performance) = &case.performance
                && matches!(result.verdict, TestVerdict::Passed | TestVerdict::Recorded)
            {
                let profiler = self
                    .profiling
                    .ok_or("Performance requires tracing.")?
                    .profiler;
                let cache = performance.cache_name();
                if denied.is_none() {
                    match provider.profile(profiler, &case.query, performance) {
                        Ok((verdict, message)) => {
                            if verdict != TestVerdict::Passed {
                                result.verdict = verdict;
                            }
                            result
                                .message
                                .push_str(&format!(" {cache} cache: {message}"));
                        }
                        Err(ProfileError::TraceDenied(reason)) => {
                            denied = Some(format!("{} ({cache} cache): {reason}", case.id));
                        }
                        Err(ProfileError::Incomplete(reason)) => {
                            report.cases[i] = case.result(TestVerdict::NotRun, &format!(
                            "{cache} cache: performance measurement incomplete. Check trace permissions, query and budget limits, and trace cleanup in private JSON diagnostics."
                        ));
                            return Err(format!("{} ({cache} cache): {reason}", case.id));
                        }
                    }
                }
                if denied.is_some() {
                    result.verdict = TestVerdict::NotRun;
                    result.message = format!(
                        "Answer matched. {cache} cache: performance not measured; trace permission denied."
                    );
                }
            }
            if result.verdict != TestVerdict::NotRun {
                result.query = Some(query);
            }
            query += 1;
            if matches!(result.verdict, TestVerdict::Passed | TestVerdict::Failed) {
                report.comparisons += 1;
            }
            report.cases[i] = result;
        }
        Ok(denied)
    }
}

// Defer a confirmed refusal until the closing model and catalog checks finish.
fn performance_status(denied: Option<String>) -> Result<(), String> {
    denied.map_or(Ok(()), Err)
}
