use crate::query::{dax_span, diagnostic};
use crate::{Catalog, Dax, Edits, Execution, LiveModel, Parameters, Query, failure, visible};
use dax_contract::{
    Budget, Column, CommandResult, Diagnostic, EngineReport, Outcome, QueryResult, ResultSet,
    ScalarType, Severity, Usage, Value,
};
use dax_model::Load;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use xmla_rs::tmschema::{Measure, Model, Partition};
use xmla_rs::{ColumnType, Connection, Error, ResultEvent, ServerMessage, Value as Cell};

pub const DEFAULT_BUDGET: Budget = Budget {
    queries: 1,
    rows: 100,
    time_ms: 30_000,
};
pub(super) const TIMEOUT: &str = "DAX time budget exhausted. The request was not retried.";

fn scalar(cell: Cell) -> Result<Value, String> {
    Ok(match cell {
        Cell::Blank => Value::Blank,
        Cell::Text(s) => Value::String(s),
        Cell::Integer(n) => Value::Integer(n),
        Cell::Double(n) => Value::Double(n),
        Cell::Boolean(b) => Value::Boolean(b),
        Cell::DateTime(dt) => Value::DateTime(dt.format("%Y-%m-%dT%H:%M:%S%.f").to_string()),
        Cell::Decimal(d) => {
            let d = d.normalize();
            let units = 4u32
                .checked_sub(d.scale())
                .and_then(|n| d.mantissa().checked_mul(10_i128.pow(n)))
                .and_then(|v| i64::try_from(v).ok())
                .ok_or("Engine decimal cannot be represented exactly as DAX currency.")?;
            Value::Currency(units)
        }
        _ => return Err("Unsupported engine cell type; no conversion to text attempted.".into()),
    })
}

enum Event {
    Start(Vec<(String, ColumnType)>),
    Row(Vec<Cell>),
    End,
    Warning(ServerMessage),
}

fn event(item: xmla_rs::Result<ResultEvent>) -> xmla_rs::Result<Event> {
    Ok(match item? {
        ResultEvent::RowsetStart(columns) => {
            Event::Start(columns.into_iter().map(|c| (c.name, c.data_type)).collect())
        }
        ResultEvent::Row(row) => Event::Row(row),
        ResultEvent::RowsetEnd => Event::End,
        ResultEvent::Warning(message) => Event::Warning(message),
        _ => return Err(Error::Protocol("Unrecognized result event".into())),
    })
}

fn declared_type(ty: ColumnType) -> Result<ScalarType, String> {
    Ok(match ty {
        ColumnType::Variant => ScalarType::Variant,
        ColumnType::Text => ScalarType::String,
        ColumnType::Integer => ScalarType::Integer,
        ColumnType::Decimal => ScalarType::Currency,
        ColumnType::Double => ScalarType::Double,
        ColumnType::Boolean => ScalarType::Boolean,
        ColumnType::DateTime => ScalarType::DateTime,
        _ => return Err("Unsupported engine column type.".into()),
    })
}

pub enum TypedResult<'a> {
    Rows(&'a ResultSet, Vec<ScalarType>),
    Rejected(Vec<String>),
}

fn query_rejection(e: &xmla_rs::ServerError) -> bool {
    !e.is_session_lost()
        && !e.is_throttled()
        && !e.is_unavailable()
        && e.messages.iter().any(|m| {
            m.severity != xmla_rs::Severity::Warning
                && (m.location.is_some() || m.text.starts_with("Query ("))
        })
}

fn message(query: &Query<'_>, m: &ServerMessage, impersonating: bool) -> Diagnostic {
    // Some engine errors have only the English description's point location.
    let prefix = m
        .text
        .strip_prefix("Query (")
        .and_then(|s| s.split_once(") "))
        .and_then(|(position, text)| {
            let (line, col) = position.split_once(',')?;
            Some((line.trim().parse().ok()?, col.trim().parse().ok()?, text))
        });
    let span = m
        .location
        .and_then(|loc| {
            query.span(
                loc.start_line,
                loc.start_column,
                loc.end_line,
                loc.end_column,
            )
        })
        .or_else(|| prefix.and_then(|(line, col, _)| query.span(line, col, line, col)));
    let text = if impersonating {
        if m.severity == xmla_rs::Severity::Warning {
            "Engine warning under the requested identity. Message text withheld."
        } else {
            "Engine error under the requested identity. Check the DAX and whether this identity can see the referenced objects."
        }
    } else if !query.parameters.is_empty() {
        "Power BI reported a problem with parameterized DAX. Check the indicated expression and parameter types. Message text withheld to protect values."
    } else {
        prefix.map_or(m.text.as_str(), |(_, _, text)| text)
    };
    let mut d = *diagnostic(
        "engine-error",
        text.into(),
        span.unwrap_or_else(|| dax_span(0, 0)),
    );
    if let Some(code) = m.code {
        d.message.push_str(&format!(" ({code:#010x})"));
    }
    if m.severity == xmla_rs::Severity::Warning {
        d.severity = Severity::Warning;
        d.code = "engine-warning".into();
    }
    d
}

/// Metadata read on either side of a replay. Missing versions are not evidence of drift.
#[derive(Clone, PartialEq)]
pub(super) struct Snapshot {
    model: Model,
    partitions: Vec<Partition>,
    measures: Vec<Measure>,
}

fn ignore_missing<T>(before: &mut Option<T>, after: &mut Option<T>) {
    if before.is_none() || after.is_none() {
        *before = None;
        *after = None;
    }
}

fn same_model(a: &mut Model, b: &mut Model) -> bool {
    ignore_missing(&mut a.version, &mut b.version);
    ignore_missing(&mut a.modified_time, &mut b.modified_time);
    ignore_missing(
        &mut a.structure_modified_time,
        &mut b.structure_modified_time,
    );
    a == b
}

impl Snapshot {
    fn read(
        c: &mut Connection,
        model: Model,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        check()?;
        let mut partitions = c
            .metadata::<Partition>()
            .map_err(|e| failure("Read refresh version", e))?;
        check()?;
        let mut measures = c
            .metadata::<Measure>()
            .map_err(|e| failure("Read measure version", e))?;
        partitions.sort_by_key(|p| p.id);
        measures.sort_by_key(|m| m.id);
        #[cfg(feature = "live-tests")]
        crate::drift::project(&mut partitions, &mut measures);
        Ok(Self {
            model,
            partitions,
            measures,
        })
    }

    /// A partition refresh alone is not a model change.
    fn model_changed(mut self, after: Self) -> bool {
        for partition in &mut self.partitions {
            partition.refreshed_time = None;
            partition.refresh_bookmark = None;
        }
        self.changed(after)
    }

