//! Offline reference evidence. A location belongs to one version, never a merged graph.

use crate::{Diagnostic, Outcome, SourceSpan};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct RenameReport {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub scope: String,
    pub written: bool,
    pub selected: Object,
    pub new_name: String,
    pub edits: Vec<RenameEdit>,
    pub query_files: usize,
    pub query_outputs: Vec<QueryOutput>,
    pub test_suites: usize,
    pub suggested_tests: Vec<SuggestedTest>,
}

/// Half-open UTF-8 byte offsets in the original file, including any BOM.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameEdit {
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub replacement: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct ImpactReport {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub diagnostics: Vec<Diagnostic>,
    pub truncated: bool,
    /// Original lengths of shortened lists, keyed by JSON Pointer.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub totals: std::collections::BTreeMap<String, usize>,
    pub scope: String,
    pub query_files: usize,
    pub test_suites: usize,
    pub query_outputs: Vec<QueryOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Object>,
    pub changes: Vec<Change>,
    pub current: Analysis,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Analysis>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryOutput {
    pub path: String,
    pub result_set: usize,
    pub change: HeaderChange,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum HeaderChange {
    /// A possible rename is a removal and an addition, never inferred from position.
    Changed {
        removed: Vec<String>,
        added: Vec<String>,
    },
    /// Missing files or result sets have zero columns. Null denotes an unknown shape.
    Unknown {
        before: Option<Vec<String>>,
        current: Option<Vec<String>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// For a query, the file path.
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub object: Object,
    pub change: ChangeKind,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    Added,
    Modified,
    Removed,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Analysis {
    pub dependents: Vec<Dependent>,
    pub not_analysed: Vec<Gap>,
    pub suggested_tests: Vec<SuggestedTest>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuggestedTest {
    pub suite: String,
    pub id: String,
    pub direct: bool,
    pub references: Vec<TestReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_analysed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestReference {
    pub target: Object,
    pub via: Evidence,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dependent {
    pub object: Object,
    pub direct: bool,
    pub references: Vec<Reference>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub target: Object,
    pub property: String,
    pub span: SourceSpan,
    pub via: Evidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    Binding,
    Endpoint,
    WholeTable,
    PossibleFilter,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub object: Object,
    pub property: String,
    pub span: SourceSpan,
    pub reason: String,
}
