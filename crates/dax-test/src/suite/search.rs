//! Search changing physical inputs with a single DuckDB worker. Only replay the
//! reduced witness on a freshly verified Power BI fixture.
use super::{
    Config, DuckDb, Fixtures, Location, Mode, Run, Statement, Suite, duckdb,
    fixtures::{calendar, generate::Generator},
    mutate, scalar_type, validate,
};
use crate::{Candidate, Request, compare::Tolerance, plan};
use dax_contract::{
    Budget, Counterexample, Identity, Outcome, QueryResult, RegressionCase, RegressionComparison,
    RegressionQuery, RegressionSuite, RegressionValue, ResultSet, SearchCoverage, SearchReport,
    SearchVerdict as Verdict, Semantics, TestKind, Value,
};
use dax_live::{Cancellation, Dax, Edits, LiveModel, Query, Runner, TypedResult};
use dax_model::Load;
use dax_semantics::Target;
use std::path::Path;
use std::time::Instant;

pub enum Subject<'a> {
    Rewrite(&'a str),
    AdditiveOver(&'a str),
}

#[derive(Clone, Copy)]
pub enum Expected {
    Left,
    Right,
}

pub struct Search<'a> {
    pub base: &'a Load,
    pub folder: &'a Path,
    pub left: &'a str,
    pub subject: Subject<'a>,
    pub columns: Vec<&'a str>,
    pub expected: Option<Expected>,
    pub seed: u32,
    pub tolerance: f64,
    pub datasets: u32,
    pub budget: Budget,
    pub confirmation: Option<Location>,
    pub workspace: Option<String>,
    pub cancellation: Cancellation,
}

struct Trial {
    filters: Vec<String>,
    query: String,
    dax: String,
}

fn query(body: &str, filters: &[String]) -> String {
    let row = format!("ROW({body})");
    if filters.is_empty() {
        format!("EVALUATE {row}")
    } else {
        format!("EVALUATE CALCULATETABLE({row}, {})", filters.join(", "))
    }
}

fn filter(column: &str, value: &Value) -> String {
    let literal = match value {
        Value::Blank => "BLANK()".into(),
        Value::Integer(n) => n.to_string(),
        Value::Double(n) => format!("{n:e}"),
        Value::Currency(n) => format!(
            "CURRENCY({}{}.{:04})",
            if *n < 0 { "-" } else { "" },
            n.unsigned_abs() / 10_000,
            n.unsigned_abs() % 10_000
        ),
        Value::Boolean(b) => format!("{b}()"),
        Value::String(s) => format!("\"{}\"", s.replace('"', "\"\"")),
        Value::DateTime(s) => format!("dt\"{s}\""),
    };
    format!("KEEPFILTERS(TREATAS({{{literal}}}, {column}))")
}

fn contexts(data: &Fixtures, columns: &[String], dates: &[String]) -> Vec<Vec<String>> {
    let mut all = vec![];
    for c in dates.iter().filter(|c| columns.contains(c)) {
        all.extend(calendar::selections(c).map(|f| vec![f]));
    }
    all.push(vec![]);
    for c in columns {
        if dates.contains(c) {
            continue;
        }
        all.push(vec![filter(c, &Value::Blank)]);
        for v in data.samples(c).into_iter().take(3) {
            all.push(vec![filter(c, v)]);
        }
    }
    all
}

fn numeric(value: &Value) -> bool {
    matches!(
        value,
        Value::Currency(_) | Value::Integer(_) | Value::Double(_)
    )
}

#[derive(Clone, Copy)]
struct Comparison {
    tolerance: Tolerance,
    additive: bool,
}

impl Comparison {
    fn differs(self, [a, b]: &[Value; 2]) -> bool {
        let zero = |v: &Value| {
            matches!(
                v,
                Value::Blank | Value::Integer(0) | Value::Double(0.) | Value::Currency(0)
            )
        };
        !(self.tolerance.equal(a, b) || self.additive && zero(a) && zero(b))
    }

    fn confirms(self, local: &[Value; 2], power_bi: &[Value; 2]) -> bool {
        self.differs(power_bi)
            && local
                .iter()
                .zip(power_bi)
                .all(|(a, b)| self.tolerance.equal(a, b))
    }
}