    fn changed(mut self, mut after: Self) -> bool {
        if !same_model(&mut self.model, &mut after.model) {
            return true;
        }
        for (a, b) in self.partitions.iter_mut().zip(&mut after.partitions) {
            ignore_missing(&mut a.modified_time, &mut b.modified_time);
            ignore_missing(&mut a.refreshed_time, &mut b.refreshed_time);
            ignore_missing(&mut a.refresh_bookmark, &mut b.refresh_bookmark);
        }
        for (a, b) in self.measures.iter_mut().zip(&mut after.measures) {
            ignore_missing(&mut a.modified_time, &mut b.modified_time);
            ignore_missing(
                &mut a.structure_modified_time,
                &mut b.structure_modified_time,
            );
        }
        self.partitions != after.partitions || self.measures != after.measures
    }
}

#[derive(Clone)]
pub(super) enum Version {
    Full(Box<Snapshot>),
    Visible(Cell),
}

impl Version {
    pub(super) fn read(
        c: &mut Connection,
        edits: bool,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        match c.metadata::<Model>() {
            Err(Error::Server(e)) if visible::denied(e.messages.iter().map(|m| m.code)) => {
                if edits {
                    return Err(visible::EDITS.into());
                }
                check()?;
                visible::stamp(c).map(Self::Visible)
            }
            rows => Ok(Self::Full(Box::new(Snapshot::read(
                c,
                one_model(rows)?,
                check,
            )?))),
        }
    }

    pub(super) fn load(
        &self,
        c: &mut Connection,
        catalog: &Catalog,
        edits: bool,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<LiveModel, String> {
        match self {
            Self::Visible(_) => {
                check()?;
                visible::load(c)
            }
            Self::Full(_) => {
                let (rows, unavailable) =
                    crate::rows::Rows::read_checked(c, edits.then_some(catalog.level), check)?;
                catalog.assemble(rows, unavailable)
            }
        }
    }

    pub(super) fn verify(
        self,
        c: &mut Connection,
        changed: &str,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        let drift = match self {
            Self::Visible(before) => before != visible::stamp(c)?,
            Self::Full(before) => {
                let model = read_model(c)?;
                before.model_changed(Snapshot::read(c, model, check)?)
            }
        };
        if drift { Err(changed.into()) } else { Ok(()) }
    }

    fn recheck(self, runner: &Runner, c: &mut Sessions, changed: &str) -> Result<(), String> {
        runner
            .cancellation
            .timed(c.metadata(), runner.remaining()?, |c| {
                self.verify(c, changed, || runner.remaining().map(|_| ()))
            })
    }
}

/// A full replay check also covers publication until the next query.
pub struct Replays {
    before: Version,
    checked_queries: Option<u32>,
    changed: &'static str,
}

impl Replays {
    pub fn check(&mut self, runner: &Runner, c: &mut Sessions) -> Result<(), String> {
        if let Version::Full(before) = &self.before
            && c.binding.is_some()
            && before.model.version.is_some()
        {
            let mut after =
                runner
                    .cancellation
                    .timed(c.metadata(), runner.remaining()?, read_model)?;
            if !same_model(&mut before.model.clone(), &mut after) {
                return Err(self.changed.into());
            }
        } else {
            self.before.clone().recheck(runner, c, self.changed)?;
            self.checked_queries = Some(runner.report.used.queries);
        }
        Ok(())
    }

    pub fn finish(self, runner: &Runner, c: &mut Sessions) -> Result<(), String> {
        if self.checked_queries != Some(runner.report.used.queries) {
            self.before.recheck(runner, c, self.changed)?;
        }
        Ok(())
    }
}

/// Only the verified query connection can execute DAX. Without impersonation
/// the caller's connection also handles discovery.
pub struct Sessions {
    pub(super) query: Connection,
    metadata: Option<Connection>,
    reusable: bool,
    binding: Option<Box<(Catalog, Snapshot, LiveModel)>>,
}

impl Sessions {
    pub(super) fn new(query: Connection, reusable: bool) -> Self {
        Self {
            query,
            metadata: None,
            reusable,
            binding: None,
        }
    }

    fn metadata(&mut self) -> &mut Connection {
        self.metadata.as_mut().unwrap_or(&mut self.query)
    }
}

/// One invocation, sharing a deadline and row allowance across replay queries.
pub struct Runner {
    cancellation: Cancellation,
    connected: bool,
    preflight_identity: Option<dax_contract::Identity>,
    parameters: Parameters,
    start: Instant,
    report: EngineReport,
    diagnostics: Vec<Diagnostic>,
    warnings: Vec<String>,
    truncated: bool,
    rejected: Option<QueryResult>,
    last_types: Vec<Vec<ColumnType>>,
}

enum Rejection {
    Abort,
    Discard,
    KeepPrefix,
}

impl Runner {
    pub fn new(budget: Budget) -> Self {
        Self {
            cancellation: Cancellation::default(),
            connected: false,
            preflight_identity: None,
            parameters: Parameters::default(),
            start: Instant::now(),
            report: EngineReport {
                budget,
                used: Budget {
                    queries: 0,
                    rows: 0,
                    time_ms: 0,
                },
                queries: Vec::new(),
                fingerprints: None,
                identity: None,
                comparison: None,
                profile: None,
                cleanup: None,
                fixtures: None,
                finding: None,
                nodes: None,
            },
            diagnostics: Vec::new(),
            warnings: Vec::new(),
            truncated: false,
            rejected: None,
            last_types: Vec::new(),
        }
    }

    pub fn set_parameters(&mut self, parameters: &Parameters) {
        self.parameters.clone_from(parameters);
    }

    pub fn validate_parameters(
        &mut self,
        input: Dax<'_>,
        parameters: &Parameters,
    ) -> Result<(), String> {
        let errors = parameters.diagnostics(input);
        if errors.is_empty() {
            return Ok(());
        }
        let reason = errors[0].message.clone();
        self.diagnostics.extend(errors);
        Err(reason)
    }

    /// Trace sessions use a dedicated connection rather than an Execution.
    pub fn cancellable(mut self, cancellation: Cancellation) -> Self {
        self.cancellation = cancellation;
        self
    }

    pub fn record_inputs(&mut self, input: Dax<'_>, compare: Option<&str>) {
        self.report.fingerprints = Some(Box::new(dax_contract::Fingerprints {
            meaning: dax_contract::MATCH_MEANING.into(),
            input: input.fingerprint(),
            compare: compare.map(|text| Dax::Query(text).fingerprint()),
        }));
    }

    pub fn remaining(&self) -> Result<Duration, String> {
        self.cancellation.check()?;
        Duration::from_millis(self.report.budget.time_ms.into())
            .checked_sub(self.start.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| TIMEOUT.into())
    }

