//! One verified fixture, one unchanged run, then independent query-scoped edits.
use super::{Case, DuckDb, Expect, Location, Mode, Reply, Run, Suite, duckdb};
use crate::{Candidate, Request, compare, plan};
use dax_contract::{
    Budget, Catch, Mutation, MutationReport, MutationVerdict as Verdict, Outcome, QueryResult,
    ScalarType, Severity, TestKind, TestReport, TestResult, TestSource, TestVerdict,
};
use dax_core::{quote_bracketed_name, quote_table_name};
use dax_live::{Dax, Edits, LiveModel, Parameters, Query, Runner, Sessions, TypedResult};
use dax_model::Load;
use dax_semantics::{Input, SourceKind, bind, check, impact};
use std::collections::BTreeMap;

mod edits;

fn checked(load: &Load) -> Result<(), String> {
    if let Some(d) = check(load, Input::Model)
        .diagnostics
        .into_iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(format!("check: {}: {}", d.code, d.message));
    }
    Ok(())
}

impl Suite {
    pub fn mutate(
        mut self,
        run: Run<'_>,
        selector: &str,
        limit: usize,
    ) -> Result<MutationReport, String> {
        let mut runner = Runner::new(run.budget).cancellable(run.cancellation.clone());
        let target = match run.config.target {
            Some(Location::DuckDb) => "duckdb",
            Some(Location::Local) => "local",
            Some(Location::Hosted) => "hosted",
            None => return Err("Choose a fixture target.".into()),
        };
        let local = run.config.target == Some(Location::DuckDb);
        if run.edits.is_some()
            || !matches!(run.mode, Mode::Test)
            || run.fixtures.is_none()
            || run.identity.user.is_some()
            || !run.identity.roles.is_empty()
            || run.config.reuse_desktop
            || run.config.model.is_some()
            || run.config.local_port.is_some()
            || (!local && run.config.semantics.is_some())
        {
            return Err("Use synthetic --fixtures only, without a dev model, reuse, edits, snapshots or identity overrides. Only DuckDB accepts --semantics.".into());
        }
        if !(1..=100).contains(&limit) {
            return Err("Choose --max-mutations between 1 and 100.".into());
        }
        checked(run.base)?;
        let model = &run.base.model;
        let object = impact::select(model, &format!("measure:{selector}"))?;
        let table = object.table.as_deref().unwrap();
        let measure = format!(
            "{}{}",
            quote_table_name(table),
            quote_bracketed_name(&object.name)
        );
        let t = model.tables.iter().position(|t| t.name == table).unwrap();
        let m = model.tables[t]
            .measures
            .iter()
            .position(|m| m.name == object.name)
            .unwrap();
        let body = model.tables[t].measures[m]
            .expression
            .as_ref()
            .ok_or("Missing measure body.")?;
        let mut index = impact::ReferenceIndex::new(model);
        for case in &self.cases {
            index.add_test("", &case.id, Ok(&case.query), None, None);
        }
        let selection = index.dependents(std::slice::from_ref(&object));
        self.cases.retain(|c| {
            c.kind == TestKind::Fixture && selection.suggested_tests.iter().any(|s| s.id == c.id)
        });
        if self.cases.is_empty() {
            return Err(format!("No fixture tests reach {measure}."));
        }
        for case in &self.cases {
            if !matches!(case.expect, Expect::Value(_) | Expect::Table { .. }) {
                return Err(format!(
                    "{}: mutation tests require expected values or tables.",
                    case.id
                ));
            }
            plan::stable_query(model, &case.query).map_err(|e| format!("{}: {e}", case.id))?;
        }
        let (mut mutations, omitted) = edits::generate(model, table, &object.name, body, limit);
        let mut tests = self.checked(run.base, run.fixtures);
        for test in &mut tests.cases {
            test.verdict = TestVerdict::NotRun;
            test.message = "Unchanged test not run.".into();
        }
        tests.source = if local {
            TestSource::LocalDuckDb
        } else {
            TestSource::Deployed
        };
        if local {
            tests.semantics = Some(
                run.config
                    .semantics
                    .map_or_else(|| duckdb::inferred(model), Ok)?,
            );
        }
        let mut local_queries = Vec::new();
        let mut work = |runner: &mut Runner, sessions: Option<&mut Sessions>| {
            let mut fixture = Fixture {
                runner,
                sessions,
                run: &run,
                db: DuckDb::default(),
                local_queries: &mut local_queries,
                originals: BTreeMap::new(),
                stopped: None,
            };
            fixture.baseline(&self, &mut tests)?;
            let live = LiveModel {
                model: model.clone(),
                unavailable: vec![],
            };
            let mut candidate = run.base.clone();
            for change in &mut mutations {
                candidate.model.tables[t].measures[m].expression = Some(change.dax.clone().into());
                change.verdict = fixture
                    .try_change(&self, &live, &candidate, &measure, table, change)
                    .unwrap_or_else(|reason| Verdict::NotRun { reason });
            }
            Ok(())
        };
        let status = if local {
            work(&mut runner, None)
        } else {
            run.with_fixture(&mut runner, |live| work(live.runner, Some(live.sessions)))
        };
        let incomplete = mutations
            .iter()
            .any(|m| matches!(m.verdict, Verdict::NotRun { .. }));
        let cut = omitted > 0 || runner.check_query_budget().is_err() && incomplete;
        let mut result = runner.finish(status);
        result.truncated |= cut;
        let reason = if result.truncated || incomplete {
            Some("Mutation run incomplete. Inspect notRun and omitted.")
        } else if mutations
            .iter()
            .any(|m| matches!(m.verdict, Verdict::SurvivedDifferent { .. }))
        {
            Some("A change passed the tests but differs in a sampled context.")
        } else {
            None
        };
        if let Some(reason) = reason
            && let Outcome::Ok { engine } = &mut result.outcome
        {
            result.outcome = Outcome::Degraded {
                engine: engine.take(),
                reason: reason.into(),
            };
        }
        match &mut result.outcome {
            Outcome::Refused { reason, .. } => {
                for c in &mut tests.cases {
                    c.query = None;
                }
                for m in &mut mutations {
                    m.verdict = Verdict::NotRun {
                        reason: reason.clone(),
                    };
                }
            }
            Outcome::Ok { engine } | Outcome::Degraded { engine, .. } => {
                if local && let Some(engine) = engine {
                    engine.queries = local_queries;
                }
            }
        }
        result.tests = Some(tests);
        Ok(MutationReport {
            result,
            target: target.into(),
            measure,
            mutations,
            omitted,
        })
    }
}

