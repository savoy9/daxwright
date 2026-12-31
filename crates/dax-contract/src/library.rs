//! Private library inventory and proposed file changes.
use crate::{
    Diagnostic, Outcome, TestReport,
    impact::{Analysis, Change},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct LibraryReport {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub written: bool,
    pub models: Vec<Inventory>,
    pub proposed: BTreeMap<String, Package>,
    pub changes: Vec<FunctionChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measure_changes: Vec<Change>,
    pub impact: Analysis,
    pub diagnostics: Vec<Diagnostic>,
    pub existing_diagnostics: Vec<Diagnostic>,
    pub tests: BTreeMap<String, SuiteRun>,
    pub scope: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Inventory {
    pub model: String,
    pub compatibility_level: Option<i64>,
    pub libraries: BTreeMap<String, Package>,
    pub edited: Vec<String>,
    pub missing: Vec<String>,
    pub lock_present: bool,
    pub untracked: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub source: String,
    pub commit: Option<String>,
    pub version: String,
    pub dependencies: BTreeMap<String, String>,
    pub license: String,
    /// SHA-256 of each declaration with LF line endings.
    pub functions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FunctionChange {
    pub name: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuiteRun {
    pub report: Option<TestReport>,
    pub error: Option<String>,
}