    fn engine_error(&mut self, query: &Query<'_>, error: Error) -> String {
        if let Error::Server(e) = &error {
            let impersonating = self.report.identity.is_some();
            self.diagnostics
                .extend(e.messages.iter().map(|m| message(query, m, impersonating)));
            if !e.is_session_lost() && !e.is_throttled() {
                // Redacted errors cannot reliably distinguish a hidden object
                // from a bad expression. Don't compare or retry that rejection.
                if impersonating {
                    return "The engine rejected the query under the requested identity. See diagnostics.".into();
                }
                // Only a query-local rejection can stand in for a comparison
                // side. Never continue a pair on a system or session error.
                if query_rejection(e) {
                    self.rejected = Some(QueryResult {
                        dax: query.dax().to_owned(),
                        result_sets: vec![],
                    });
                }
                return "The engine rejected the DAX. See diagnostics.".into();
            }
        }
        failure("DAX query", error)
    }

    /// Check before an optional cache clear as well as before Execute.
    pub fn check_query_budget(&self) -> Result<(), String> {
        self.remaining()?;
        if self.report.used.queries >= self.report.budget.queries {
            return Err("DAX query budget exhausted.".into());
        }
        if self.report.used.rows >= self.report.budget.rows {
            return Err("DAX row budget exhausted.".into());
        }
        Ok(())
    }

    fn begin(&mut self) -> Result<(), String> {
        self.check_query_budget()?;
        self.report.used.queries += 1;
        Ok(())
    }

    fn collect(
        &mut self,
        query: Query<'_>,
        stream: impl Iterator<Item = xmla_rs::Result<Event>>,
    ) -> Result<(), String> {
        let mut sets = Vec::new();
        let mut current = None;
        self.last_types.clear();
        for item in stream {
            self.remaining()?;
            let event = match item {
                Ok(event) => event,
                Err(e) => {
                    let reason = self.engine_error(&query, e);
                    if let Some(rejected) = &mut self.rejected
                        && sets.len() < query.evaluations
                    {
                        // Only RowsetEnd establishes a complete EVALUATE.
                        rejected.result_sets = sets;
                    }
                    return Err(reason);
                }
            };
            match event {
                Event::Start(columns) if current.is_none() => {
                    let mut types = Vec::new();
                    current = Some(ResultSet {
                        columns: columns
                            .into_iter()
                            .map(|(name, ty)| {
                                types.push(ty);
                                Column {
                                    name,
                                    node_id: None,
                                }
                            })
                            .collect(),
                        rows: Vec::new(),
                    });
                    self.last_types.push(types);
                }
                Event::Row(row) => {
                    let set = current.as_mut().ok_or("Engine row without columns.")?;
                    if row.len() != set.columns.len() {
                        return Err("Engine row width does not match column count.".into());
                    }
                    // One lookahead distinguishes exactly full from truncated.
                    if self.report.used.rows == self.report.budget.rows {
                        self.truncated = true;
                        sets.push(current.take().unwrap());
                        break;
                    }
                    self.report.used.rows += 1;
                    set.rows
                        .push(row.into_iter().map(scalar).collect::<Result<_, _>>()?);
                }
                Event::End => sets.push(current.take().ok_or("Unexpected end of engine result.")?),
                Event::Warning(m) => {
                    self.diagnostics
                        .push(message(&query, &m, self.report.identity.is_some()))
                }
                _ => return Err("Unexpected nested engine result.".into()),
            }
        }
        if current.is_some() || (!self.truncated && sets.len() != query.evaluations) {
            return Err("Engine returned an incomplete DAX result.".into());
        }
        self.preparation_warning(&query);
        self.report.queries.push(QueryResult {
            dax: query.dax,
            result_sets: sets,
        });
        Ok(())
    }

    /// Never retry an Execute. On error discard the session and finish with the reason.
    pub fn execute(&mut self, connection: &mut Sessions, query: Query<'_>) -> Result<(), String> {
        self.execute_inner(connection, query, Rejection::Abort)
    }

    /// Record a DAX rejection as an empty list of result sets. Other failures
    /// still end the session. Never compare a truncated prefix as a full set.
    pub fn execute_side(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
    ) -> Result<(), String> {
        self.execute_inner(connection, query, Rejection::Discard)
    }

    /// Preserve declared XMLA types even for a zero-row result. Only query-local
    /// rejections are data; a session failure can never satisfy a negative test.
    pub fn execute_typed(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
    ) -> Result<TypedResult<'_>, String> {
        if query.evaluations != 1 {
            return Err("Expected one result set.".into());
        }
        let start = self.diagnostics.len();
        self.execute_side(connection, query)?;
        if self.truncated || self.has_engine_warnings() {
            return Err("Incomplete test result: row cap or engine warning.".into());
        }
        match &self.report.queries.last().unwrap().result_sets[..] {
            [set] => Ok(TypedResult::Rows(
                set,
                self.last_types
                    .pop()
                    .unwrap()
                    .into_iter()
                    .map(declared_type)
                    .collect::<Result<_, _>>()?,
            )),
            [] => Ok(TypedResult::Rejected(
                self.diagnostics[start..]
                    .iter()
                    .filter(|d| d.code == "engine-error")
                    .map(|d| d.message.clone())
                    .collect(),
            )),
            _ => Err("Expected one result set.".into()),
        }
    }

    /// Keep the schema of every EVALUATE, even when it produced no rows.
    /// Unlike a negative test, a rejected comparison side is never evidence.
    pub fn execute_tables(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
    ) -> Result<Vec<Vec<ScalarType>>, String> {
        self.execute(connection, query)?;
        self.table_types()
    }

    fn table_types(&mut self) -> Result<Vec<Vec<ScalarType>>, String> {
        if self.truncated || self.has_engine_warnings() {
            return Err("Incomplete comparison: row cap or engine warning.".into());
        }
        self.last_types
            .drain(..)
            .map(|types| types.into_iter().map(declared_type).collect())
            .collect()
    }

    fn execute_inner(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
        rejection: Rejection,
    ) -> Result<(), String> {
        let remaining = self.remaining()?;
        let cancellation = self.cancellation.clone();
        cancellation.timed(&mut connection.query, remaining, |connection| {
            let cancel = connection.canceller();
            self.begin()?;
            self.rejected = None;
            let request = self.parameters.request(query.dax(), &query.parameters)?;
            let result = match connection.query_stream(request) {
                Ok(mut stream) => {
                    let result = self.collect(query, stream.by_ref().map(event));
                    if self.truncated
                        && let Err(error) = cancel.cancel()
                    {
                        self.warnings.push(failure("Cancel truncated query", error));
                    }
                    result
                }
                Err(e) => Err(self.engine_error(&query, e)),
            };
            if let Some(mut rejected) = self.rejected.take() {
                match rejection {
                    Rejection::Abort => return result,
                    Rejection::Discard => rejected.result_sets.clear(),
                    Rejection::KeepPrefix => (),
                }
                self.report.queries.push(rejected);
            } else {
                result?;
            }
            Ok(())
        })
    }

