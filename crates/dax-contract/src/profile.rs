//! Storage queries are opt-in business data. Never serialize raw trace events.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    pub cache_policy: String,
    pub baseline: Series,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ranking: Option<Ranking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<Series>,
    /// Baseline minus candidate. Positive means faster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ranking {
    pub complete: bool,
    pub note: String,
    pub columns: Vec<ColumnCost>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColumnCost {
    pub column: String,
    pub measured: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saving_above_noise: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Series {
    pub runs: Vec<Run>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median: Option<Timings<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactProfile {
    pub cache_policy: String,
    pub baseline: CompactSeries,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ranking: Option<Ranking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<crate::Budget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<CompactSeries>,
    /// Baseline minus candidate. Positive means faster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_ms: Option<f64>,
    /// Timing gate only. Only a hint also checks results and equivalence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saving_above_noise: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactSeries {
    pub measured: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median: Option<Timings<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range_ms: Option<u64>,
    /// Longest observed scan across measured runs, not a median.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_scan: Option<Scan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Cache {
    Warm,
    Cold,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Run {
    Measured {
        cache: Cache,
        timings: Timings<u64>,
        top_scans: Vec<Scan>,
        source_query_ms: Vec<u64>,
        plan: Plan,
        warnings: Vec<String>,
    },
    Failed {
        cache: Cache,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Timings<T> {
    pub total_ms: T,
    pub fe_ms: T,
    pub se_ms: T,
    pub cpu_ms: T,
    /// VertiPaq CPU, not time spent waiting on an external source.
    pub vertipaq_cpu_ms: T,
    pub scans: T,
    /// VertiPaq scans containing CallbackDataID, before limiting scan details.
    pub callback_scans: T,
    pub cache_hits: T,
    pub direct_query_ms: T,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scan {
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_ms: Option<u64>,
    pub direct_query: bool,
    pub columns: Vec<String>,
    pub more_columns: bool,
    pub callback: bool,
    /// Opt-in xmSQL or DirectQuery source text. May contain business data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub query_truncated: bool,
    /// VertiPaq's estimated result volume, not an observed row count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_rows: Option<u64>,
    /// Estimated marshalling size, not memory consumption.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub logical_lines: usize,
    pub physical_lines: usize,
    pub source_tree_lines: usize,
    pub cache_nodes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_records: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_operators: Vec<PlanOperator>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more_operators: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanOperator {
    /// One-based nonempty line in the physical plan.
    pub line: usize,
    pub operator: String,
    pub records: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cleanup {
    pub traces: TraceCleanup,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<ModelCleanup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelCleanup {
    /// Fixture run IDs, never service model IDs or owner markers.
    pub confirmed_absent: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceCleanup {
    pub removed: Vec<String>,
    pub active: Vec<String>,
}
