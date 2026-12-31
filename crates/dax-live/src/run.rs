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
use xmla_rs::trace::{ActivityId, TraceCancellation};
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

impl Event {
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Start(columns) => {
                size_of::<ResultSet>()
                    + columns
                        .iter()
                        .map(|(name, _)| {
                            size_of::<Column>() + size_of::<ColumnType>() + name.capacity()
                        })
                        .sum::<usize>()
            }
            Self::Row(row) => {
                size_of::<Vec<Value>>()
                    + row.len() * size_of::<Value>()
                    + row
                        .iter()
                        .map(|cell| match cell {
                            Cell::Text(text) => text.capacity(),
                            Cell::DateTime(_) => 32,
                            _ => 0,
                        })
                        .sum::<usize>()
            }
            Self::Warning(message) => size_of::<Diagnostic>() + message.text.len(),
            Self::End => 0,
        }
    }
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

fn query_prefix(text: &str) -> Option<(u32, u32, &str)> {
    // Some engine errors have only the English description's point location.
    text.strip_prefix("Query (")
        .and_then(|s| s.split_once(") "))
        .and_then(|(position, text)| {
            let (line, col) = position.split_once(',')?;
            Some((line.trim().parse().ok()?, col.trim().parse().ok()?, text))
        })
}

fn message(query: &Query<'_>, m: &ServerMessage, impersonating: bool) -> Diagnostic {
    let prefix = query_prefix(&m.text);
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

// Keep the complete driver row for strict cache equality, separating only
// stamps that can be missing (or reflect a refresh rather than a schema edit).
macro_rules! revision {
    ($name:ident, $row:ident, $($field:ident: $ty:ty),+) => {
        #[derive(Clone, PartialEq)]
        struct $name<T> {
            fields: T,
            $($field: Option<$ty>,)+
        }

        impl From<$row> for $name<$row> {
            fn from(mut row: $row) -> Self {
                Self {
                    $($field: row.$field.take(),)+
                    fields: row,
                }
            }
        }
    };
}

type Time = chrono::NaiveDateTime;
revision!(ModelRow, Model, version: i64, modified_time: Time, structure_modified_time: Time);
revision!(PartitionRow, Partition, modified_time: Time, refreshed_time: Time, refresh_bookmark: String);
revision!(MeasureRow, Measure, modified_time: Time, structure_modified_time: Time);

#[derive(Clone, PartialEq)]
pub(super) struct Snapshot<M = Model, P = Partition, D = Measure> {
    model: ModelRow<M>,
    partitions: Vec<PartitionRow<P>>,
    measures: Vec<MeasureRow<D>>,
}

fn differs<T: PartialEq>(before: Option<T>, after: Option<T>) -> bool {
    matches!((before, after), (Some(a), Some(b)) if a != b)
}

impl<M: PartialEq> ModelRow<M> {
    fn changed(&self, after: &Self) -> bool {
        self.fields != after.fields
            || differs(self.version, after.version)
            || differs(self.modified_time, after.modified_time)
            || differs(self.structure_modified_time, after.structure_modified_time)
    }
}

impl Snapshot {
    fn read(
        c: &mut Connection,
        model: ModelRow<Model>,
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
            partitions: partitions.into_iter().map(Into::into).collect(),
            measures: measures.into_iter().map(Into::into).collect(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    ModelOnly,
    Full,
}

impl<M: PartialEq, P: PartialEq, D: PartialEq> Snapshot<M, P, D> {
    /// A partition refresh alone is not a model change.
    fn model_changed(&self, after: &Self) -> bool {
        self.model.changed(&after.model)
            || self.partitions.len() != after.partitions.len()
            || self.measures.len() != after.measures.len()
            || self
                .partitions
                .iter()
                .zip(&after.partitions)
                .any(|(a, b)| a.fields != b.fields || differs(a.modified_time, b.modified_time))
            || self.measures.iter().zip(&after.measures).any(|(a, b)| {
                a.fields != b.fields
                    || differs(a.modified_time, b.modified_time)
                    || differs(a.structure_modified_time, b.structure_modified_time)
            })
    }

    fn verify<B>(
        &self,
        model: ModelRow<M>,
        binding: &mut Option<B>,
        required: Check,
        changed: &str,
        complete: impl FnOnce(ModelRow<M>) -> Result<Self, String>,
    ) -> Result<Check, String> {
        // An omitted version isn't drift, but it can't justify a shortcut.
        // Complete this same read, including any timestamps still present.
        if model.version.is_none() {
            *binding = None;
        }
        if required == Check::ModelOnly && binding.is_some() && self.model.version.is_some() {
            if self.model.changed(&model) {
                return Err(changed.into());
            }
            return Ok(Check::ModelOnly);
        }
        if self.model_changed(&complete(model)?) {
            return Err(changed.into());
        }
        Ok(Check::Full)
    }
}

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
                one_model(rows)?.into(),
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
        &self,
        c: &mut Connection,
        changed: &str,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        self.compare(c, &mut None, Check::Full, changed, check)
            .map(|_| ())
    }

    fn compare(
        &self,
        c: &mut Connection,
        binding: &mut Option<Binding>,
        required: Check,
        changed: &str,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Check, String> {
        match self {
            Self::Visible(before) => {
                if *before != visible::stamp(c)? {
                    return Err(changed.into());
                }
                Ok(Check::Full)
            }
            Self::Full(before) => {
                before.verify(read_model(c)?, binding, required, changed, |model| {
                    Snapshot::read(c, model, check)
                })
            }
        }
    }
}

/// A full replay check also covers publication until the next query.
pub struct Replays {
    before: Version,
    checked_queries: Option<u32>,
    changed: &'static str,
}

impl Replays {
    fn recheck(&self, runner: &Runner, c: &mut Sessions, required: Check) -> Result<Check, String> {
        let (metadata, binding) = c.metadata_and_binding();
        runner
            .cancellation
            .timed(metadata, runner.remaining()?, |c| {
                self.before.compare(c, binding, required, self.changed, || {
                    runner.remaining().map(|_| ())
                })
            })
    }

    pub fn check(&mut self, runner: &Runner, c: &mut Sessions) -> Result<(), String> {
        if self.recheck(runner, c, Check::ModelOnly)? == Check::Full {
            self.checked_queries = Some(runner.report.used.queries);
        }
        Ok(())
    }

    pub fn finish(self, runner: &Runner, c: &mut Sessions) -> Result<(), String> {
        self.publish(runner, c, ())
    }

    fn publish<T>(self, runner: &Runner, c: &mut Sessions, value: T) -> Result<T, String> {
        publish(
            value,
            self.checked_queries,
            runner.report.used.queries,
            || self.recheck(runner, c, Check::Full).map(|_| ()),
        )
    }
}

fn publish<T>(
    value: T,
    checked_queries: Option<u32>,
    queries: u32,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<T, String> {
    if checked_queries != Some(queries) {
        verify()?;
    }
    Ok(value)
}

type Binding = Box<(Catalog, Snapshot, LiveModel)>;

/// Only the verified query connection can execute DAX. Without impersonation
/// the caller's connection also handles discovery.
pub struct Sessions {
    pub(super) query: Connection,
    trace: bool,
    metadata: Option<Connection>,
    reusable: bool,
    binding: Option<Binding>,
}

impl Sessions {
    pub(super) fn new(query: Connection, reusable: bool) -> Self {
        Self {
            query,
            trace: false,
            metadata: None,
            reusable,
            binding: None,
        }
    }

    fn metadata(&mut self) -> &mut Connection {
        self.metadata_and_binding().0
    }

    fn metadata_and_binding(&mut self) -> (&mut Connection, &mut Option<Binding>) {
        (
            self.metadata.as_mut().unwrap_or(&mut self.query),
            &mut self.binding,
        )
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
    profile_check: bool,
    profile_session_failed: bool,
    rejected: Option<QueryResult>,
    calculation_error: Option<String>,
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
            profile_check: false,
            profile_session_failed: false,
            rejected: None,
            calculation_error: None,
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

    pub fn deadline(&self) -> Instant {
        self.start + Duration::from_millis(self.report.budget.time_ms.into())
    }

    /// Keep the final metadata check on the original clock, even when a
    /// replay times out. Only the outer, verified report may publish answers.
    pub fn reserving_verification<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        let total = self.report.budget.time_ms;
        self.report.budget.time_ms -= (total / 10).min(5000);
        let result = work(self);
        self.truncated |= Instant::now() >= self.deadline();
        self.report.budget.time_ms = total;
        result
    }

    pub fn remaining(&self) -> Result<Duration, String> {
        self.cancellation.check()?;
        self.deadline()
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| TIMEOUT.into())
    }

    /// Leave the last tenth (up to two seconds) for stopping the trace.
    pub fn profile_cutoff(&self) -> Instant {
        let deadline = self.deadline();
        deadline - ((deadline - self.start) / 10).min(Duration::from_secs(2))
    }

    pub fn profile_remaining(&self) -> Result<Duration, String> {
        self.cancellation.check()?;
        self.profile_cutoff()
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "Profile time budget exhausted; reserving time for cleanup.".into())
    }

    /// Isolate comparison rows and diagnostics, but share the original clock.
    pub fn profile_check(&self, reserve: Duration) -> Option<Self> {
        let budget = self.report.budget;
        let mut check = Self::new(Budget {
            queries: budget.queries - self.report.used.queries,
            rows: budget.rows - self.report.used.rows,
            time_ms: budget
                .time_ms
                .checked_sub(reserve.as_millis().try_into().ok()?)?,
        });
        check.start = self.start;
        check.cancellation = self.cancellation.clone();
        check.profile_check = true;
        check.remaining().ok()?;
        Some(check)
    }

    pub fn charge_profile_check(&mut self, check: Self) -> Result<(), String> {
        self.truncated |= check.truncated;
        self.charge_usage(check.report.used)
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
                    // Match only the observed Desktop calculation-error envelope.
                    // Never return raw (possibly parameterized) XMLA text.
                    self.calculation_error = e.messages.iter().find_map(|m| {
                        if m.code != Some(0xc13a_0162) || m.severity == xmla_rs::Severity::Warning {
                            return None;
                        }
                        let text = query_prefix(&m.text).map_or(m.text.as_str(), |(_, _, t)| t);
                        let (_, literal) = text
                            .strip_prefix("Calculation error in measure ")?
                            .split_once("]: ")?;
                        Some(literal.to_owned())
                    });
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

    pub fn last_calculation_error_is(&self, literal: &str) -> bool {
        self.calculation_error.as_deref() == Some(literal)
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
        self.charge_result(|| query.dax.capacity() + size_of::<QueryResult>())?;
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
            if !matches!(&event, Event::Row(_) if self.report.used.rows == self.report.budget.rows)
            {
                self.charge_result(|| event.retained_bytes())?;
            }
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
                    if self.profile_check && self.report.used.rows == self.report.budget.rows {
                        self.truncated = true;
                        return Err("Profile row cap reached during comparison.".into());
                    }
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

    fn charge_result(&mut self, bytes: impl FnOnce() -> usize) -> Result<(), String> {
        if let Some(remaining) = &mut self.cancellation.0.lock().unwrap().result_bytes {
            let Some(left) = remaining.checked_sub(bytes()) else {
                // execute_inner cancels a truncated stream and discards the session.
                self.truncated = true;
                return Err(
                    "Collected results exceed the byte limit. Narrow the query or use the CLI."
                        .into(),
                );
            };
            *remaining = left;
        }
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
        if self.profile_check {
            let text = query.dax().to_owned();
            let request = self.parameters.request(&text, &query.parameters)?;
            return self.profile_stream(
                &mut connection.query,
                request,
                ActivityId::new_v4(),
                |runner, stream| runner.collect(query, stream.map(event)),
            );
        }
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
            self.calculation_error = None;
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

    /// Only a dedicated application name can isolate ExecutionMetrics.
    pub fn trace_session<T, E: From<String>>(
        &mut self,
        sessions: &mut Sessions,
        work: impl FnOnce(&mut Self, &mut Connection, &Cancellation) -> Result<T, E>,
    ) -> Result<T, E> {
        if !sessions.trace || self.report.identity.is_some() {
            return Err(E::from(
                "Tracing requires an isolated session without View As.".to_owned(),
            ));
        }
        let cancellation = self.cancellation.clone();
        work(self, &mut sessions.query, &cancellation)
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
                verified = clean
                    && !self.profile_session_failed
                    && before.and_then(|b| b.finish(self, &mut sessions)).is_ok();
                return Ok((value, verified));
            }
            self.on_catalog(&mut sessions, target, |r, c, catalog| {
                r.on_model(c, catalog, true, CHANGED, |r, c, live, _| {
                    let value = work(r, &mut c.query, Some(live))?;
                    if r.profile_session_failed {
                        return Err("Cannot verify the edited model after a profile session failure. Run the profile again.".into());
                    }
                    Ok(value)
                })
            })
        });
        let close = match (cache, key) {
            (Some(cache), Some(key))
                if matches!(result, Ok((_, true)))
                    && !self.profile_session_failed
                    && self.remaining().is_ok() =>
            {
                cache.put(key, sessions);
                None
            }
            _ => Some(sessions.query),
        };
        let closed = close.map_or(Ok(()), Connection::close);
        self.finish_trace(result.map(|(value, _)| (value, verified)), closed)
    }

    fn finish_trace<T>(
        &mut self,
        result: Result<T, String>,
        closed: xmla_rs::Result<()>,
    ) -> Result<T, String> {
        let value = result?;
        if closed.is_err() {
            self.warnings
                .push("Could not close the XMLA session.".into());
        }
        if let Err(reason) = self.remaining() {
            self.warnings.push(reason);
        }
        Ok(value)
    }

    /// Run profile administration against the same deadline as the queries.
    /// Session cancellation cannot interrupt the driver's stateless requests.
    pub fn trace_admin<T>(
        &self,
        connection: &mut Connection,
        work: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        self.cancellation.timed(connection, self.remaining()?, work)
    }

    pub fn clear_profile_cache(&mut self, connection: &mut Connection) -> Result<(), String> {
        self.check_query_budget()?;
        let result = self
            .cancellation
            .timed(connection, self.profile_remaining()?, |c| {
                Ok(c.clear_cache())
            });
        self.profile_session_failed = match &result {
            Ok(Ok(())) => false,
            Ok(Err(Error::Server(e))) => e.is_session_lost(),
            _ => true,
        };
        result?.map_err(|_| "Could not clear this model's cache. Clearing it may require more permissions than querying. No cold measurement taken.".into())
    }

    fn preparation_warning(&mut self, query: &Query<'_>) {
        if let Some(warning) = &query.warning
            && !self.warnings.contains(warning)
        {
            self.warnings.push(warning.clone());
        }
    }

    fn profile_stream<T>(
        &mut self,
        connection: &mut Connection,
        request: xmla_rs::Query<'_>,
        activity: ActivityId,
        read: impl FnOnce(
            &mut Self,
            &mut dyn Iterator<Item = xmla_rs::Result<ResultEvent>>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        self.check_query_budget()?;
        let remaining = if self.profile_check {
            Self::remaining
        } else {
            Self::profile_remaining
        };
        // Reserve before the timer can see the ID, even for a comparison query.
        let pending = connection
            .prepare_activity(activity)
            .map_err(|e| failure("Prepare profile query", e))?;
        let cancel = connection.canceller();
        let cancel_activity = || {
            cancel.cancel_activity(activity).map_err(|_| {
                "Profile cancellation unconfirmed. The session will not be reused.".to_owned()
            })
        };
        let mut dispatched = false;
        let result =
            self.cancellation
                .clone()
                .interruptible(remaining(self)?, cancel_activity, || {
                    remaining(self)?;
                    self.report.used.queries += 1;
                    dispatched = true;
                    let stream = connection.query_stream_with_activity(request, activity);
                    drop(pending);
                    let mut stream = match stream {
                        Ok(stream) => stream,
                        Err(error) => return Ok(read(self, &mut std::iter::once(Err(error)))),
                    };
                    let result = read(self, &mut stream);
                    if result.is_err() || self.truncated {
                        cancel_activity()?;
                    }
                    Ok(result)
                });
        // A timer or Cancel failure invalidates the session even at the row cap.
        // A confirmed row stop still permits the closing model check.
        self.profile_session_failed = match &result {
            Err(_) => dispatched,
            Ok(read) => read.is_err() && !self.truncated,
        };
        result?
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
        self.profile_stream(connection, request, activity, |runner, stream| {
            runner.read_profile(query, stream, skip_rejected)
        })
    }

    fn read_profile(
        &mut self,
        query: &Query<'_>,
        stream: impl Iterator<Item = xmla_rs::Result<ResultEvent>>,
        skip_rejected: bool,
    ) -> Result<Option<Vec<xmla_rs::Rowset>>, String> {
        const INCOMPLETE: &str =
            "Incomplete query result or engine warning; measurement discarded.";
        let mut sets = Vec::new();
        let mut current = None;
        for item in stream {
            match item {
                Ok(ResultEvent::RowsetStart(columns)) if current.is_none() => {
                    self.charge_result(|| {
                        size_of::<xmla_rs::Rowset>()
                            + columns.capacity() * size_of::<xmla_rs::Column>()
                            + columns.iter().map(|c| c.name.capacity()).sum::<usize>()
                    })?;
                    current = Some(xmla_rs::Rowset {
                        columns,
                        rows: vec![],
                    });
                }
                Ok(ResultEvent::Row(row)) => {
                    let set = current.as_mut().ok_or(INCOMPLETE)?;
                    self.charge_result(|| {
                        size_of::<Vec<Cell>>()
                            + row.capacity() * size_of::<Cell>()
                            + row
                                .iter()
                                .map(|v| match v {
                                    Cell::Text(text) | Cell::Xml(text) => text.capacity(),
                                    Cell::Binary(data) => data.capacity(),
                                    _ => 0,
                                })
                                .sum::<usize>()
                    })?;
                    if row.iter().any(|v| matches!(v, Cell::Table(_))) {
                        return Err(INCOMPLETE.into());
                    }
                    self.charge_rows(1)?;
                    if self.report.used.rows == self.report.budget.rows {
                        self.truncated = true;
                        return Err("Profile row cap reached; measurement discarded.".into());
                    }
                    if row.len() != set.columns.len() {
                        return Err(INCOMPLETE.into());
                    }
                    set.rows.push(row);
                }
                Ok(ResultEvent::RowsetEnd) => sets.push(current.take().ok_or(INCOMPLETE)?),
                Ok(_) => return Err(INCOMPLETE.into()),
                Err(Error::Server(e))
                    if skip_rejected && !e.is_cancelled() && query_rejection(&e) =>
                {
                    return Ok(None);
                }
                Err(Error::Server(e)) if !query.parameters.is_empty() => {
                    return Err(match e.primary().map(|m| message(query, m, false)) {
                        Some(d) => {
                            format!("{} DAX bytes {}..{}.", d.message, d.span.start, d.span.end)
                        }
                        None => {
                            "Profile query failed. Check DAX, parameter types and model access."
                                .into()
                        }
                    });
                }
                Err(_) => return Err("Profile query failed; check DAX and model access.".into()),
            }
        }
        if current.is_some() || sets.len() != query.evaluations {
            return Err(INCOMPLETE.into());
        }
        self.preparation_warning(query);
        Ok(Some(sets))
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

    pub fn is_clean(&self) -> bool {
        !self.truncated
            && self.warnings.is_empty()
            && self.diagnostics.is_empty()
            && self.remaining().is_ok()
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
            coverage: None,
            tests: None,
        }
    }

    pub fn prepare<'a>(&mut self, input: Dax<'_>, edits: &Edits<'a>) -> Result<Query<'a>, String> {
        Query::prepare(input, edits).map_err(|d| {
            self.diagnostics.push(*d);
            "Cannot prepare a read-only DAX query. See diagnostics.".into()
        })
    }

    /// Generated DAX has no single input offset. Only edited definitions
    /// still have an original source to point at.
    pub fn prepare_generated<'a>(
        &mut self,
        text: &str,
        edits: &Edits<'a>,
    ) -> Result<Query<'a>, String> {
        let mut query = Query::prepare(Dax::Query(text), edits).map_err(|mut d| {
            d.span = dax_span(0, 0);
            self.diagnostics.push(*d);
            "Cannot prepare a read-only DAX query. See diagnostics.".to_owned()
        })?;
        query.omit_generated_spans();
        Ok(query)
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

    /// Export only the caller's INFO.VIEW projection, even for administrators.
    pub fn schema(
        &mut self,
        target: crate::Target<'_>,
        case_sensitive: bool,
    ) -> Result<crate::Schema, String> {
        self.with_catalog(target, |r, c, _| r.read_schema(c, case_sensitive))
    }

    fn read_schema(&self, c: &mut Sessions, case_sensitive: bool) -> Result<crate::Schema, String> {
        let before = self
            .cancellation
            .timed(c.metadata(), self.remaining()?, visible::stamp)?;
        let schema = self
            .cancellation
            .timed(c.metadata(), self.remaining()?, |c| {
                crate::schema::read(c, case_sensitive)
            })?;
        if before
            != self
                .cancellation
                .timed(c.metadata(), self.remaining()?, visible::stamp)?
        {
            return Err(crate::LOAD_CHANGED.into());
        }
        Ok(schema)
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
        replays.publish(self, c, value)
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
        let trace = c.trace;
        self.cancellation
            .timed(c.metadata(), self.remaining()?, |c| {
                let version = Version::read(c, edits, || self.remaining().map(|_| ()))?;
                // A retained Desktop fixture can also be addressed by its port.
                if trace && matches!(version, Version::Full(_)) {
                    self.remaining()?;
                    let rows = c
                        .discover(&xmla_rs::DiscoverRequest::new("TMSCHEMA_ANNOTATIONS"))
                        .map_err(
                            |_| "Cannot verify fixture ownership before performance testing.",
                        )?;
                    let key = rows
                        .column_index("Name")
                        .ok_or("Missing annotation name.")?;
                    check_fixture_kind(rows.rows.iter().filter_map(|row| match row.get(key) {
                        Some(Cell::Text(name)) => Some(name.as_str()),
                        _ => None,
                    }))?;
                }
                Ok(version)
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
        if execution.trace {
            self.cancellation.cancel_on_disconnect();
        }
        let _slot = execution
            .cache
            .filter(|_| execution.trace)
            .map(|cache| cache.profile_slot(execution.target, self))
            .transpose()?;
        let (mut sessions, key) = execution.acquire(
            self.remaining()?,
            self.report.budget.time_ms,
            execution.trace,
        )?;
        sessions.trace = execution.trace;
        self.parameters = execution.parameters;
        self.preflight_identity = None;
        self.report.identity = execution.identity;
        self.connected = true;
        let result = self.remaining().and_then(|_| work(self, &mut sessions));
        self.connected = false;
        sessions.trace = false;
        let metadata = sessions.metadata.take();
        let close = match (execution.cache, key) {
            (Some(cache), Some(key))
                if result.is_ok()
                    && !self.profile_session_failed
                    && !self.truncated
                    && !self.cancellation.is_cancelled() =>
            {
                cache.put(key, sessions);
                None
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

fn check_fixture_kind<'a>(names: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut temporary = false;
    for name in names {
        match name {
            "DaxwrightKept" => return Ok(()),
            "DaxwrightFixtureOwner" => temporary = true,
            _ => {}
        }
    }
    if temporary {
        return Err("Performance tests cannot run on a temporary calculated-table fixture.".into());
    }
    Ok(())
}

fn read_model(c: &mut Connection) -> Result<ModelRow<Model>, String> {
    one_model(c.metadata::<Model>()).map(Into::into)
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
    trace: TraceCancellation,
    active: Option<mpsc::Sender<()>>,
    result_bytes: Option<usize>,
    disconnected: bool,
    cancel_on_disconnect: bool,
}

impl Cancellation {
    // A saved suite can opt into tracing after the client has already gone.
    pub fn cancel_on_disconnect(&self) {
        let mut state = self.0.lock().unwrap();
        state.cancel_on_disconnect = true;
        if state.disconnected {
            drop(state);
            self.cancel();
        }
    }

    pub fn disconnect(&self) {
        let mut state = self.0.lock().unwrap();
        state.disconnected = true;
        if state.cancel_on_disconnect {
            drop(state);
            self.cancel();
        }
    }

    /// Share this invocation's cancellation with the trace startup worker.
    pub fn trace_signal(&self) -> TraceCancellation {
        self.0.lock().unwrap().trace.clone()
    }

    /// Limit collected XMLA results across all replays sharing this handle.
    pub fn with_result_limit(bytes: usize) -> Self {
        Self(Arc::new(Mutex::new(CancelState {
            result_bytes: Some(bytes),
            ..CancelState::default()
        })))
    }

    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.trace.cancel();
        if let Some(active) = state.active.take() {
            // A disconnected timer already sent Cancel on the deadline.
            let _ = active.send(());
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().trace.is_cancelled()
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.is_cancelled() {
            return Err("Request cancelled.".into());
        }
        Ok(())
    }

    pub(super) fn timed<T>(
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
                if state.trace.is_cancelled() {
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

    #[test]
    fn trace_reports_survive_session_close_errors_and_late_teardown_with_a_warning() {
        for (time_ms, closed, message) in [
            (30_000, Err(Error::Protocol("private".into())), "close"),
            (0, Ok(()), TIMEOUT),
        ] {
            let mut runner = Runner::new(Budget {
                time_ms,
                ..DEFAULT_BUDGET
            });
            let ids = runner.finish_trace(Ok(["removed"]), closed).unwrap();
            assert_eq!(ids, ["removed"]);
            assert!(matches!(runner.finish(Ok(())).outcome,
                Outcome::Degraded { reason, .. } if reason.contains(message) && !reason.contains("private")
            ));
        }
    }

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires a synthetic service model with editable metadata"]
    fn exhausted_profile_budget_still_allows_the_closing_model_check() {
        let target = Target::Service {
            workspace: &std::env::var("DAX_WORKSPACE").unwrap(),
            model: &std::env::var("DAX_MODEL").unwrap(),
        };
        let mut runner = Runner::new(DEFAULT_BUDGET);
        let q = Query::prepare(Dax::Query("EVALUATE {1}"), &Edits::default()).unwrap();
        let (rows, verified) = runner
            .with_profile_connection(target, None, true, false, |r, c, _| {
                let rows = r.trace_query(c, &q, ActivityId::new_v4())?;
                let reason = r.trace_query(c, &q, ActivityId::new_v4()).unwrap_err();
                assert!(reason.contains("query budget"));
                Ok((rows, false))
            })
            .unwrap();
        assert!(verified);
        assert_eq!(rows[0].rows.len(), 1);
        assert_eq!(runner.report().used.queries, 1);
    }

    #[cfg(feature = "live-tests")]
    #[test]
    #[ignore = "requires a disposable synthetic app with Reader denied Dispatch[Fee]"]
    fn reader_schema() {
        let target = crate::Target::Service {
            workspace: &std::env::var("DAX_WORKSPACE").unwrap(),
            model: &std::env::var("DAX_MODEL").unwrap(),
        };
        let mut runner = Runner::new(Budget {
            time_ms: 120_000,
            ..DEFAULT_BUDGET
        });
        runner
            .with_connection(target.view_as(vec!["Reader".into()], None), |r, c| {
                r.on_catalog(c, target, |r, c, catalog| {
                    let schema = r.read_schema(c, false)?;
                    let json = serde_json::to_string(&schema).unwrap();
                    let saved = serde_json::from_str::<crate::Schema>(&json)
                        .unwrap()
                        .model()?;
                    let dispatch = saved.tables.iter().find(|t| t.name == "Dispatch").unwrap();
                    assert!(!dispatch.columns.iter().any(|c| c.name == "Fee"));
                    assert!(dispatch.measures.iter().any(|m| m.name == "Total Units"));
                    assert!(dispatch.measures.iter().all(|m| m.expression.is_none()));
                    r.on_model(c, catalog, false, "Schema changed", |_, _, live, _| {
                        assert!(live.visible_only());
                        let check = |model, text| {
                            let load = Load {
                                model,
                                diagnostics: vec![],
                            };
                            dax_semantics::check_with_visibility(
                                &load,
                                dax_semantics::Input::Query(text),
                                true,
                            )
                            .diagnostics
                        };
                        for query in [
                            "EVALUATE VALUES(Parts[Part])",
                            "EVALUATE { [Total Units] }",
                            "EVALUATE VALUES(Dispatch[Unist])",
                            "EVALUATE { Lab.Twice(2) }",
                        ] {
                            assert_eq!(
                                check(saved.clone(), query),
                                check(live.model.clone(), query)
                            );
                        }
                        Ok(())
                    })
                })
            })
            .unwrap();
    }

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
    fn client_cancel_reaches_a_trace_start_already_waiting_or_about_to_start() {
        let handle = Cancellation::with_result_limit(4096);
        let waiting = handle.trace_signal();
        let client = handle.clone();
        std::thread::spawn(move || client.cancel()).join().unwrap();
        assert!(waiting.is_cancelled());
        assert!(handle.trace_signal().is_cancelled());
        assert!(!Cancellation::default().trace_signal().is_cancelled());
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

    type Synthetic = Snapshot<&'static str, &'static str, &'static str>;

    fn snapshot() -> Synthetic {
        let time = Some(Time::default());
        Snapshot {
            model: ModelRow {
                fields: "Model",
                version: Some(1),
                modified_time: time,
                structure_modified_time: time,
            },
            partitions: vec![PartitionRow {
                fields: "P",
                modified_time: time,
                refreshed_time: time,
                refresh_bookmark: Some("first".into()),
            }],
            measures: vec![MeasureRow {
                fields: "SUM(T[Cost])",
                modified_time: time,
                structure_modified_time: time,
            }],
        }
    }

    #[test]
    fn a_missing_replay_version_discards_the_binding_but_not_other_drift_evidence() {
        let before = snapshot();
        let mut after = before.clone();
        let mut binding = Some("cached");
        let check = |fresh: &Synthetic, binding: &mut _| {
            before.verify(
                fresh.model.clone(),
                binding,
                Check::ModelOnly,
                "changed",
                |model| {
                    Ok(Snapshot {
                        model,
                        ..fresh.clone()
                    })
                },
            )
        };
        after.model.modified_time = None;
        after.model.structure_modified_time = None;
        assert_eq!(check(&after, &mut binding).unwrap(), Check::ModelOnly);
        assert!(binding.is_some());
        after.model.version = Some(2);
        assert_eq!(check(&after, &mut binding).unwrap_err(), "changed");
        after.model.version = None;
        after.partitions[0].modified_time = None;
        after.measures[0].structure_modified_time = None;
        assert_eq!(check(&after, &mut binding).unwrap(), Check::Full);
        assert!(binding.is_none());
        assert!(!after.model_changed(&before));
        after.model.modified_time = Some(Time::MAX);
        assert_eq!(check(&after, &mut binding).unwrap_err(), "changed");
        after.model.modified_time = None;
        after.measures[0].fields = "0";
        assert_eq!(check(&after, &mut Some("cached")).unwrap_err(), "changed");
        after.model.version = Some(1);
        assert_eq!(check(&after, &mut binding).unwrap_err(), "changed");
        after.measures = before.measures.clone();
        after.model.fields = "Renamed";
        assert_eq!(check(&after, &mut binding).unwrap_err(), "changed");
    }

    #[test]
    fn publication_checks_measure_changes_but_not_refreshes_after_the_last_query() {
        let before = snapshot();
        let mut after = before.clone();
        let finish = |after: &Synthetic, checked, queries| {
            publish("answer", checked, queries, || {
                before
                    .verify(
                        after.model.clone(),
                        &mut Some("cached"),
                        Check::Full,
                        "changed",
                        |model| {
                            Ok(Snapshot {
                                model,
                                ..after.clone()
                            })
                        },
                    )
                    .map(|_| ())
            })
        };
        after.partitions[0].refresh_bookmark = Some("second".into());
        after.partitions[0].refreshed_time = Some(Time::MAX);
        assert!(before != after);
        assert_eq!(finish(&after, None, 1).unwrap(), "answer");
        after.measures[0].fields = "1";
        assert_eq!(finish(&after, None, 0).unwrap_err(), "changed");
        assert_eq!(finish(&after, Some(1), 2).unwrap_err(), "changed");
        let value = publish("answer", Some(2), 2, || panic!("redundant closing read"));
        assert_eq!(value.unwrap(), "answer");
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
                assert!(before != after);
                assert!(!before.model_changed(&after));
                after.measures.pop();
                assert!(before.model_changed(&after));
                for changed in [false, true] {
                    let mut before = snapshot()?;
                    let mut after = snapshot()?;
                    before.model.modified_time = None;
                    after.partitions[0].refreshed_time = None;
                    if changed {
                        before.model.version = Some(1);
                        after.model.version = Some(2);
                    }
                    assert_eq!(before.model_changed(&after), changed);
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
    fn replay_deadline_leaves_time_to_verify_completed_answers() {
        let mut runner = Runner::new(Budget {
            time_ms: 60_000,
            ..DEFAULT_BUDGET
        });
        runner.reserving_verification(|r| {
            r.collect(query(), recorded()).unwrap();
            r.start -= Duration::from_secs(56);
            assert!(r.check_query_budget().is_err());
        });
        runner.remaining().unwrap();
        let report = runner.finish(Ok(()));
        assert!(report.truncated);
        assert!(matches!(report.outcome, Outcome::Ok { engine: Some(e) }
            if e.queries.len() == 1 && e.budget.time_ms == 60_000));
    }

    #[test]
    fn a_retained_fixture_is_not_a_performance_model() {
        assert!(check_fixture_kind(["DaxwrightFixtureOwner"].into_iter()).is_err());
        check_fixture_kind(["DaxwrightFixtureOwner", "DaxwrightKept"].into_iter()).unwrap();
        check_fixture_kind(["Other"].into_iter()).unwrap();
    }

    #[test]
    fn trace_replays_share_the_result_byte_budget_with_answers() {
        let mut runner =
            Runner::new(DEFAULT_BUDGET).cancellable(Cancellation::with_result_limit(4096));
        runner.charge_result(|| 2048).unwrap();
        let mut stream = [
            ResultEvent::RowsetStart(vec![]),
            ResultEvent::Row(vec![Cell::Text("x".repeat(2100))]),
            ResultEvent::RowsetEnd,
        ]
        .into_iter()
        .map(Ok);
        let reason = runner
            .read_profile(&query(), &mut stream, false)
            .unwrap_err();
        assert!(reason.contains("byte limit"));
        assert!(runner.truncated());
        assert!(matches!(stream.next(), Some(Ok(ResultEvent::RowsetEnd))));
    }

    #[test]
    fn profile_stops_on_the_cap_without_reading_a_boundary_or_returning_a_prefix() {
        let mut runner = Runner::new(Budget {
            rows: 3,
            ..DEFAULT_BUDGET
        });
        runner.charge_rows(1).unwrap();
        let mut stream = [
            ResultEvent::RowsetStart(vec![]),
            ResultEvent::Row(vec![]),
            ResultEvent::RowsetEnd,
            ResultEvent::RowsetStart(vec![]),
            ResultEvent::Row(vec![]),
            ResultEvent::RowsetEnd,
        ]
        .into_iter()
        .map(Ok);
        let reason = runner
            .read_profile(&query(), &mut stream, true)
            .unwrap_err();
        assert!(reason.contains("row cap"));
        assert_eq!(runner.report().used.rows, 3);
        assert!(runner.truncated());
        assert!(matches!(stream.next(), Some(Ok(ResultEvent::RowsetEnd))));
        assert!(runner.report().queries.is_empty());
    }

    #[test]
    fn profile_comparison_cannot_use_an_exactly_full_result() {
        let runner = Runner::new(Budget {
            rows: 3,
            ..DEFAULT_BUDGET
        });
        let mut check = runner.profile_check(Duration::from_secs(2)).unwrap();
        let mut stream = recorded();
        assert!(check.collect(query(), &mut stream).is_err());
        assert!(matches!(stream.next(), Some(Ok(Event::End))));
        assert!(check.truncated() && check.report().queries.is_empty());
    }

    #[test]
    fn a_bound_rank_candidate_cannot_hide_a_broken_stream() {
        let q = Query::prepare(Dax::Query("EVALUATE ROW(\"n\", @n)"), &Edits::default()).unwrap();
        for candidate in [true, false] {
            let mut runner = Runner::new(DEFAULT_BUDGET);
            let stream = std::iter::once(Err(Error::Protocol("broken stream".into())));
            assert!(runner.read_profile(&q, stream, candidate).is_err());
        }
    }

    #[test]
    fn oversized_text_stops_collection_without_retaining_or_reading_more_rows() {
        let mut runner =
            Runner::new(DEFAULT_BUDGET).cancellable(Cancellation::with_result_limit(4096));
        runner.begin().unwrap();
        let query = Query::prepare(Dax::Query("EVALUATE {1, 2, 3}"), &Edits::default()).unwrap();
        let mut stream = [
            Event::Start(vec![("[Value]".into(), ColumnType::Text)]),
            Event::Row(vec![Cell::Text("a".repeat(2200))]),
            Event::Row(vec![Cell::Text("b".repeat(2200))]),
            Event::Row(vec![Cell::Text("c".into())]),
            Event::End,
        ]
        .into_iter()
        .map(Ok);
        let result = runner.collect(query, &mut stream);
        assert!(matches!(result, Err(ref e) if e.contains("byte")));
        assert!(runner.truncated());
        assert_eq!(stream.count(), 2);
        assert!(runner.report.queries.is_empty());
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