    pub fn report(&self) -> &EngineReport {
        &self.report
    }

    /// A partial explanation must disclose the limits of the binding model.
    pub fn note_metadata(&mut self, live: &LiveModel) {
        if let Some(note) = crate::availability_note(&live.unavailable) {
            self.warnings.push(note);
        }
    }

    /// ExecutionMetrics has no session ID. Isolate it by application name.
    /// Traces never use a View As session, or contribute replay text or cells.
    pub fn with_trace_connection<T>(
        &mut self,
        target: crate::Target<'_>,
        work: impl FnOnce(&mut Self, &mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_profile_connection(target, None, false, false, |runner, connection, _| {
            work(runner, connection).map(|value| (value, false))
        })
        .map(|(value, _)| value)
    }

    /// `work` returns true only after a clean series and trace deletion.
    /// The returned bool says whether the model was verified across `work`.
    /// With edits this is mandatory; otherwise only a hint depends on it.
    pub fn with_profile_connection<T>(
        &mut self,
        target: crate::Target<'_>,
        cache: Option<&crate::ServiceCache>,
        edits: bool,
        check_hint: bool,
        work: impl FnOnce(&mut Self, &mut Connection, Option<LiveModel>) -> Result<(T, bool), String>,
    ) -> Result<(T, bool), String> {
        const CHANGED: &str = "The model changed during the profile. Run the profile again.";
        let mut execution = Execution::from(target).cancellable(self.cancellation.clone());
        execution.cache = cache;
        let (mut sessions, key) =
            execution.acquire(self.remaining()?, self.report.budget.time_ms, true)?;
        let mut verified = edits;
        let result = self.remaining().and_then(|_| {
            if !edits {
                if !check_hint {
                    return work(self, &mut sessions.query, None);
                }
                let before = self.replays(&mut sessions, CHANGED);
                let (value, clean) = work(self, &mut sessions.query, None)?;
                verified = before.and_then(|b| b.finish(self, &mut sessions)).is_ok();
                return Ok((value, clean && verified));
            }
            self.on_catalog(&mut sessions, target, |r, c, catalog| {
                r.on_model(c, catalog, true, CHANGED, |r, c, live, _| {
                    work(r, &mut c.query, Some(live))
                })
            })
        });
        let close = match (cache, key) {
            (Some(cache), Some(key))
                if matches!(result, Ok((_, true))) && self.remaining().is_ok() =>
            {
                cache.put(key, sessions)
            }
            _ => Some(sessions.query),
        };
        let closed = close.map(Connection::close).transpose();
        let (value, _) = result?;
        closed.map_err(|_| "Could not close the XMLA session.")?;
        Ok((value, verified))
    }

    fn preparation_warning(&mut self, query: &Query<'_>) {
        if let Some(warning) = &query.warning
            && !self.warnings.contains(warning)
        {
            self.warnings.push(warning.clone());
        }
    }

    pub fn trace_query(
        &mut self,
        connection: &mut Connection,
        query: &Query<'_>,
        activity: xmla_rs::trace::ActivityId,
    ) -> Result<Vec<xmla_rs::Rowset>, String> {
        self.trace_query_inner(connection, query, activity, false)?
            .ok_or_else(|| "Profile query failed; check DAX and model access.".into())
    }

    /// A query-local rejection during an untraced warm-up can rule out one
    /// projection. Transport, session and budget failures must stop the series.
    pub fn try_trace_query(
        &mut self,
        connection: &mut Connection,
        query: &Query<'_>,
        activity: xmla_rs::trace::ActivityId,
    ) -> Result<Option<Vec<xmla_rs::Rowset>>, String> {
        self.trace_query_inner(connection, query, activity, true)
    }

    fn trace_query_inner(
        &mut self,
        connection: &mut Connection,
        query: &Query<'_>,
        activity: xmla_rs::trace::ActivityId,
        skip_rejected: bool,
    ) -> Result<Option<Vec<xmla_rs::Rowset>>, String> {
        let request = self.parameters.request(query.dax(), &query.parameters)?;
        self.begin()?;
        let Some(result) = self
            .cancellation
            .timed(connection, self.remaining()?, |c| {
                match c.query_with_activity(request, activity) {
                    Ok(result) => Ok(Some(result)),
                    Err(Error::Server(e)) if skip_rejected && query_rejection(&e) => Ok(None),
                    Err(Error::Server(e)) if !query.parameters.is_empty() => {
                        let detail = e.primary().map(|m| message(query, m, false));
                        Err(match detail {
                            Some(d) => {
                                format!("{} DAX bytes {}..{}.", d.message, d.span.start, d.span.end)
                            }
                            None => {
                                "Profile query failed. Check DAX, parameter types and model access."
                                    .into()
                            }
                        })
                    }
                    Err(_) => Err("Profile query failed; check DAX and model access.".into()),
                }
            })?
        else {
            return Ok(None);
        };
        if !result.warnings.is_empty() || result.rowsets.len() != query.evaluations {
            return Err("Incomplete query result or engine warning; measurement discarded.".into());
        }
        for set in &result.rowsets {
            self.charge_rows(set.rows.len().try_into().map_err(|_| "Too many rows.")?)?;
        }
        self.preparation_warning(query);
        Ok(Some(result.rowsets))
    }

    /// Account for a separately bounded operation without retaining its results.
    pub fn charge_usage(&mut self, used: Budget) -> Result<(), String> {
        if used.queries > self.report.budget.queries - self.report.used.queries {
            return Err("DAX query budget exhausted.".into());
        }
        self.report.used.queries += used.queries;
        self.charge_rows(used.rows)
    }

    /// Owner-only setup must consume the same budget but never publish
    /// unrestricted rows or diagnostics in a view-as report.
    pub fn preflight<T>(
        &mut self,
        execution: &Execution<'_>,
        work: impl FnOnce(&mut Runner) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.connected || self.report.used.queries != 0 {
            return Err("Setup must precede query execution.".into());
        }
        // Setup charges queries as the owner. Pin the requested identity for
        // the next open, but don't report it until the driver confirms it.
        self.preflight_identity = execution.identity.clone();
        self.report.identity = None;
        let mut setup = Self::new(self.report.budget);
        setup.start = self.start;
        let result = work(&mut setup);
        self.charge_usage(setup.report.used)?;
        self.truncated |= setup.truncated;
        let value = result?;
        if !setup.warnings.is_empty() || setup.has_engine_warnings() {
            return Err("Setup produced engine warnings.".into());
        }
        Ok(value)
    }

    /// Recheck the marker on the connected catalog before sending any DAX.
    pub fn verify_annotation(
        &self,
        sessions: &mut Sessions,
        name: &str,
        expected: &str,
    ) -> Result<(), String> {
        self.cancellation.timed(sessions.metadata(), self.remaining()?, |c| {
            let rows = c.discover(&xmla_rs::DiscoverRequest::new("TMSCHEMA_ANNOTATIONS"))
                .map_err(|_| "Cannot verify the model annotation.")?;
            let key = rows.column_index("Name").ok_or("Missing annotation name.")?;
            let value = rows.column_index("Value").ok_or("Missing annotation value.")?;
            let mut found = rows.rows.iter().filter(|row| matches!(row.get(key), Some(Cell::Text(n)) if n == name));
            if !matches!(found.next().and_then(|row| row.get(value)), Some(Cell::Text(v)) if v == expected)
                || found.next().is_some() {
                return Err("Missing, changed or ambiguous model annotation.".into());
            }
            Ok(())
        })
    }

    /// Row probes unpack a bounded table from one cell of a verified visual.
    pub fn charge_rows(&mut self, rows: u32) -> Result<(), String> {
        if rows > self.report.budget.rows - self.report.used.rows {
            return Err("DAX row budget exhausted.".into());
        }
        self.report.used.rows += rows;
        Ok(())
    }

    /// Keep attempted text and usage, but let the debugger discard the full visual
    /// before the next replay. Only query-local errors allow another attempt.
    pub fn execute_replay(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
    ) -> Result<Vec<ResultSet>, String> {
        self.replay(connection, query, Rejection::Discard)
    }

    /// For independent EVALUATEs only. A query-local rejection preserves the
    /// complete prefix. Warnings invalidate the statement; other errors abort.
    pub fn execute_replay_prefix(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
    ) -> Result<Vec<ResultSet>, String> {
        let mut sets = self.replay(connection, query, Rejection::KeepPrefix)?;
        if self.truncated {
            sets.pop();
        }
        Ok(sets)
    }

    fn replay(
        &mut self,
        connection: &mut Sessions,
        query: Query<'_>,
        rejection: Rejection,
    ) -> Result<Vec<ResultSet>, String> {
        let start = self.diagnostics.len();
        let dax = query.dax().to_owned();
        if let Err(reason) = self.execute_inner(connection, query, rejection) {
            if self.report.queries.len() < self.report.used.queries as usize {
                self.report.queries.push(QueryResult {
                    dax,
                    result_sets: vec![],
                });
            }
            return Err(reason);
        }
        let sets = std::mem::take(&mut self.report.queries.last_mut().unwrap().result_sets);
        if self.diagnostics[start..]
            .iter()
            .any(|d| d.severity == Severity::Warning)
        {
            return Ok(vec![]);
        }
        Ok(sets)
    }

    pub fn timed_out(&self) -> bool {
        self.remaining().is_err()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn has_engine_warnings(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Warning)
    }

    pub fn finish(mut self, result: Result<(), String>) -> CommandResult {
        self.report.used.time_ms = self
            .start
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u32::MAX);
        if self.has_engine_warnings() {
            self.warnings.push("See warnings in diagnostics.".into());
        }
        let outcome = match result {
            Err(reason) => Outcome::Refused {
                reason,
                engine: Some(Usage {
                    budget: self.report.budget,
                    used: self.report.used,
                    fingerprints: self.report.fingerprints,
                    identity: self.report.identity,
                    profile: None,
                    queries: None,
                    nodes: None,
                }),
            },
            Ok(()) if !self.warnings.is_empty() => Outcome::Degraded {
                reason: self.warnings.join(" "),
                engine: Some(self.report),
            },
            Ok(()) => Outcome::Ok {
                engine: Some(self.report),
            },
        };
        CommandResult {
            outcome,
            diagnostics: self.diagnostics,
            truncated: self.truncated,
            objects: None,
            tests: None,
        }
    }

