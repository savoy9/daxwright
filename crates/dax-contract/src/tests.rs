use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
