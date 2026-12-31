//! Synthetic inputs only. The worker never receives a model path, M or connection details.
use super::{Case, Expect, Mode, Reply, Run, StructureColumns, Suite, scalar_type};
use command_group::{CommandGroup, GroupChild};
use dax_contract::{
    CommandResult, Outcome, QueryResult, ResultSet, ScalarType, Semantics, TestKind, TestReport,
    TestSource, TestVerdict, Value,
};
use dax_live::{Dax, Edits, LiveModel, Query, Runner};
use dax_model::{Cardinality, CrossFiltering, DataType, Expression, Model, PartitionKind};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

pub(super) mod checks;
mod recipe;
mod time;
pub use recipe::Recipe;

#[derive(Default)]
pub struct DuckDb {
    worker: Mutex<Option<Worker>>,
    isolated: bool,
}

struct Worker {
    child: GroupChild,
    home: std::path::PathBuf,
    staging: Option<tempfile::TempDir>,
    input: Sender<Vec<u8>>,
    output: Receiver<std::io::Result<String>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let killed = self.child.kill();
        if self.child.wait().is_err() || killed.is_err() {
            eprintln!("Could not confirm DuckDB worker cleanup.");
        }
    }
}

impl Worker {
    fn start() -> Result<Self, String> {
        let home = std::env::var_os("DAXWRIGHT_DUCKDB_HOME")
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".daxwright").join("duckdb")))
            .ok_or("Cannot locate the DuckDB package cache.")?;
        let mut child = Command::new("node")
            .env("DAXWRIGHT_DUCKDB_HOME", &home)
            .args([
                "--input-type=module",
                "--eval",
                include_str!("duckdb/worker.mjs"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .group_spawn()
            .map_err(|e| format!("DuckDB worker requires Node.js 22+ and npm: {e}"))?;
        let mut stdin = child.inner().stdin.take().unwrap();
        let stdout = BufReader::new(child.inner().stdout.take().unwrap());
        let (input, requests) = mpsc::channel::<Vec<u8>>();
        let (replies, output) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for request in requests {
                if stdin.write_all(&request).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for line in stdout.lines() {
                if replies.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            home,
            staging: None,
            input,
            output,
        })
    }

    fn send(&self, request: &impl serde::Serialize) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        self.input
            .send(bytes)
            .map_err(|_| "DuckDB worker stopped.".into())
    }

    // Node knows the platform-specific cache key. Only a miss needs a writable
    // directory, owned here because a forced stop cannot run JS finally.
    fn stage(&mut self) -> Result<(), String> {
        let mut directory = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory
            .recursive(true)
            .create(&self.home)
            .map_err(|e| format!("Cannot create DuckDB cache: {e}"))?;
        let staging = tempfile::Builder::new()
            .prefix("install-")
            .tempdir_in(&self.home)
            .map_err(|e| format!("Cannot stage DuckDB packages: {e}"))?;
        self.send(&staging.path())?;
        self.staging = Some(staging);
        Ok(())
    }

    fn exchange(&mut self, request: Json, runner: &Runner) -> Result<Vec<Answer>, String> {
        self.send(&request)?;
        loop {
            match self
                .output
                .recv_timeout(runner.remaining()?.min(Duration::from_millis(50)))
            {
                Ok(line) => {
                    let line = line.map_err(|e| e.to_string())?;
                    let reply: Response = serde_json::from_str(&line)
                        .map_err(|e| format!("Invalid DuckDB response: {e}"))?;
                    match reply {
                        Response::Stage if self.staging.is_none() => self.stage()?,
                        Response::Stage => {
                            return Err("Repeated DuckDB installation request.".into());
                        }
                        Response::Answers(items) => return Ok(items),
                        Response::Error(reason) => return Err(reason),
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("DuckDB worker exited without an answer.".into());
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Response {
    Stage,
    Answers(Vec<Answer>),
    Error(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Answer {
    Data {
        set: ResultSet,
        types: Vec<ScalarType>,
    },
    Refused(String),
    Rejected(String),
    RowLimit(String),
}

fn body(expr: &Option<Expression>) -> Option<&str> {
    expr.as_ref().map(Expression::text)
}

pub(super) fn expected_types(case: &Case) -> Json {
    let columns = match &case.expect {
        Expect::Value(v) => return json!(scalar_type(v)),
        Expect::Table { columns, .. } | Expect::Snapshot(columns) => columns.as_slice(),
        Expect::Structure {
            columns: StructureColumns::Projection(outputs),
            ..
        } => {
            return json!(
                outputs
                    .iter()
                    .filter_map(|output| output.ty.map(|ty| (&output.name, ty)))
                    .collect::<BTreeMap<_, _>>()
            );
        }
        Expect::Structure { columns, .. } => columns.required(),
        Expect::Error(_) => return Json::Null,
    };
    json!(
        columns
            .iter()
            .map(|c| (&c.name, c.ty))
            .collect::<BTreeMap<_, _>>()
    )
}

fn compiler_model(model: &Model, calendars: &time::Calendars<'_>) -> Result<Json, String> {
    let mut tables = Vec::new();
    for table in &model.tables {
        let group = table.calculation_group.as_ref().map(|g| json!({
            "precedence":g.precedence,
            "items":g.items.iter().enumerate().map(|(ordinal,item)| json!({"name":item.name,"ordinal":ordinal,"dax":body(&item.expression),
                "formatString":body(&item.format_string_definition)})).collect::<Vec<_>>(),
            "noSelection":g.no_selection.as_ref().and_then(|s|body(&s.expression)),
            "multipleOrEmpty":g.multiple_or_empty_selection.as_ref().and_then(|s|body(&s.expression)),
        }));
        let dax = match table.partitions.as_slice() {
            [p] if p.kind == PartitionKind::Calculated => {
                Some(body(&p.expression).ok_or("Missing calculated table expression.")?)
            }
            ps if ps.iter().any(|p| p.kind == PartitionKind::Calculated) => {
                return Err("Mixed calculated partitions.".into());
            }
            _ => None,
        };
        let mut columns = Vec::new();
        let mut keys = 0;
        let mut date_key = false;
        for c in &table.columns {
            let ty = match c.data_type {
                Some(DataType::String) => "string",
                Some(DataType::Int64) => "int",
                Some(DataType::Double) => "double",
                Some(DataType::Decimal) => "decimal",
                Some(DataType::Boolean) => "bool",
                Some(DataType::DateTime) => "datetime",
                None if c.expression.is_some() => "variant",
                _ => return Err("Local fixtures require explicit scalar column types.".into()),
            };
            let source = if dax.is_some() || group.is_some() {
                c.source_column.as_deref()
            } else {
                None
            };
            // Power BI clears other filters for a unique DateTime column even
            // without a Time category. The compiler requires both key and Time.
            let key = c.is_key || (ty == "datetime" && c.is_unique);
            if key {
                keys += 1;
                date_key |= ty == "datetime";
            }
            columns.push(
                json!({"name":c.name, "type":ty, "key":key, "nullable":c.is_nullable,
                "source":source, "dax":body(&c.expression), "formatString":c.format_string,
                "sortBy":c.sort_by_column}),
            );
        }
        if date_key && keys > 1 {
            return Err(
                "Local fixtures cannot represent multiple keys including a date key.".into(),
            );
        }
        let mut measures = Vec::new();
        for m in &table.measures {
            let expr = body(&m.expression).ok_or("Missing measure expression.")?;
            measures.push(json!({"name":m.name,"dax":expr,"formatString":m.format_string}));
        }
        let calendar = calendars.get(table.name.as_str()).map(|cal| {
            let groups = cal
                .groups
                .iter()
                .map(|g| json!({"unit":g.unit, "primary":g.primary}))
                .collect::<Vec<_>>();
            json!({"name":cal.name, "groups":groups})
        });
        tables.push(
            json!({"name":table.name, "columns":columns, "measures":measures,
                "calendars":calendar.as_slice(),
                "dataCategory":date_key.then_some("Time"), "dax":dax,"calculationGroup":group}),
        );
    }
    let mut relationships = Vec::new();
    for r in &model.relationships {
        if r.date_only
            || r.from_cardinality != Cardinality::Many
            || r.to_cardinality != Cardinality::One
            || r.cross_filtering == CrossFiltering::Automatic
        {
            return Err("Local fixtures require regular many-to-one relationships.".into());
        }
        let from = r.from.as_ref().ok_or("Missing relationship source.")?;
        let to = r.to.as_ref().ok_or("Missing relationship target.")?;
        let integrity = model
            .preview
            .as_ref()
            .and_then(|p| {
                p.fields
                    .get(&dax_model::facts::path(&["relationship", &r.name]))
            })
            .is_some_and(|fields| fields.contains_key("relyOnReferentialIntegrity"));
        relationships.push(json!({"name":r.name,"active":r.is_active,
            "assumeIntegrity":integrity,
            "from":{"table":from.table,"column":from.column},"to":{"table":to.table,"column":to.column},
            "crossFilter":if r.cross_filtering == CrossFiltering::BothDirections {"both"} else {"single"}}));
    }
    Ok(json!({"tables":tables,"relationships":relationships,"culture":model.culture}))
}

pub(super) fn inferred(model: &Model) -> Result<Semantics, String> {
    use dax_model::Mode::*;
    let mut physical = model
        .tables
        .iter()
        .flat_map(|t| &t.partitions)
        .filter(|p| p.kind != PartitionKind::Calculated)
        .map(|p| {
            if p.mode == Default {
                model.default_mode
            } else {
                p.mode
            }
        });
    let mode = physical.next().unwrap_or(model.default_mode);
    if physical.any(|other| other != mode) {
        return Err("Mixed model: specify --semantics import or directlake.".into());
    }
    match mode {
        Import | Default => Ok(Semantics::Import),
        DirectLake => Ok(Semantics::DirectLake),
        _ => Err("Specify --semantics import or directlake for this model.".into()),
    }
}

/// A private worker for a single fixture. Only query definitions vary.
pub(super) struct Replays<'a> {
    db: DuckDb,
    setup: Option<Json>,
    inspect: Box<dyn FnMut(&str) -> checks::Check + 'a>,
}

impl<'a> Replays<'a> {
    pub(super) fn new(run: &Run<'a>, semantics: Semantics) -> Result<Self, String> {
        let model = &run.base.model;
        let calendars = time::calendars(model, run.fixtures, semantics);
        let setup = json!({"pin": true, "model": compiler_model(model, &calendars)?,
            "semantics": semantics, "fixtures": run.fixtures});
        Ok(Self {
            db: DuckDb::default(),
            setup: Some(setup),
            inspect: Box::new(checks::inspector(model, run.fixtures, semantics, calendars)),
        })
    }

    pub(super) fn query(
        &mut self,
        runner: &Runner,
        dax: &str,
        schema: Json,
    ) -> Result<Answer, String> {
        let mut request = self.setup.take().unwrap_or_else(|| json!({"resume": true}));
        request["queries"] = json!([dax]);
        request["schemas"] = json!([schema]);
        let check = (self.inspect)(dax);
        request["checks"] = json!([check]);
        request["maxRows"] = json!(runner.report().budget.rows - runner.report().used.rows);
        let answer = self.db.exchange(request, runner, 1)?.pop().unwrap();
        match answer {
            Answer::Rejected(message) if !check.errors.contains(&message) => {
                Ok(Answer::Refused("Unattributed query rejection.".into()))
            }
            other => Ok(other),
        }
    }
}

impl DuckDb {
    /// Share the worker, but never the database, between independent callers.
    pub fn isolated() -> Self {
        Self {
            isolated: true,
            ..Self::default()
        }
    }

    fn exchange(
        &self,
        request: Json,
        runner: &Runner,
        count: usize,
    ) -> Result<Vec<Answer>, String> {
        let mut slot = loop {
            let remaining = runner.remaining()?;
            match self.worker.try_lock() {
                Ok(slot) => break slot,
                Err(TryLockError::WouldBlock) => {
                    std::thread::sleep(remaining.min(Duration::from_millis(5)));
                }
                Err(TryLockError::Poisoned(_)) => return Err("DuckDB worker failed.".into()),
            }
        };
        // Only put a worker back after consuming a complete response. A late
        // reply after cancellation or timeout must never reach the next call.
        let mut worker = if let Some(mut worker) = slot.take()
            && worker
                .child
                .try_wait()
                .map_err(|e| e.to_string())?
                .is_none()
        {
            worker
        } else {
            Worker::start()?
        };
        let answers = worker.exchange(request, runner)?;
        if let Some(staging) = worker.staging.take() {
            staging
                .close()
                .map_err(|e| format!("Cannot clear DuckDB staging: {e}"))?;
        }
        runner.remaining()?;
        if answers.len() != count {
            return Err("Missing local answers.".into());
        }
        *slot = Some(worker);
        Ok(answers)
    }

    pub(super) fn batch(
        &self,
        runner: &Runner,
        run: &Run<'_>,
        model: &Model,
        recipe: Option<&Recipe>,
        dax: &[String],
        schemas: &[Json],
    ) -> Result<Vec<Answer>, String> {
        runner.check_query_budget()?;
        let semantics = run
            .config
            .semantics
            .map_or_else(|| inferred(&run.base.model), Ok)?;
        let calendars = time::calendars(model, run.fixtures, semantics);
        let compiler = compiler_model(model, &calendars)?;
        let mut inspect = checks::inspector(model, run.fixtures, semantics, calendars);
        let checks: Vec<_> = dax.iter().map(|text| inspect(text)).collect();
        runner.remaining()?;
        let request = json!({"model":compiler, "semantics":semantics, "queries":dax,
            "schemas":schemas, "checks":checks, "isolated":self.isolated,
            "fixtures":run.fixtures, "recipe":recipe, "maxRows":run.budget.rows - runner.report().used.rows});
        self.exchange(request, runner, dax.len())
    }

    pub(super) fn execute(
        &self,
        suite: &Suite,
        run: &Run<'_>,
        recipe: Option<&Recipe>,
        baselines: &BTreeMap<usize, &[Vec<Value>]>,
        mut report: TestReport,
    ) -> CommandResult {
        let runner = Runner::new(run.budget).cancellable(run.cancellation.clone());
        report.source = TestSource::LocalDuckDb;
        let mut queries = vec![];
        let mut rows = 0;
        let mut attempted = 0;
        let status = (|| -> Result<(), String> {
            let semantics = run
                .config
                .semantics
                .map_or_else(|| inferred(&run.base.model), Ok)?;
            report.semantics = Some(semantics);
            if matches!(run.mode, Mode::Record) {
                return Err("Record reference snapshots with Power BI, not DuckDB.".into());
            }
            if run.identity.user.is_some() || !run.identity.roles.is_empty() {
                return Err("Local DuckDB cannot verify Power BI identities or roles.".into());
            }
            if run.base.has_errors() || suite.cases.len() > run.budget.queries as usize {
                return Err("Incomplete model or too many cases for the query budget.".into());
            }
            if recipe.is_none()
                && (run.fixtures.is_none()
                    || suite.cases.iter().any(|c| c.kind != TestKind::Fixture))
            {
                return Err(
                    "DuckDB needs synthetic fixture cases and --fixtures, or a synthetic recipe."
                        .into(),
                );
            }
            let model = if let Some(candidate) = run.edits {
                Edits::between(
                    &LiveModel {
                        model: run.base.model.clone(),
                        unavailable: vec![],
                    },
                    candidate,
                )?;
                &candidate.model
            } else {
                &run.base.model
            };
            let mut runnable = Vec::new();
            for (i, case) in suite.cases.iter().enumerate() {
                if let Some(reason) = &case.blocked {
                    report.cases[i] = case.result(TestVerdict::NotRun, reason);
                } else if case.parameters.is_empty() {
                    runnable.push((i, case));
                } else {
                    report.cases[i] = case.result(
                        TestVerdict::NotRun,
                        "Typed query parameters require Power BI; DuckDB cannot bind them.",
                    );
                }
            }
            if runnable.is_empty() {
                return Ok(());
            }
            let functions = Edits::model_functions(model)?;
            report.injected_definitions = functions.definition_count();
            let dax = runnable
                .iter()
                .map(|(_, case)| {
                    runner.remaining()?;
                    Query::prepare(Dax::Query(&case.query), &functions)
                        .map(|q| q.dax().to_owned())
                        .map_err(|d| d.message)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let schemas: Vec<_> = runnable
                .iter()
                .map(|(_, case)| expected_types(case))
                .collect();
            let answers = self.batch(&runner, run, model, recipe, &dax, &schemas)?;
            for ((i, case), (answer, dax)) in runnable.into_iter().zip(answers.into_iter().zip(dax))
            {
                attempted += 1;
                let baseline = baselines.get(&i).copied();
                let (mut result, result_sets) = match answer {
                    Answer::Data { set, types } => {
                        let n = u32::try_from(set.rows.len())
                            .map_err(|_| "Local row limit exceeded.")?;
                        if n > run.budget.rows - rows {
                            return Err("Local row limit exceeded.".into());
                        }
                        rows += n;
                        (case.assess(Reply::Rows(&set, types), baseline)?, vec![set])
                    }
                    Answer::Rejected(message) => (
                        case.assess(Reply::Rejected(vec![message]), baseline)?,
                        vec![],
                    ),
                    Answer::RowLimit(reason) | Answer::Refused(reason) => {
                        report.cases[i] = case.result(TestVerdict::NotRun, &reason);
                        continue;
                    }
                };
                result.query = Some(queries.len());
                report.comparisons += 1;
                report.cases[i] = result;
                queries.push(QueryResult { dax, result_sets });
            }
            runner.remaining().map(|_| ())
        })();
        if status.is_err() {
            for case in &mut report.cases {
                if case.verdict == TestVerdict::NotRun {
                    case.message = "Local setup or execution failed. See JSON reason.".into();
                }
            }
        }
        let mut result = Suite::finish(runner, status, report);
        let used = match &mut result.outcome {
            Outcome::Ok { engine: Some(e) }
            | Outcome::Degraded {
                engine: Some(e), ..
            } => {
                e.queries = queries;
                Some(&mut e.used)
            }
            Outcome::Refused {
                engine: Some(e), ..
            } => Some(&mut e.used),
            _ => None,
        };
        if let Some(used) = used {
            used.rows = rows;
            used.queries = attempted;
        }
        result
    }
}
