//! JSON shared by the CLI and MCP server. See ADR 0006 for the wire conventions.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod impact;
pub mod library;
pub mod matching;
pub mod profile;
pub mod shape;
mod value;
pub use value::Value;
mod tests;
pub use tests::*;

/// Changed definition paths and the generated declarations, not copied source text.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct GenerationReport {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub written: bool,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// One command invocation. Truncation is independent of a fallback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct CommandResult {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub diagnostics: Vec<Diagnostic>,
    pub truncated: bool,
    /// DAX bodies by kind, only for check. An absent kind has zero bodies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CheckCoverage>,
    /// Present only for a successful model lookup, including an empty page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects: Option<Vec<ModelObject>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests: Option<TestReport>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckCoverage {
    pub checked: BTreeMap<String, usize>,
    pub skipped: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub partial: BTreeMap<String, usize>,
    #[serde(default, rename = "externalReferences", skip_serializing_if = "zero")]
    pub external_references: usize,
}

fn zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ObjectKind {
    Table,
    Column,
    Measure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelObject {
    pub kind: ObjectKind,
    pub name: String,
    /// Home table, or the table's own name.
    pub table: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declaration: Option<SourceSpan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_column: Option<String>,
    /// DAX only, never the M or SQL partition source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expression_span: Option<SourceSpan>,
}

/// Only engine commands include `engine`. A refusal never carries values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum Outcome {
    Ok {
        #[serde(skip_serializing_if = "Option::is_none")]
        engine: Option<EngineReport>,
    },
    Degraded {
        /// Which fallback was used and why.
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        engine: Option<EngineReport>,
    },
    Refused {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        engine: Option<Usage>,
    },
}

impl Outcome {
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Ok { .. } => 0,
            Self::Degraded { .. } => 1,
            Self::Refused { .. } => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    /// Stable machine identifier, independent of the message.
    pub code: String,
    pub severity: Severity,
    pub span: SourceSpan,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Box<Location>>,
    pub message: String,
    /// Safe replacement for exactly `span`; an empty replacement deletes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
}

/// Editor position at the start of a diagnostic, independent of its edit span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DiagnosticLocation")]
pub struct Location {
    #[schemars(range(min = 1))]
    pub line: usize,
    /// One-based UTF-16 code units. A leading BOM occupies no column.
    #[schemars(range(min = 1))]
    pub column: usize,
    pub object: Owner,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub kind: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
}

impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.kind == "query" {
            return f.write_str("query");
        }
        write!(f, "{} ", self.kind)?;
        if let Some(table) = &self.table {
            if self.kind == "role" {
                return write!(f, "{} on {table}", self.name);
            }
            write!(f, "{table}[{}]", self.name.replace(']', "]]"))
        } else {
            f.write_str(&self.name)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fix {
    pub replacement: String,
}

/// Zero-based, half-open UTF-8 byte range in the original text, counting any BOM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSpan {
    pub source: Source,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Source {
    LintConfig,
    Tmdl {
        path: String,
    },
    DaxFile {
        path: String,
    },
    Dax,
    /// A body without a source file. Property includes the object kind.
    Model {
        #[serde(skip_serializing_if = "Option::is_none")]
        table: Option<String>,
        object: String,
        property: String,
    },
}

/// Opaque handle for a subexpression in one exact DAX source.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct NodeId(String);

impl NodeId {
    /// Count all syntax nodes in source-order preorder from zero, not just probes.
    pub fn new(source: &str, preorder: u32) -> Self {
        Self::for_source(source)(preorder)
    }

    /// Hash an exact source once and issue handles by syntax preorder ordinal.
    pub fn for_source(source: &str) -> impl Fn(u32) -> Self + use<> {
        let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
        move |preorder| Self(format!("{digest}:{preorder}"))
    }
}

/// Original query and the cell to pick after running it, never a filter recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryCell {
    pub dax: String,
    pub cell: Cell,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cell {
    /// Zero-based EVALUATE index in the original query.
    pub result_set: u32,
    /// Output labels and values identifying exactly one row, including subtotal flags.
    pub row: BTreeMap<String, Value>,
    /// Output label of the measure, not part of the row key.
    pub column: String,
}

/// Explicit, engine-confirmed settings needed to replay the queries.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Identity(..)")
    }
}

