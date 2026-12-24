use super::{
    Case, Config, Expect, Fixtures, Location, Provider, Reply, Suite, hosted, validate_rows,
};
use dax_contract::{
    Budget, CommandResult, Identity, Outcome, QueryResult, ScalarType, TestKind, TestReport,
    TestVerdict, Usage, Value,
};
use dax_live::{Cancellation, Dax, Edits, Execution, LiveModel, Runner, Sessions, TypedResult};
use dax_model::Load;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

struct Live<'a, 'b> {
    runner: &'a mut Runner,
    sessions: &'a mut Sessions,
    edits: Edits<'b>,
}

impl Provider for Live<'_, '_> {
    fn query(&mut self, dax: &str) -> Result<Reply<'_>, String> {
        let query = self.runner.prepare(Dax::Query(dax), &self.edits)?;
        Ok(match self.runner.execute_typed(self.sessions, query)? {
            TypedResult::Rows(set, types) => Reply::Rows(set, types),
            TypedResult::Rejected(messages) => Reply::Rejected(messages),
        })
    }
}

const LOCAL_FIXTURES: &str = "Local Desktop fixtures are not available. Use --target hosted.";

impl Run<'_> {
    fn with_fixture(
        &self,
        runner: &mut Runner,
        work: impl FnOnce(&mut Live<'_, '_>) -> Result<(), String>,
    ) -> Result<(), String> {
        match self.config.target {
            Some(Location::Hosted) => (),
            Some(Location::Local) => return Err(LOCAL_FIXTURES.into()),
            None => return Err("Choose --target hosted for fixtures.".into()),
        }
        let workspace = self
            .config
            .workspace
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or("Missing workspace.")?;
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
        hosted::run(
            workspace,
            self.folder,
            fixtures,
            self.budget.time_ms,
            |target, marker| {
                let execution = target
                    .view_as(self.identity.roles.clone(), self.identity.user.clone())
                    .cancellable(cancel.clone());
                runner.preflight(&execution, |setup| {
                    setup.with_catalog(
                        Execution::from(target).cancellable(cancel.clone()),
                        |r, s, _| {
                            r.verify_annotation(s, "DaxwrightFixtureOwner", marker)?;
                            fixtures.verify(self.base, r, s)
                        },
                    )
                })?;
                let start = std::time::Instant::now();
                let status = runner.with_catalog(execution, |runner, sessions, _| {
                    runner.verify_annotation(sessions, "DaxwrightFixtureOwner", marker)?;
                    work(&mut Live {
                        runner,
                        sessions,
                        edits,
                    })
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
                "{}: duplicate or stale snapshot; check the query and schema.",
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
    snapshot.cases[0].replay.result_sets[0].rows[0].clear();
    assert!(snapshot.baseline(case).is_err());
}

impl Suite {
    pub fn needs_fixtures(&self) -> bool {
        self.cases.iter().any(|case| case.kind == TestKind::Fixture)
    }

    /// Bind every selected baseline before a provider can authenticate.
    pub fn run(&self, request: Run<'_>) -> Result<(CommandResult, Option<Snapshot>), String> {
        use TestVerdict::*;
        let config = request.config;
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
            comparisons: 0,
            cases: self
                .cases
                .iter()
                .map(|c| c.result(NotRun, "Not run."))
                .collect(),
        };
        let mut runner = Runner::new(request.budget);
        let dev = self
            .cases
            .iter()
            .any(|c| c.kind == TestKind::DevModel)
            .then(|| config.dev_model())
            .transpose()?;
        let mut status = if self.needs_fixtures() {
            request.with_fixture(&mut runner, |provider| {
                self.execute(TestKind::Fixture, provider, &baselines, &mut report)
            })
        } else {
            Ok(())
        };
        if status.is_err() {
            for case in &mut report.cases {
                if case.kind == TestKind::Fixture && case.verdict == NotRun {
                    case.message = if config.target == Some(Location::Local) {
                        LOCAL_FIXTURES.into()
                    } else {
                        "Fixture run incomplete. See private JSON diagnostics.".into()
                    };
                }
            }
        }
        if let Some(target) = dev
            && (status.is_ok() || config.target == Some(Location::Local))
        {
            let target = target
                .view_as(request.identity.roles, request.identity.user)
                .cancellable(request.cancellation);
            status = if let Some(folder) = request.edits {
                runner.with_catalog(target, |runner, sessions, catalog| {
                    let before = runner.snapshot(sessions)?;
                    let live = runner.load(sessions, catalog)?;
                    let edits = Edits::between(&live, folder)?;
                    self.execute(
                        TestKind::DevModel,
                        &mut Live {
                            runner,
                            sessions,
                            edits,
                        },
                        &baselines,
                        &mut report,
                    )?;
                    if before.model_changed(runner.snapshot(sessions)?) {
                        return Err(
                            "The model changed during the test run. Run the suite again.".into(),
                        );
                    }
                    Ok(())
                })
            } else {
                runner.with_connection(target, |runner, sessions| {
                    self.execute(
                        TestKind::DevModel,
                        &mut Live {
                            runner,
                            sessions,
                            edits: Edits::default(),
                        },
                        &baselines,
                        &mut report,
                    )
                })
            };
        }
        if status.is_ok() && report.cases.iter().any(|c| c.verdict == NotRun) {
            status = Err("Selected fixture cases were not run.".into());
        }
        let mut result = runner.finish(status);
        // Exit 1 is reserved for failed assertions, not a degraded engine run.
        if let Outcome::Degraded { reason, engine } = result.outcome {
            result.outcome = Outcome::Refused {
                reason,
                engine: engine.map(|e| Usage {
                    budget: e.budget,
                    used: e.used,
                    identity: e.identity,
                    profile: None,
                    queries: None,
                    nodes: None,
                }),
            };
        }
        let mut recording = None;
        if matches!(result.outcome, Outcome::Refused { .. }) {
            for case in &mut report.cases {
                case.query = None;
            }
        } else if report.cases.iter().any(|c| c.verdict == Failed) {
            if let Outcome::Ok { engine } = result.outcome {
                result.outcome = Outcome::Degraded {
                    engine,
                    reason: "Test assertion failed.".into(),
                };
            }
        } else if let Outcome::Ok {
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
        result.tests = Some(report);
        Ok((result, recording))
    }

    fn execute(
        &self,
        kind: TestKind,
        provider: &mut dyn Provider,
        baselines: &BTreeMap<usize, &[Vec<Value>]>,
        report: &mut TestReport,
    ) -> Result<(), String> {
        let offset = report
            .cases
            .iter()
            .filter(|case| case.query.is_some())
            .count();
        for (query, (i, case)) in self
            .cases
            .iter()
            .enumerate()
            .filter(|(_, c)| c.kind == kind)
            .enumerate()
        {
            let reply = provider
                .query(&case.query)
                .map_err(|e| format!("{}: {e}", case.id))?;
            let mut result = case.assess(reply, baselines.get(&i).copied())?;
            if result.verdict != TestVerdict::NotRun {
                result.query = Some(offset + query);
            }
            if matches!(result.verdict, TestVerdict::Passed | TestVerdict::Failed) {
                report.comparisons += 1;
            }
            report.cases[i] = result;
        }
        Ok(())
    }
}