fn pair(set: &ResultSet, additive: bool) -> Result<[Value; 2], String> {
    let [row] = set.rows.as_slice() else {
        return Err("Expected one row.".into());
    };
    let [a, b] = row.as_slice() else {
        return Err("Expected two values.".into());
    };
    if set
        .columns
        .iter()
        .map(|c| c.name.as_str())
        .ne(["[left]", "[right]"])
    {
        return Err("Unexpected comparison columns.".into());
    }
    for value in row {
        validate(value)?;
        if additive && *value != Value::Blank && !numeric(value) {
            return Err("Additivity requires a numeric measure.".into());
        }
    }
    Ok([a.clone(), b.clone()])
}

struct Witness {
    data: Fixtures,
    trial: Trial,
    observation: Observation,
    initial_rows: usize,
    attempts: u32,
    incomplete: bool,
}

struct Observation {
    answer: [Value; 2],
    set: ResultSet,
}

#[derive(Default)]
struct Progress {
    coverage: SearchCoverage,
    stopped: Option<String>,
}

impl Progress {
    fn skip(&mut self, reason: String) {
        *self.coverage.skipped.entry(reason).or_default() += 1;
    }

    fn stop(&mut self, runner: &Runner, reason: String, count: u32) {
        if Instant::now() >= runner.deadline() {
            self.coverage.timed_out += count;
        } else {
            self.coverage.failed += count;
        }
        self.skip(reason.clone());
        self.stopped = Some(reason);
    }
}

struct Local<'a, 'b> {
    request: &'a Search<'b>,
    runner: &'a mut Runner,
    progress: &'a mut Progress,
    db: DuckDb,
    generator: Generator<'b>,
    comparison: Comparison,
}

impl Local<'_, '_> {
    fn ready(&mut self) -> bool {
        if self.progress.stopped.is_some() {
            return false;
        }
        if let Err(reason) = self.runner.check_query_budget() {
            if self.runner.remaining().is_err() {
                self.progress.stop(self.runner, reason, 1);
            } else {
                self.progress.stopped = Some(reason);
            }
            return false;
        }
        true
    }

    fn evaluate(
        &mut self,
        data: &Fixtures,
        trials: &[Trial],
        shrinking: bool,
    ) -> Option<(usize, Observation)> {
        let budget = self.runner.report().budget;
        let used = self.runner.report().used;
        let limit = (budget.queries - used.queries).min(budget.rows - used.rows) as usize;
        let batch = &trials[..trials.len().min(limit)];
        let count = batch.len() as u32;
        let config = Config {
            target: Some(Location::DuckDb),
            ..Default::default()
        };
        let run = self.request.run(&config, data, budget);
        let texts: Vec<_> = batch.iter().map(|t| t.dax.clone()).collect();
        let answers = self.db.batch(
            self.runner,
            &run,
            &run.base.model,
            None,
            &texts,
            &vec![serde_json::Value::Null; batch.len()],
        );
        if !shrinking {
            self.progress.coverage.contexts += count;
        }
        let rows = answers.as_ref().map_or(0, |a| {
            a.iter()
                .map(|item| match item {
                    duckdb::Answer::Data { set, .. } => set.rows.len() as u32,
                    _ => 0,
                })
                .sum()
        });
        if let Err(reason) = self.runner.charge_usage(Budget {
            queries: count,
            rows,
            time_ms: 0,
        }) {
            self.progress.stop(self.runner, reason, count);
            return None;
        }
        let answers = match answers {
            Ok(answers) => answers,
            Err(reason) => {
                self.progress.stop(self.runner, reason, count);
                return None;
            }
        };
        let mut found = None;
        for (i, answer) in answers.into_iter().enumerate() {
            let values = match answer {
                duckdb::Answer::Data { set, .. } => pair(
                    &set,
                    matches!(self.request.subject, Subject::AdditiveOver(_)),
                )
                .and_then(|answer| {
                    // Fixture replay coerces numeric results to the expected type.
                    // A type-only difference could otherwise save a passing test.
                    if answer.iter().all(numeric)
                        && scalar_type(&answer[0]) != scalar_type(&answer[1])
                    {
                        return Err("Use the same numeric type for both expressions.".into());
                    }
                    Ok(Observation { answer, set })
                }),
                duckdb::Answer::Refused(reason) => Err(reason),
                duckdb::Answer::Rejected(_) => {
                    self.progress.coverage.failed += 1;
                    self.progress.skip("Explicit DAX error.".into());
                    continue;
                }
                duckdb::Answer::RowLimit(reason) => {
                    self.progress.stop(self.runner, reason, 1);
                    continue;
                }
            };
            match values {
                Err(reason) => {
                    self.progress.coverage.refused += 1;
                    self.progress.skip(reason);
                }
                Ok(observation) => {
                    let values = &observation.answer;
                    if !shrinking {
                        self.progress.coverage.compared += 1;
                        self.progress.coverage.both_blank +=
                            u32::from(*values == [Value::Blank, Value::Blank]);
                    }
                    if self.comparison.differs(values) && found.is_none() {
                        found = Some((i, observation));
                    }
                }
            }
        }
        if found.is_none() && count < trials.len() as u32 {
            self.progress.stopped =
                Some("Insufficient query or row budget for remaining contexts.".into());
        }
        found
    }