    pub fn prepare<'a>(&mut self, input: Dax<'_>, edits: &Edits<'a>) -> Result<Query<'a>, String> {
        Query::prepare(input, edits).map_err(|d| {
            self.diagnostics.push(*d);
            "Cannot prepare a read-only DAX query. See diagnostics.".into()
        })
    }

    fn run(
        &mut self,
        target: Execution<'_>,
        input: Dax<'_>,
        folder: Option<&Load>,
    ) -> Result<(), String> {
        self.validate_parameters(input, &target.parameters)?;
        let plain = self.prepare(input, &Edits::default())?;
        if let Some(folder) = folder
            && folder.has_errors()
        {
            self.diagnostics =
                dax_semantics::check(folder, dax_semantics::Input::Model).diagnostics;
            return Err("Cannot apply edits from an incomplete TMDL model.".into());
        }
        let Some(folder) = folder else {
            return self.with_connection(target, |r, c| r.execute(c, plain));
        };
        self.with_model(
            target,
            true,
            "The model changed during the run. Run the query again.",
            |runner, connection, live, _| {
                let edits = Edits::between(&live, folder).inspect_err(|_| {
                    runner.diagnostics =
                        dax_semantics::check(folder, dax_semantics::Input::Model).diagnostics;
                })?;
                let query = runner.prepare(input, &edits)?;
                runner.execute(connection, query)
            },
        )
    }

