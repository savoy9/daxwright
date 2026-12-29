use crate::{Diagnostic, FingerprintSource, Outcome};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct MatchReport {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub diagnostics: Vec<Diagnostic>,
    pub truncated: bool,
    pub meaning: String,
    pub source_kind: FingerprintSource,
    pub paired: bool,
    pub groups: Vec<ShapeGroup>,
    pub unavailable: Vec<Unavailable>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShapeGroup {
    pub version: u8,
    pub shape: String,
    pub left: Option<CaptureSummary>,
    pub right: Option<CaptureSummary>,
    /// Right median minus left median, only when both have observations.
    pub delta_ms: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaptureSummary {
    pub count: usize,
    pub timed: usize,
    pub median_ms: Option<f64>,
    /// Exact IDs and all their occurrences in this capture.
    pub variants: BTreeMap<String, Vec<Location>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Location {
    /// Zero-based file index on this side.
    pub file: usize,
    /// Zero-based export event index, absent for a saved query.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Unavailable {
    pub side: String,
    pub location: Location,
    pub reason: String,
}