pub const MATCH_MEANING: &str = "Matches identify normalized DAX text, not results. Shape also ignores ordinary literal values.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FingerprintSource {
    Query,
    Expression,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum InputFingerprint {
    Available {
        version: u8,
        source_kind: FingerprintSource,
        exact: String,
        shape: String,
    },
    Unavailable {
        unavailable: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fingerprints {
    pub meaning: String,
    pub input: InputFingerprint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compare: Option<InputFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineReport {
    pub budget: Budget,
    pub used: Budget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    pub queries: Vec<QueryResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprints: Option<Box<Fingerprints>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Box<profile::Profile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<Box<profile::Cleanup>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixtures: Option<Vec<KeptFixture>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finding: Option<Box<Finding>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<ProbeNode>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeptFixture {
    pub key: String,
    pub model: String,
    pub state: FixtureState,
    pub fingerprint: Option<String>,
    pub estimated_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FixtureState {
    Created,
    Current,
    Kept,
    Incomplete,
    Removed,
}

/// Live MCP tools return the compact projection by default. Request `full: true`
/// with the same arguments for exact replay DAX, all rows and usage.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(extend("type" = "object"))]
pub enum McpResult {
    Impact(Box<impact::ImpactReport>),
    Full(Box<CommandResult>),
    Compact(Box<CompactResult>),
    Tests(Box<CompactTestResult>),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct CompactResult {
    #[serde(flatten)]
    pub status: CompactStatus,
    pub diagnostics: Vec<Diagnostic>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CheckCoverage>,
    pub engine: CompactEngine,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum CompactStatus {
    Ok,
    Degraded { reason: String },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompactEngine {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    /// In execution order. Comparisons retain only rows cited by firstDifferences.
    pub queries: Vec<CompactQuery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprints: Option<Box<Fingerprints>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Box<profile::CompactProfile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finding: Option<Box<Finding>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<ProbeNode>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactQuery {
    /// Omitted for attempts with no displayed evidence. Indices never shift.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result_sets: Vec<ResultSet>,
}

/// The selected occurrence(s) are in engine.nodes, left before right.
/// A gap makes this a verified boundary, not a claim about the origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Finding {
    pub kind: FindingKind,
    pub contexts: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<Cell>,
    /// Indices of the differing iteration in the respective node replays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<[usize; 2]>,
    /// The two node replays show visible filter keys after replacement vs intersection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_filters: Option<KeepFiltersChange>,
    /// Left and right operators with equal, verified operands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operators: Option<[String; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<BlankCause>,
    /// Checked denominator, empty-table test or visible value count supporting the blank cause.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<ProbeReplay>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum KeepFiltersChange {
    Added,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FindingKind {
    Difference,
    NoDifferenceFound,
    Blank,
    NotBlank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BlankCause {
    NoRows,
    MultipleValues,
    NoValues,
    MissingMatch,
    ZeroDenominator,
    BlankDenominator,
    Branch,
    BlankOperand,
    ExplicitBlank,
}

/// Intermediate IDs distinguish measure calls, applied items and selected-measure sites.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeNode {
    pub path: Vec<NodeId>,
    /// Zero-based index in the returned preorder, absent at the selected root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    pub span: SourceSpan,
    pub expression: String,
    /// Original parameter declarations and argument expressions at this call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<ProbeBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<ProbeReplay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeBinding {
    pub parameter: String,
    pub argument: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeReplay {
    /// Zero-based index in engine.queries.
    pub query: usize,
    pub result_set: usize,
    /// Exact selected scalar column; absent for a table expression.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    /// Present for a table or a scalar evaluated once per iteration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<ProbeRows>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeRows {
    /// Full engine count, including duplicate rows, as a decimal string.
    #[serde(with = "value")]
    #[schemars(with = "String", regex(pattern = r"^[0-9]+$"))]
    pub row_count: u64,
    /// Effective per-node limit after reserving room for the visual.
    #[schemars(range(min = 1, max = 1000))]
    pub limit: u32,
    pub truncated: bool,
    /// Inputs on which the selected scalar did not run. No scalar, not even blank.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Vec<Value>>,
    /// One child bag per displayed parent row, captured together with that row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<ProbeChildren>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProbeChildren {
    Skipped,
    Reached { data: ResultSet, rows: ProbeRows },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Comparison {
    pub verdict: Verdict,
    pub summary: String,
    pub tolerance: f64,
    pub columns: Vec<String>,
    pub skipped: Vec<String>,
    pub pairs: Vec<QueryPair>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    NoDifferenceFound,
    Different,
    Inconclusive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryPair {
    pub subject: String,
    /// Indices into engine.queries. An engine rejection has no result sets.
    pub left: usize,
    pub right: usize,
    /// One entry per paired EVALUATE, in replay order.
    pub coverage: Vec<Coverage>,
    pub differences: usize,
    pub first_differences: Vec<Difference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coverage {
    pub context: String,
    pub matched: usize,
    pub both_blank: usize,
    pub tolerated: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Difference {
    pub kind: DifferenceKind,
    /// Whole-query example, including schema differences with no result rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A rejected Execute has no reliable EVALUATE index.
    pub result_set: Option<usize>,
    /// Row indices in the two replays; absent for a missing row.
    pub left_row: Option<usize>,
    pub right_row: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DifferenceKind {
    MissingRow,
    Type,
    Value,
    EngineError,
    ResultSets,
    ColumnNames,
    ColumnTypes,
    Grain,
    Rows,
    Order,
}

/// A rejected or interrupted request can consume budget without producing an answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub budget: Budget,
    pub used: Budget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprints: Option<Box<Fingerprints>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    /// Failed attempts only, with no measurements or replay text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Box<profile::Profile>>,
    /// Explain retains attempted replay texts even when no values can be returned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queries: Option<Vec<ReplayText>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<ProbeNode>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplayText {
    pub dax: String,
}

/// Limits or actual consumption across the invocation, including retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Budget {
    pub queries: u32,
    pub rows: u32,
    pub time_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryResult {
    /// Exact DAX sent to the engine, including all overrides and probe definitions.
    pub dax: String,
    /// In EVALUATE order. All values share the enclosing replay query.
    pub result_sets: Vec<ResultSet>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultSet {
    pub columns: Vec<Column>,
    /// Each row has one value per column in column order.
    pub rows: Vec<Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Column {
    pub name: String,
    /// Present for columns reporting a subexpression.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
}