    /// Bracket all work that relies on a catalog's compatibility level, including replays.
    pub fn with_catalog<'a, T>(
        &mut self,
        target: impl Into<Execution<'a>>,
        work: impl FnOnce(&mut Self, &mut Sessions, &Catalog) -> Result<T, String>,
    ) -> Result<T, String> {
        let target = target.into();
        let source = target.target;
        self.with_connection(target, |r, c| {
            if r.report.identity.is_some() {
                c.metadata = Some(
                    source
                        .connect_with_timeout(r.remaining()?, &r.cancellation)
                        .map_err(|e| failure("Metadata connection", e))?,
                );
            }
            r.on_catalog(c, source, work)
        })
    }

    fn on_catalog<T>(
        &mut self,
        c: &mut Sessions,
        source: crate::Target<'_>,
        work: impl FnOnce(&mut Self, &mut Sessions, &Catalog) -> Result<T, String>,
    ) -> Result<T, String> {
        let read = |c: &mut Connection| Catalog::read(c, source.catalog());
        let before = self
            .cancellation
            .timed(c.metadata(), self.remaining()?, read)?;
        let value = work(self, c, &before)?;
        before.verify(
            &self
                .cancellation
                .timed(c.metadata(), self.remaining()?, read)?,
        )?;
        Ok(value)
    }

    /// For metadata-only commands. Use `with_model` for any subsequent DAX.
    pub fn load<'a>(&mut self, target: impl Into<Execution<'a>>) -> Result<LiveModel, String> {
        self.with_model(target, false, crate::LOAD_CHANGED, |_, _, live, _| Ok(live))
    }

    /// Only release model-dependent results after checking the schema version
    /// and catalog on the same metadata session, including under View As.
    pub fn with_model<'a, T>(
        &mut self,
        target: impl Into<Execution<'a>>,
        edits: bool,
        changed: &'static str,
        work: impl FnOnce(&mut Self, &mut Sessions, LiveModel, &mut Replays) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_catalog(target, |r, c, catalog| {
            r.on_model(c, catalog, edits, changed, work)
        })
    }

    /// Like `with_model`, inside an existing `with_catalog` scope. This lets
    /// the debugger distinguish a snapshot failure from a catalog failure.
    pub fn on_model<T>(
        &mut self,
        c: &mut Sessions,
        catalog: &Catalog,
        edits: bool,
        changed: &'static str,
        work: impl FnOnce(&mut Self, &mut Sessions, LiveModel, &mut Replays) -> Result<T, String>,
    ) -> Result<T, String> {
        let (before, live) = self.snapshot_and_load(c, catalog, edits)?;
        let mut replays = Replays {
            before,
            checked_queries: None,
            changed,
        };
        let value = work(self, c, live, &mut replays)?;
        replays.finish(self, c)?;
        Ok(value)
    }

    /// Bracket operations that need a stable schema but not a binding projection.
    pub fn replays(&self, c: &mut Sessions, changed: &'static str) -> Result<Replays, String> {
        Ok(Replays {
            before: self.version(c, false)?,
            checked_queries: None,
            changed,
        })
    }

    fn version(&self, c: &mut Sessions, edits: bool) -> Result<Version, String> {
        self.cancellation
            .timed(c.metadata(), self.remaining()?, |c| {
                Version::read(c, edits, || self.remaining().map(|_| ()))
            })
    }

    /// The binding projection lives only as long as its exclusive service session.
    /// Require a fresh, complete match, never the weaker missing-field drift rule.
    fn snapshot_and_load(
        &self,
        c: &mut Sessions,
        catalog: &Catalog,
        edits: bool,
    ) -> Result<(Version, LiveModel), String> {
        let check = || self.remaining().map(|_| ());
        let before = self.version(c, edits)?;
        let cacheable = match &before {
            Version::Full(s) if c.reusable && s.model.version.is_some() => Some(s.as_ref()),
            _ => None,
        };
        if let Some(current) = cacheable
            && let Some((previous, snapshot, live)) = c.binding.as_deref()
            && previous == catalog
            && snapshot == current
            && (!edits || live.model.preview.is_some())
        {
            return Ok((before, live.clone()));
        }
        c.binding = None;
        let live = self
            .cancellation
            .timed(c.metadata(), self.remaining()?, |c| {
                before.load(c, catalog, edits, check)
            })?;
        c.binding = cacheable.map(|s| Box::new((catalog.clone(), s.clone(), live.clone())));
        Ok((before, live))
    }

    pub fn with_connection<'a, T>(
        &mut self,
        execution: impl Into<Execution<'a>>,
        work: impl FnOnce(&mut Self, &mut Sessions) -> Result<T, String>,
    ) -> Result<T, String> {
        let execution = execution.into();
        if self.connected {
            return Err(
                "Cannot nest a connection or change its query identity during an invocation."
                    .into(),
            );
        }
        let expected = self
            .preflight_identity
            .as_ref()
            .or(self.report.identity.as_ref());
        if self.report.used.queries != 0 && expected != execution.identity.as_ref() {
            return Err("Cannot change the query identity during an invocation.".into());
        }
        self.cancellation = execution.cancellation.clone();
        let (mut sessions, key) =
            execution.acquire(self.remaining()?, self.report.budget.time_ms, false)?;
        self.parameters = execution.parameters;
        self.preflight_identity = None;
        self.report.identity = execution.identity;
        self.connected = true;
        let result = self
            .cancellation
            .check()
            .and_then(|()| work(self, &mut sessions));
        self.connected = false;
        let metadata = sessions.metadata.take();
        let close = match (execution.cache, key) {
            (Some(cache), Some(key))
                if result.is_ok() && !self.truncated && !self.cancellation.is_cancelled() =>
            {
                cache.put(key, sessions)
            }
            _ => Some(sessions.query),
        };
        for connection in close.into_iter().chain(metadata) {
            if let Err(error) = connection.close() {
                self.warnings.push(failure("End XMLA session", error));
            }
        }
        result
    }
}

fn read_model(c: &mut Connection) -> Result<Model, String> {
    one_model(c.metadata::<Model>())
}

fn one_model(rows: xmla_rs::Result<Vec<Model>>) -> Result<Model, String> {
    let [model] = rows
        .map_err(|e| failure("Read model version", e))?
        .try_into()
        .map_err(|_| "Expected one TMSCHEMA_MODEL row.")?;
    Ok(model)
}

/// One handle per invocation. Only the timer thread does network I/O; the
/// caller can keep reading requests while XMLA processes a cancellation.
#[derive(Clone, Default)]
pub struct Cancellation(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    active: Option<mpsc::Sender<()>>,
}

impl Cancellation {
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.cancelled = true;
        if let Some(active) = state.active.take() {
            // A disconnected timer already sent Cancel on the deadline.
            let _ = active.send(());
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.is_cancelled() {
            return Err("Request cancelled.".into());
        }
        Ok(())
    }

    fn timed<T>(
        &self,
        connection: &mut Connection,
        remaining: Duration,
        work: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let cancel = connection.canceller();
        self.interruptible(
            remaining,
            || cancel.cancel().map_err(|error| failure("Cancel", error)),
            || work(connection),
        )
    }

    // XMLA timeouts round up to seconds and apply to individual requests,
    // not a whole metadata load. Join before starting another request.
    fn interruptible<T>(
        &self,
        remaining: Duration,
        cancel: impl FnOnce() -> Result<(), String> + Send,
        work: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        std::thread::scope(|scope| {
            let start = Instant::now();
            let (signal, wait) = mpsc::channel();
            {
                let mut state = self.0.lock().unwrap();
                if state.cancelled {
                    return Err("Request cancelled.".into());
                }
                state.active = Some(signal);
            }
            let timer = scope.spawn(move || {
                match wait.recv_timeout(remaining.saturating_sub(start.elapsed())) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        cancel().map_err(|e| format!("{TIMEOUT} {e}"))
                    }
                    Ok(()) => cancel(),
                }
            });
            let result = self.check().and_then(|()| work());
            self.0.lock().unwrap().active = None;
            timer
                .join()
                .map_err(|_| "DAX cancellation thread failed.")??;
            self.check()?;
            if start.elapsed() >= remaining {
                return Err(TIMEOUT.into());
            }
            result
        })
    }
}