struct Fixture<'a, 'r> {
    runner: &'a mut Runner,
    sessions: Option<&'a mut Sessions>,
    run: &'a Run<'r>,
    db: DuckDb,
    local_queries: &'a mut Vec<QueryResult>,
    originals: BTreeMap<String, usize>,
    stopped: Option<String>,
}

struct Observation {
    query: usize,
    replay: QueryResult,
    types: Vec<ScalarType>,
    errors: Vec<String>,
}

impl Fixture<'_, '_> {
    fn ready(&self) -> Result<(), String> {
        if let Some(reason) = &self.stopped {
            return Err(reason.clone());
        }
        self.runner.check_query_budget()
    }

    fn query(
        &mut self,
        edits: &Edits<'_>,
        text: &str,
        case: Option<&Case>,
    ) -> Result<Observation, String> {
        self.ready()?;
        let prepared = Query::prepare(Dax::Query(text), edits).map_err(|d| d.message)?;
        let parameters = case.map(|c| &c.parameters);
        if let Some(sessions) = &mut self.sessions {
            self.runner
                .set_parameters(parameters.unwrap_or(&Parameters::default()));
            let query = self.runner.report().queries.len();
            let (types, errors) = match self.runner.execute_typed(sessions, prepared) {
                Ok(TypedResult::Rows(_, types)) => (types, vec![]),
                Ok(TypedResult::Rejected(messages)) => (vec![], messages),
                Err(e) => {
                    self.stopped = Some(e.clone());
                    return Err(e);
                }
            };
            let replay = self.runner.report().queries[query].clone();
            return Ok(Observation {
                query,
                replay,
                types,
                errors,
            });
        }
        if parameters.is_some_and(|p| !p.is_empty()) {
            return Err("Typed query parameters require Power BI.".into());
        }
        let dax = prepared.dax().to_owned();
        let schema = case.map_or(serde_json::Value::Null, duckdb::expected_types);
        let answers = self.db.batch(
            self.runner,
            self.run,
            &self.run.base.model,
            None,
            std::slice::from_ref(&dax),
            &[schema],
        );
        self.runner.charge_usage(Budget {
            queries: 1,
            rows: 0,
            time_ms: 0,
        })?;
        let answer = answers
            .inspect_err(|e| self.stopped = Some(e.clone()))?
            .pop()
            .unwrap();
        let (result_sets, types, errors) = match answer {
            duckdb::Answer::Data { set, types } => {
                self.runner
                    .charge_rows(set.rows.len().try_into().map_err(|_| "Too many rows.")?)?;
                (vec![set], types, vec![])
            }
            duckdb::Answer::Rejected(message) => (vec![], vec![], vec![message]),
            duckdb::Answer::Refused(reason) => return Err(reason),
        };
        let query = self.local_queries.len();
        let replay = QueryResult { dax, result_sets };
        self.local_queries.push(replay.clone());
        Ok(Observation {
            query,
            replay,
            types,
            errors,
        })
    }

