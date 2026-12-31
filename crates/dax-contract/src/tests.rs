use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct SearchReport {
    #[serde(flatten)]
    pub result: super::CommandResult,
    pub verdict: SearchVerdict,
    pub message: String,
    pub seed: u32,
    pub tolerance: f64,
    pub semantics: Semantics,
    pub expressions: [String; 2],
    pub additive_over: Option<String>,
    pub columns: Vec<String>,
    #[serde(flatten)]
    pub coverage: SearchCoverage,
    pub search_ms: u32,
    pub confirmation: Option<String>,
    pub finding: Option<Counterexample>,
    pub written: bool,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchCoverage {
    pub patterns: BTreeMap<String, u32>,
    pub datasets: u32,
    pub contexts: u32,
    pub compared: u32,
    pub both_blank: u32,
    pub refused: u32,
    pub failed: u32,
    pub timed_out: u32,
    pub skipped: BTreeMap<String, u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum SearchVerdict {
    NothingFound,
    Inconclusive,
    Unconfirmed,
    Confirmed,
    EngineDisagreement,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Counterexample {
    pub dataset: u32,
    pub filters: Vec<String>,
    pub duckdb: [super::Value; 2],
    pub power_bi: Option<[super::Value; 2]>,
    pub initial_rows: usize,
    pub shrink_attempts: u32,
    pub shrink_incomplete: bool,
    pub fixtures: GeneratedFixture,
    pub suite: Option<RegressionSuite>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeneratedFixture {
    pub tables: Vec<FixtureTable>,
    pub allow_orphans: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub calendars: BTreeMap<String, FixtureCalendar>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureCalendar {
    pub first_year: u16,
    pub last_year: u16,
    pub columns: Vec<CalendarField>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CalendarField {
    Day,
    Year,
    YearQuarter,
    YearMonth,
    Ordinal,
    Parity,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FixtureTable {
    pub name: String,
    pub columns: Vec<FixtureHeader>,
    pub rows: Vec<Vec<super::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FixtureHeader {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: ScalarType,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RegressionSuite {
    pub cases: [RegressionCase; 1],
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RegressionCase {
    pub id: String,
    pub kind: TestKind,
    pub input: RegressionQuery,
    pub expect: RegressionValue,
    pub compare: RegressionComparison,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegressionComparison {
    pub absolute_double: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RegressionQuery {
    pub query: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RegressionValue {
    pub value: super::Value,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct MutationReport {
    #[serde(flatten)]
    pub result: super::CommandResult,
    pub target: String,
    pub measure: String,
    pub mutations: Vec<Mutation>,
    /// Later source locations beyond the requested limit.
    pub omitted: usize,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct Mutation {
    pub span: super::SourceSpan,
    pub original: String,
    pub replacement: String,
    pub dax: String,
    pub suggestion: String,
    #[serde(flatten)]
    pub verdict: MutationVerdict,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "verdict", rename_all = "camelCase", deny_unknown_fields)]
pub enum MutationVerdict {
    Caught {
        case: String,
        cause: Catch,
        query: usize,
    },
    SurvivedDifferent {
        context: String,
        row: BTreeMap<String, super::Value>,
        before: super::Value,
        after: super::Value,
        queries: [usize; 2],
    },
    SurvivedNoDifferenceFound {
        contexts: usize,
        skipped: Vec<String>,
    },
    NotRun {
        reason: String,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Catch {
    ExpectedValue,
    DaxError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ScalarType {
    String,
    Integer,
    Double,
    Currency,
    Boolean,
    DateTime,
    Variant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum TestKind {
    #[serde(rename = "dev model")]
    DevModel,
    #[serde(rename = "fixture")]
    Fixture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TestVerdict {
    Checked,
    NotRun,
    Recorded,
    Passed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TestSource {
    Offline,
    Deployed,
    Edited,
    LocalDuckDb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Semantics {
    Import,
    DirectLake,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureDefaults {
    pub empty_tables: Vec<String>,
    pub blank_columns: BTreeMap<String, Vec<String>>,
    /// Selected fixture case ID to DAX references, including through model expressions.
    pub referenced_by: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestReport {
    pub source: TestSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixture_defaults: Option<FixtureDefaults>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantics: Option<Semantics>,
    /// Definitions per query, counted once per target (fixture and dev model).
    pub injected_definitions: usize,
    pub comparisons: usize,
    pub cases: Vec<TestResult>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct CompactTestResult {
    #[serde(flatten)]
    pub outcome: super::Outcome,
    pub tests: TestSummary,
    pub diagnostics: Vec<super::Diagnostic>,
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestSummary {
    pub source: TestSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixture_defaults: Option<FixtureDefaults>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantics: Option<Semantics>,
    pub injected_definitions: usize,
    pub ran: usize,
    pub passed: usize,
    pub failed: usize,
    pub not_run: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// Failures first, then cases that did not run. Counts cover the whole selection.
    pub issues: Vec<TestIssue>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestIssue {
    pub id: String,
    pub verdict: TestVerdict,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestResult {
    pub id: String,
    pub kind: TestKind,
    pub verdict: TestVerdict,
    /// Index into engine.queries, absent on refusal and for offline checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<usize>,
    pub types: Vec<ScalarType>,
    /// A value-free explanation suitable for CI.
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<RowComparison>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RowComparison {
    pub matched: usize,
    /// Zero-based (expected, actual) row indices.
    pub changed: Vec<(usize, usize)>,
    pub missing: Vec<usize>,
    pub extra: Vec<usize>,
}