pub fn run<'a>(
    target: impl Into<Execution<'a>>,
    input: Dax<'_>,
    folder: Option<&Load>,
    budget: Budget,
) -> CommandResult {
    let mut runner = Runner::new(budget);
    runner.record_inputs(input, None);
    let result = runner.run(target.into(), input, folder);
    runner.finish(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "live-tests")]
    use crate::Target;
    use serde_json::json;

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires a disposable synthetic service fixture with the Reader role"]
    fn reader_can_query_but_not_preview_edits() {
        const DAX: &str =
            r#"EVALUATE ROW("n", [Total Units], "rows", COUNTROWS(Dispatch), "fn", Lab.Twice(2))"#;
        let target = crate::Target::Service {
            workspace: &std::env::var("DAX_WORKSPACE").unwrap(),
            model: &std::env::var("DAX_MODEL").unwrap(),
        };
        let mut runner = Runner::new(DEFAULT_BUDGET);
        // Unlike ordinary View As, exercise Discover as the reader too.
        let result = runner.with_connection(target.view_as(vec!["Reader".into()], None), |r, c| {
            r.on_catalog(c, target, |r, c, catalog| {
                r.on_model(c, catalog, false, "Schema changed", |r, c, live, replays| {
                    assert!(live.visible_only());
                    let table = live.model.tables.iter().find(|t| t.name == "Dispatch").unwrap();
                    assert!(!table.columns.iter().any(|col| col.name == "Fee"));
                    assert!(table.measures.iter().any(|m| m.name == "Total Units" && m.expression.is_none()));
                    assert!(live.model.tables.iter().any(|t| t.calculation_group.is_some()));
                    let query = r.prepare(Dax::Query(DAX), &Edits::default())?;
                    r.execute(c, query)?;
                    assert_eq!(r.report.queries[0].result_sets[0].rows[0], [Value::Integer(21),Value::Integer(7),Value::Integer(4)]);
                    replays.check(r, c)
                })?;
                assert!(c.binding.is_none());
                assert!(matches!(r.snapshot_and_load(c, catalog, true), Err(reason) if reason.contains("Write")));
                Ok(())
            })
        });
        result.unwrap();
    }

    #[test]
    fn client_cancel_interrupts_blocked_io_and_prevents_the_next_replay() {
        let handle = Cancellation::default();
        let (send, stopped) = mpsc::channel();
        let result = handle.interruptible(
            Duration::from_secs(30),
            move || {
                send.send(()).unwrap();
                Ok(())
            },
            || {
                handle.cancel();
                stopped.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(())
            },
        );
        assert!(result.unwrap_err().contains("cancelled"));
        assert!(
            handle
                .interruptible::<()>(Duration::from_secs(1), || panic!(), || panic!())
                .is_err()
        );
    }

    #[test]
    fn failed_view_as_after_owner_setup_never_reports_an_unverified_identity() {
        let target = crate::Target::Service {
            workspace: "invalid",
            model: "T",
        };
        let restricted = target.view_as(vec!["East".into()], None);
        let mut runner = Runner::new(DEFAULT_BUDGET);
        runner
            .preflight(&restricted, |setup| setup.begin())
            .unwrap();
        let switched = runner.with_connection(target, |_, _| Ok(()));
        assert!(switched.unwrap_err().contains("identity"));
        let failed = runner.with_connection(restricted, |_, _| Ok(()));
        assert!(
            matches!(runner.finish(failed).outcome, Outcome::Refused { reason, engine: Some(usage) }
            if reason.starts_with("XMLA impersonation:") && usage.identity.is_none())
        );
    }

    #[test]
    fn nested_sessions_cannot_replace_an_active_identity_before_the_first_query() {
        let target = crate::Target::Service {
            workspace: "invalid",
            model: "T",
        };
        let mut runner = Runner::new(DEFAULT_BUDGET);
        runner.report.identity = target.view_as(vec!["East".into()], None).identity;
        runner.connected = true;
        let cancelled = Cancellation::default();
        cancelled.cancel();
        let west = target
            .view_as(vec!["West".into()], None)
            .cancellable(cancelled);
        let result = runner.with_connection(west, |_, _| Ok(()));
        assert!(result.unwrap_err().contains("identity"));
    }

    #[test]
    fn only_versions_present_on_both_sides_can_show_drift() {
        for (mut before, mut after, changed) in [
            (None, None, false),
            (Some(1), None, false),
            (None, Some(2), false),
            (Some(1), Some(1), false),
            (Some(1), Some(2), true),
        ] {
            ignore_missing(&mut before, &mut after);
            assert_eq!(before != after, changed);
        }
    }

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires a synthetic service model on DAX_WORKSPACE and DAX_MODEL"]
    fn packed_replay_returns_only_complete_sets_on_rejection_or_row_stop() {
        let target = Target::Service {
            workspace: &std::env::var("DAX_WORKSPACE").unwrap(),
            model: &std::env::var("DAX_MODEL").unwrap(),
        };
        let mut runner = Runner::new(Budget {
            queries: 3,
            rows: 4,
            ..DEFAULT_BUDGET
        });
        runner
            .with_connection(target, |r, c| {
                let query = |q| Query::prepare(Dax::Query(q), &Edits::default()).unwrap();
                let first = r.execute_replay_prefix(
                    c,
                    query(r#"EVALUATE {1} EVALUATE {ERROR("middle")} EVALUATE {3}"#),
                )?;
                assert_eq!(first.len(), 1);
                assert_eq!(first[0].rows, [[Value::Integer(1)]]);
                assert!(!r.truncated());
                let last = r.execute_replay(c, query("EVALUATE {3}"))?;
                assert_eq!(last[0].rows, [[Value::Integer(3)]]);
                let clipped =
                    r.execute_replay_prefix(c, query("EVALUATE {4} EVALUATE {5,6} EVALUATE {7}"))?;
                assert_eq!(clipped.len(), 1);
                assert_eq!(clipped[0].rows, [[Value::Integer(4)]]);
                assert!(r.truncated());
                assert_eq!((r.report.used.queries, r.report.used.rows), (3, 4));
                assert_eq!(r.report.queries.len(), 3);
                Ok(())
            })
            .unwrap();
    }

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires a versioned synthetic service model on DAX_WORKSPACE and DAX_MODEL"]
    fn a_changed_service_version_discards_the_binding_and_stops_replay() {
        let target = Target::Service {
            workspace: &std::env::var("DAX_WORKSPACE").unwrap(),
            model: &std::env::var("DAX_MODEL").unwrap(),
        };
        let cache = crate::ServiceCache::default();
        let mut runner = Runner::new(DEFAULT_BUDGET);
        let execution = target.view_as(vec![], None).reuse_service(&cache);
        let result = runner.with_catalog(execution, |r, c, catalog| {
            let (Version::Full(mut before), live) = r.snapshot_and_load(c, catalog, false)? else {
                panic!("Expected full metadata")
            };
            assert!(!live.model.tables.is_empty());
            assert!(live.model.preview.is_none());
            let (_, editable) = r.snapshot_and_load(c, catalog, true)?;
            assert!(editable.model.preview.is_some());
            // Simulate an older binding without writing anything to the model.
            before.model.version = Some(before.model.version.unwrap().wrapping_sub(1));
            let (_, stamp, stale) = c.binding.as_deref_mut().unwrap();
            *stamp = (*before).clone();
            stale.model.tables.clear();
            let mut replays = Replays {
                before: Version::Full(before),
                checked_queries: None,
                changed: "changed",
            };
            assert_eq!(replays.check(r, c).unwrap_err(), "changed");
            let (_, refreshed) = r.snapshot_and_load(c, catalog, false)?;
            assert_eq!(refreshed.model.tables.len(), live.model.tables.len());
            Ok(())
        });
        cache.close().unwrap();
        result.unwrap();
    }

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
    fn partial_versions_still_detect_drift() {
        let target = Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
        let mut runner = Runner::new(DEFAULT_BUDGET);
        runner
            .with_connection(target, |r, c| {
                let mut snapshot = || {
                    let model = read_model(c.metadata())?;
                    Snapshot::read(c.metadata(), model, || r.remaining().map(|_| ()))
                };
                let mut before = snapshot()?;
                before.partitions[0].refresh_bookmark = Some("first load".into());
                let mut after = before.clone();
                after.partitions[0].refresh_bookmark = Some("new load".into());
                assert!(before.clone().changed(after.clone()));
                assert!(!before.clone().model_changed(after.clone()));
                after.measures.pop();
                assert!(before.model_changed(after));
                for changed in [false, true] {
                    let mut before = snapshot()?;
                    let mut after = snapshot()?;
                    before.model.modified_time = None;
                    after.partitions[0].refreshed_time = None;
                    if changed {
                        before.model.version = Some(1);
                        after.model.version = Some(2);
                    }
                    assert_eq!(before.changed(after), changed);
                }
                Ok(())
            })
            .unwrap();
    }

    // Projected Desktop events for this literal-only query, not data from a model.
    const DAX: &str = r#"EVALUATE ROW("blank",BLANK(),"empty","","whole",9007199254740993,"money",CURRENCY(1.2345),"double",1.5,"date",DATE(2024,2,29),"bool",TRUE()) EVALUATE {1,2}"#;

    fn recorded() -> impl Iterator<Item = xmla_rs::Result<Event>> {
        [
            Event::Start(
                [
                    "[blank]", "[empty]", "[whole]", "[money]", "[double]", "[date]", "[bool]",
                ]
                .map(|name| (name.into(), ColumnType::Variant))
                .into(),
            ),
            Event::Row(vec![
                Cell::Blank,
                Cell::Text(String::new()),
                Cell::Integer(9_007_199_254_740_993),
                Cell::Decimal("1.2345".parse().unwrap()),
                Cell::Double(1.5),
                Cell::DateTime("2024-02-29T00:00:00".parse().unwrap()),
                Cell::Boolean(true),
            ]),
            Event::End,
            Event::Start(vec![("[Value]".into(), ColumnType::Integer)]),
            Event::Row(vec![Cell::Integer(1)]),
            Event::Row(vec![Cell::Integer(2)]),
            Event::End,
        ]
        .into_iter()
        .map(Ok)
    }

    fn query() -> Query<'static> {
        Query::prepare(Dax::Query(DAX), &Edits::default()).unwrap()
    }

    #[test]
    fn one_allowance_across_results_with_exact_replay_and_no_overread() {
        for rows in 1..=3 {
            let mut runner = Runner::new(Budget {
                rows,
                ..DEFAULT_BUDGET
            });
            runner.begin().unwrap();
            let mut stream = recorded();
            runner.collect(query(), &mut stream).unwrap();
            assert_eq!(
                stream.count(),
                if rows == 3 { 0 } else { 3 - rows as usize }
            );
            assert!(runner.begin().is_err());
            if rows < 3 {
                assert!(runner.table_types().is_err());
            } else {
                assert_eq!(
                    runner.table_types().unwrap(),
                    [vec![ScalarType::Variant; 7], vec![ScalarType::Integer]]
                );
            }
            let result = runner.finish(Ok(()));
            assert_eq!(result.truncated, rows < 3);
            let Outcome::Ok {
                engine: Some(report),
            } = result.outcome
            else {
                panic!()
            };
            assert_eq!((report.used.queries, report.used.rows), (1, rows));
            let q = &report.queries[0];
            assert_eq!(q.dax, DAX);
            assert_eq!(q.result_sets[1].rows.len(), rows as usize - 1);
            assert_eq!(
                json!(q.result_sets[0].rows[0]),
                json!([
                    {"kind":"blank"}, {"kind":"string","value":""}, {"kind":"integer","value":"9007199254740993"},
                    {"kind":"currency","value":"12345"}, {"kind":"double","value":"1.5"},
                    {"kind":"dateTime","value":"2024-02-29T00:00:00"}, {"kind":"boolean","value":true}
                ])
            );
        }
    }

    #[test]
    fn late_failure_discards_even_completed_rows_but_accounts_for_them() {
        let mut runner = Runner::new(DEFAULT_BUDGET);
        runner.begin().unwrap();
        let events = recorded()
            .take(5)
            .chain([Err(Error::Protocol("interrupted".into()))]);
        let result = runner.collect(query(), events);
        let wire = json!(runner.finish(result));
        assert_eq!(wire["status"], "refused");
        assert_eq!(wire["engine"]["used"]["rows"], 2);
        assert!(wire["engine"].get("queries").is_none());
    }

    #[test]
    fn time_query_and_precision_limits_do_not_return_fallback_values() {
        let mut runner = Runner::new(Budget {
            time_ms: 0,
            ..DEFAULT_BUDGET
        });
        assert!(runner.begin().unwrap_err().contains("time"));
        assert_eq!(runner.report.used.queries, 0);
        assert!(scalar(Cell::Decimal("1.00001".parse().unwrap())).is_err());
        assert!(scalar(Cell::Decimal("922337203685477.5808".parse().unwrap())).is_err());
        let mut runner = Runner::new(DEFAULT_BUDGET);
        runner.begin().unwrap();
        runner.collect(query(), recorded()).unwrap();
        assert!(runner.begin().unwrap_err().contains("query"));
    }
}
