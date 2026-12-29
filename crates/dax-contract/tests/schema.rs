use std::fs;

use dax_contract::{Diagnostic, McpResult, QueryCell};
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum Daxwright {
    Impact(Box<dax_contract::impact::ImpactReport>),
    Match(Box<dax_contract::matching::MatchReport>),
    Result(Box<McpResult>),
    Diagnostic(Diagnostic),
    QueryCell(QueryCell),
}

#[test]
fn published_schema_matches_types() {
    let path = "daxwright.schema.json";
    let generated = serde_json::to_string_pretty(&schema_for!(Daxwright)).unwrap() + "\n";
    if std::env::var("UPDATE_SCHEMA").as_deref() == Ok("1") {
        fs::write(path, &generated).unwrap();
    }
    assert_eq!(
        fs::read_to_string(path).unwrap().replace("\r\n", "\n"),
        generated,
        "review contract changes and regenerate with UPDATE_SCHEMA=1 cargo test -p dax-contract --test schema"
    );
}
