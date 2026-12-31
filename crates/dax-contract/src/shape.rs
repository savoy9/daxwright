//! Allowlisted VPAX projection. No source text, even in the preview.
use crate::{Outcome, ScalarType};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct ShapeReport {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub written: bool,
    pub recipe: ShapeRecipe,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShapeRecipe {
    pub shape: u8,
    pub name: String,
    pub seed: u32,
    pub tables: Vec<ShapeTable>,
    pub relationships: Vec<ShapeRelationship>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShapeTable {
    pub name: String,
    pub rows: Option<u64>,
    pub columns: Vec<ShapeColumn>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShapeColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Option<ScalarType>,
    pub distinct: Option<u64>,
    pub stream: u32,
    pub hot_every: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShapeRelationship {
    pub from_table: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
    pub active: bool,
    pub both_directions: bool,
    pub unmatched_keys: Option<u64>,
}