    fn find(&mut self, body: &str, columns: &[String]) -> Result<Option<Witness>, String> {
        let functions = Edits::model_functions(&self.request.base.model)?;
        for index in 0..self.request.datasets {
            if !self.ready() {
                break;
            }
            let (pattern, mut data) = self.generator.generate(index);
            *self
                .progress
                .coverage
                .patterns
                .entry(pattern.into())
                .or_default() += 1;
            if !self.generator.valid(&mut data) {
                continue;
            }
            let mut trials = vec![];
            for filters in contexts(&data, columns, &self.generator.dates) {
                let query = query(body, &filters);
                let dax = Query::prepare(Dax::Query(&query), &functions)
                    .map_err(|d| d.message)?
                    .dax()
                    .to_owned();
                trials.push(Trial {
                    filters,
                    query,
                    dax,
                });
            }
            self.progress.coverage.datasets += 1;
            if let Some((i, observation)) = self.evaluate(&data, &trials, false) {
                let mut witness = Witness {
                    initial_rows: data.variable_rows(),
                    data,
                    trial: trials.swap_remove(i),
                    observation,
                    attempts: 0,
                    incomplete: false,
                };
                self.shrink(&mut witness);
                return Ok(Some(witness));
            }
        }
        Ok(None)
    }

    fn shrink(&mut self, hit: &mut Witness) {
        // Search subsets in increasing size for small inputs, including joint
        // deletions (a key and its dependents may have to disappear together).
        let n = hit.initial_rows;
        let original = hit.data.clone();
        if n <= 12 {
            for size in 0..n {
                for mask in 0..1_u32 << n {
                    if mask.count_ones() as usize != size {
                        continue;
                    }
                    let subset = original.subset(|i| mask & (1 << i) != 0);
                    if self.try_subset(hit, subset) || self.progress.stopped.is_some() {
                        return;
                    }
                }
            }
        } else {
            hit.incomplete = true;
            for i in (0..n).rev() {
                let subset = hit.data.subset(|j| i != j);
                self.try_subset(hit, subset);
                if self.progress.stopped.is_some() {
                    return;
                }
            }
        }
    }

    fn try_subset(&mut self, hit: &mut Witness, mut subset: Fixtures) -> bool {
        if !self.ready() {
            hit.incomplete = true;
            return false;
        }
        if !self.generator.valid(&mut subset) {
            return false;
        }
        let before = self.progress.coverage.refused + self.progress.coverage.failed;
        hit.attempts += 1;
        let answer = self.evaluate(&subset, std::slice::from_ref(&hit.trial), true);
        hit.incomplete |= self.progress.stopped.is_some()
            || self.progress.coverage.refused + self.progress.coverage.failed > before;
        if let Some((_, observation)) = answer {
            hit.data = subset;
            hit.observation = observation;
            return true;
        }
        false
    }
}