    fn definitions<'m>(&self, load: &'m Load, edits: Edits<'m>) -> Result<Edits<'m>, String> {
        if self.sessions.is_none() {
            edits.with_model_functions(&load.model)
        } else {
            Ok(edits)
        }
    }

    fn baseline(&mut self, suite: &Suite, tests: &mut TestReport) -> Result<(), String> {
        let base = self.run.base;
        let plain = self.definitions(base, Edits::default())?;
        tests.injected_definitions = plain.definition_count();
        for (case, test) in suite.cases.iter().zip(&mut tests.cases) {
            if let Some(reason) = &case.blocked {
                return Err(format!("Unchanged case {} blocked: {reason}", case.id));
            }
            let result = self
                .query(&plain, &case.query, Some(case))
                .and_then(|o| o.assess(case));
            *test = result.map_err(|e| format!("Unchanged case {} did not run: {e}", case.id))?;
            tests.comparisons += 1;
            if test.verdict != TestVerdict::Passed {
                return Err(format!(
                    "Unchanged case {} failed: {}",
                    case.id, test.message
                ));
            }
        }
        Ok(())
    }

    fn try_change(
        &mut self,
        suite: &Suite,
        live: &LiveModel,
        candidate: &Load,
        measure: &str,
        table: &str,
        change: &Mutation,
    ) -> Result<Verdict, String> {
        self.ready()?;
        checked(candidate)?;
        let edits = self.definitions(candidate, Edits::between(live, candidate)?)?;
        for case in &suite.cases {
            let o = self
                .query(&edits, &case.query, Some(case))
                .map_err(|e| format!("{}: {e}", case.id))?;
            let cause = if o.replay.result_sets.is_empty() {
                let b = bind(
                    &candidate.model,
                    &change.dax,
                    SourceKind::Measure,
                    Some(table),
                );
                let errors = duckdb::checks::literal_errors(&b, &change.dax);
                if !o.errors.iter().any(|message| errors.contains(message)) {
                    return Err(format!(
                        "{}: query rejection not attributable to an explicit DAX ERROR.",
                        case.id
                    ));
                }
                Catch::DaxError
            } else {
                let result = o.assess(case)?;
                if result.verdict == TestVerdict::Passed {
                    continue;
                }
                if result.verdict != TestVerdict::Failed || result.rows.is_none() {
                    return Err(format!("{}: {}", case.id, result.message));
                }
                Catch::ExpectedValue
            };
            return Ok(Verdict::Caught {
                case: case.id.clone(),
                cause,
                query: o.query,
            });
        }
        self.equiv(live, candidate, measure, &edits)
            .map_err(|e| format!("Tests passed but equiv could not finish: {e}"))
    }

