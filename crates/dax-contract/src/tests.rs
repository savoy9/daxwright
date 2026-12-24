use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestReport {
    pub comparisons: usize,
    pub cases: Vec<TestResult>,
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