impl Search<'_> {
    fn run<'a>(&'a self, config: &'a Config, data: &'a Fixtures, budget: Budget) -> Run<'a> {
        Run {
            config,
            base: self.base,
            folder: self.folder,
            budget,
            fixtures: Some(data),
            edits: None,
            mode: Mode::Test,
            cancellation: self.cancellation.clone(),
            identity: Identity {
                roles: vec![],
                user: None,
            },
        }
    }

    pub fn execute(self) -> Result<SearchReport, String> {
        let start = Instant::now();
        let mut runner = Runner::new(self.budget).cancellable(self.cancellation.clone());
        if !self.tolerance.is_finite() || self.tolerance < 0. {
            return Err("Expected a finite, nonnegative double tolerance.".into());
        }
        if !(1..=10000).contains(&self.datasets) || self.columns.len() > 4 {
            return Err("Use 1-10000 datasets and at most four context columns.".into());
        }
        let confirmation = match self.confirmation {
            None if self.workspace.is_none() => None,
            Some(Location::Local) if self.workspace.is_none() => Some("local".to_string()),
            Some(Location::Hosted)
                if self
                    .workspace
                    .as_ref()
                    .is_some_and(|w| !w.trim().is_empty()) =>
            {
                Some("hosted".to_string())
            }
            _ => return Err("Use --confirm local or --confirm hosted --workspace <URL>.".into()),
        };
        mutate::checked(self.base)?;
        let model = &self.base.model;
        let semantics = duckdb::inferred(model)?;
        let (right, additive_over, expected) = match self.subject {
            Subject::Rewrite(right) => (right.to_string(), None, self.expected),
            Subject::AdditiveOver(c) => {
                if self.expected.is_some()
                    || !matches!(plan::reference(model, self.left)?, Target::Measure(_))
                    || !matches!(plan::reference(model, c)?, Target::Column { .. })
                {
                    return Err(
                        "Use a measure and --additive-over Table[Column], without --expect.".into(),
                    );
                }
                (
                    format!("SUMX(VALUES({c}), {})", self.left),
                    Some(c.to_owned()),
                    Some(Expected::Right),
                )
            }
        };
        let body = format!("\"left\",\n{}\n, \"right\",\n{right}\n", self.left);
        Statement::Query(query(&body, &[])).prepare(self.base, false)?;
        let live = LiveModel {
            model: model.clone(),
            unavailable: vec![],
        };
        let mut columns = plan::checked_contexts(
            &live,
            &Request {
                left: self.left,
                candidate: Candidate::Expression(&right),
                columns: self.columns.clone(),
                filters: vec![],
                query: None,
                tolerance: self.tolerance,
            },
            true,
        )?
        .columns;
        let mut progress = Progress::default();
        let mut generator = Generator::new(self.base, self.seed)?;
        generator.inspect([self.left, &right])?;
        if generator.missing_dates() {
            progress.skip("Cannot identify a physical date operand.".into());
            progress.stopped = Some("Time intelligence requires a physical date column.".into());
        }
        if self.columns.is_empty() {
            generator.prioritize_dates(&mut columns);
        }
        let comparison = Comparison {
            tolerance: Tolerance {
                absolute: self.tolerance,
                ..Default::default()
            },
            additive: additive_over.is_some(),
        };
        let hit = Local {
            request: &self,
            runner: &mut runner,
            progress: &mut progress,
            generator,
            comparison,
            db: DuckDb::default(),
        }
        .find(&body, &columns)?;
        let search_ms = start.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
        let expressions = [self.left.to_string(), right];
        let mut verdict = Verdict::NothingFound;
        let mut replay = vec![];
        let mut finding = None;
        if let Some(hit) = hit {
            verdict = Verdict::Unconfirmed;
            let mut power_bi = None;
            if self.confirmation.is_some() && semantics == Semantics::DirectLake {
                progress.coverage.refused += 1;
                progress.skip(
                    "Power BI fixtures use Import and cannot confirm Direct Lake semantics.".into(),
                );
            } else if let Some(target) = self.confirmation {
                match self.confirm(&mut runner, target, &hit) {
                    Ok((answer, proof)) => {
                        verdict = if comparison.confirms(&hit.observation.answer, &answer) {
                            Verdict::Confirmed
                        } else {
                            Verdict::EngineDisagreement
                        };
                        power_bi = Some(answer);
                        replay.push(proof);
                    }
                    Err(reason) => progress.stop(&runner, reason, 1),
                }
            }
            replay.insert(
                0,
                QueryResult {
                    dax: hit.trial.dax,
                    result_sets: vec![hit.observation.set],
                },
            );
            let suite = if let Some(expected) = expected
                && verdict != Verdict::EngineDisagreement
            {
                let side = match expected {
                    Expected::Left => 0,
                    Expected::Right => 1,
                };
                let query = query(
                    &format!("\"value\",\n{}\n", expressions[1 - side]),
                    &hit.trial.filters,
                );
                let suite = RegressionSuite {
                    cases: [RegressionCase {
                        id: "counterexample".into(),
                        kind: TestKind::Fixture,
                        input: RegressionQuery { query },
                        compare: RegressionComparison {
                            absolute_double: self.tolerance.to_string(),
                        },
                        expect: RegressionValue {
                            value: power_bi.as_ref().unwrap_or(&hit.observation.answer)[side]
                                .clone(),
                        },
                    }],
                };
                Suite::parse(&serde_json::to_string(&suite).unwrap(), self.base, &[])?;
                Some(suite)
            } else {
                None
            };
            finding = Some(Counterexample {
                dataset: progress.coverage.patterns.values().sum(),
                filters: hit.trial.filters,
                duckdb: hit.observation.answer,
                power_bi,
                initial_rows: hit.initial_rows,
                shrink_attempts: hit.attempts,
                shrink_incomplete: hit.incomplete,
                fixtures: hit.data.generated(),
                suite,
            });
        } else if progress.stopped.is_some()
            || !progress.coverage.skipped.is_empty()
            || progress.coverage.compared == progress.coverage.both_blank
        {
            verdict = Verdict::Inconclusive;
        }
        let coverage = progress.coverage;
        let mut message = match verdict {
            Verdict::NothingFound | Verdict::Inconclusive => format!(
                "Nothing found in {} datasets, {} contexts attempted, {} compared. Not proof of agreement.",
                coverage.datasets, coverage.contexts, coverage.compared
            ),
            Verdict::Unconfirmed => "DuckDB difference only. Unconfirmed by Power BI.".into(),
            Verdict::Confirmed => "Power BI reproduced both values.".into(),
            Verdict::EngineDisagreement => {
                "DuckDB and Power BI returned different answers. Do not use this as a regression."
                    .into()
            }
        };
        if finding.is_some() && additive_over.is_some() {
            message.push_str(" Additivity is a user-selected rule, not a general requirement.");
        }
        if let Some(reason) = &progress.stopped {
            message.push_str(&format!(" {reason}"));
        }
        let mut result = runner.finish(Ok(()));
        result.truncated |=
            progress.stopped.is_some() || finding.as_ref().is_some_and(|f| f.shrink_incomplete);
        if let Outcome::Ok { engine } = &mut result.outcome {
            engine.as_mut().unwrap().queries = replay;
            if verdict != Verdict::NothingFound {
                result.outcome = Outcome::Degraded {
                    engine: engine.take(),
                    reason: message.clone(),
                };
            }
        }
        Ok(SearchReport {
            result,
            verdict,
            message,
            seed: self.seed,
            tolerance: self.tolerance,
            semantics,
            expressions,
            additive_over,
            columns,
            coverage,
            search_ms,
            confirmation,
            finding,
            written: false,
        })
    }

    fn confirm(
        &self,
        runner: &mut Runner,
        target: Location,
        hit: &Witness,
    ) -> Result<([Value; 2], QueryResult), String> {
        runner.check_query_budget()?;
        // Fixture preflight must start on an unused runner. Debit all setup and
        // readback work, even when the helper fails or cannot confirm cleanup.
        let budget = Budget {
            queries: self.budget.queries - runner.report().used.queries,
            rows: self.budget.rows - runner.report().used.rows,
            time_ms: runner.remaining()?.as_millis() as u32,
        };
        if budget.queries as usize <= self.base.model.tables.len()
            || budget.rows as usize <= hit.data.rows()
            || budget.time_ms == 0
        {
            return Err("Insufficient budget for Power BI readback and confirmation.".into());
        }
        let config = Config {
            target: Some(target),
            workspace: self.workspace.clone(),
            ..Default::default()
        };
        let mut verifier = Runner::new(budget).cancellable(self.cancellation.clone());
        let mut values = None;
        let status = self
            .run(&config, &hit.data, budget)
            .with_fixture(&mut verifier, |live| {
                let query = live
                    .runner
                    .prepare(Dax::Query(&hit.trial.query), &Edits::default())?;
                let TypedResult::Rows(set, _) = live.runner.execute_typed(live.sessions, query)?
                else {
                    return Err("Power BI rejected the comparison.".into());
                };
                values = Some(pair(set, matches!(self.subject, Subject::AdditiveOver(_)))?);
                Ok(())
            });
        runner.charge_usage(verifier.report().used)?;
        status?;
        runner.remaining()?;
        if !verifier.is_clean() {
            return Err("Incomplete Power BI verification.".into());
        }
        Ok((
            values.ok_or("Missing Power BI values.")?,
            verifier
                .report()
                .queries
                .last()
                .ok_or("Missing Power BI replay.")?
                .clone(),
        ))
    }
}

#[test]
fn confirmation_requires_a_difference_in_power_bi_even_when_each_side_is_close() {
    let comparison = Comparison {
        tolerance: Tolerance {
            absolute: 1.,
            ..Default::default()
        },
        additive: false,
    };
    let local = [Value::Double(0.), Value::Double(1.5)];
    assert!(comparison.confirms(&local, &[Value::Double(0.1), Value::Double(1.6)]));
    assert!(!comparison.confirms(&local, &[Value::Double(0.7), Value::Double(0.8)]));
    assert!(!comparison.confirms(&local, &[Value::Double(0.), Value::Double(3.)]));
}