    fn equiv(
        &mut self,
        live: &LiveModel,
        candidate: &Load,
        measure: &str,
        edits: &Edits<'_>,
    ) -> Result<Verdict, String> {
        let request = Request {
            left: measure,
            candidate: Candidate::Edits(candidate),
            columns: vec![],
            filters: vec![],
            query: None,
            tolerance: crate::DEFAULT_TOLERANCE,
        };
        let plan = plan::checked_contexts(live, &request, true)?;
        let plain = self.definitions(self.run.base, Edits::default())?;
        let mut contexts = 0;
        let mut skipped = plan.skipped;
        skipped.extend(plan.cautions);
        skipped.push("At most the first three nonblank values per column.".into());
        for (context, text) in plan::statements(&plan.columns, &[], measure, false) {
            // The fixture and original definition are fixed for the invocation.
            // Different edits can nevertheless produce different context plans.
            let left = if let Some(&index) = self.originals.get(&text) {
                index
            } else {
                let a = self.query(&plain, &text, None)?;
                if a.replay.result_sets.is_empty() {
                    return Err(format!("Rejected original query: {context}."));
                }
                self.originals.insert(text.clone(), a.query);
                a.query
            };
            let b = self.query(edits, &text, None)?;
            let queries = [left, b.query];
            let original = if self.sessions.is_some() {
                &self.runner.report().queries[left]
            } else {
                &self.local_queries[left]
            };
            let pair = [original.clone(), b.replay];
            let result = compare::compare(
                measure,
                0,
                &pair,
                std::slice::from_ref(&context),
                request.tolerance,
            )?;
            let Some(coverage) = result.coverage.first() else {
                return Err(format!("Rejected comparison query: {context}."));
            };
            if let Some(diff) = result.first_differences.first() {
                let (Some(i), Some(j)) = (diff.left_row, diff.right_row) else {
                    return Err(format!("Unpaired rows: {context}."));
                };
                let left = &pair[0].result_sets[0];
                let row = left
                    .columns
                    .iter()
                    .zip(&left.rows[i])
                    .filter(|(c, _)| !matches!(c.name.as_str(), "[value]" | "[__keep]"))
                    .map(|(c, v)| (c.name.clone(), v.clone()))
                    .collect();
                let value = |side: usize, i: usize| {
                    let set = &pair[side].result_sets[0];
                    set.rows[i][set
                        .columns
                        .iter()
                        .position(|c| c.name == "[value]")
                        .unwrap()]
                    .clone()
                };
                return Ok(Verdict::SurvivedDifferent {
                    context,
                    row,
                    before: value(0, i),
                    after: value(1, j),
                    queries,
                });
            }
            if coverage.matched == 0 {
                skipped.push(format!("No paired values for {context}."));
            }
            contexts += coverage.matched;
        }
        if contexts == 0 {
            return Err("No paired contexts.".into());
        }
        Ok(Verdict::SurvivedNoDifferenceFound { contexts, skipped })
    }
}

impl Observation {
    fn assess(&self, case: &Case) -> Result<TestResult, String> {
        let [set] = self.replay.result_sets.as_slice() else {
            return Err("Query rejected, no value to compare.".into());
        };
        let mut result = case.assess(Reply::Rows(set, self.types.clone()), None)?;
        result.query = Some(self.query);
        Ok(result)
    }
}
