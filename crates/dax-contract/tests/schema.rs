use std::fs;

use dax_contract::{Diagnostic, McpResult, QueryCell};
use regex::Regex;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum Daxwright {
    Shape(Box<dax_contract::shape::ShapeReport>),
    Search(Box<dax_contract::SearchReport>),
    Mutation(Box<dax_contract::MutationReport>),
    Generation(Box<dax_contract::GenerationReport>),
    Library(Box<dax_contract::library::LibraryReport>),
    Rename(Box<dax_contract::impact::RenameReport>),
    Impact(Box<dax_contract::impact::ImpactReport>),
    Match(Box<dax_contract::matching::MatchReport>),
    Result(Box<McpResult>),
    Diagnostic(Diagnostic),
    QueryCell(QueryCell),
}

#[test]
fn published_schema_matches_types() {
    let path = "daxwright.schema.json";
    // dax-interact enables serde_json's preserve_order in workspace builds.
    // Give Schemars the same sorted maps as a standalone contract build.
    let mut value = schema_for!(Daxwright).to_value();
    value.sort_all_objects();
    let schema = schemars::Schema::try_from(value).unwrap();
    let generated = serde_json::to_string_pretty(&schema).unwrap() + "\n";
    if std::env::var("UPDATE_SCHEMA").as_deref() == Ok("1") {
        fs::write(path, &generated).unwrap();
    }
    assert_eq!(
        fs::read_to_string(path).unwrap().replace("\r\n", "\n"),
        generated,
        "review contract changes and regenerate with UPDATE_SCHEMA=1 cargo test -p dax-contract --test schema"
    );
}

fn check_numeric_text(kind: &str, cases: &[(&str, bool)]) {
    let schema = schema_for!(QueryCell).to_value();
    let variants = schema["$defs"]["Value"]["oneOf"].as_array().unwrap();
    let variant = variants
        .iter()
        .find(|v| v["properties"]["kind"]["const"] == kind)
        .unwrap();
    let value = &variant["properties"]["value"];
    assert_eq!(value["type"], "string");
    let pattern = Regex::new(value["pattern"].as_str().unwrap_or(".*")).unwrap();
    for &(text, expected) in cases {
        let input = json!({
            "dax": "EVALUATE { 1 }",
            "cell": {
                "resultSet": 0, "column": "[M]",
                "row": {"[K]": {"kind": kind, "value": text}}
            }
        });
        let accepted = serde_json::from_value::<QueryCell>(input).is_ok();
        assert_eq!(accepted, expected, "deserialize {kind} {text:?}");
        assert_eq!(pattern.is_match(text), accepted, "schema {kind} {text:?}");
    }
}

#[test]
fn integer_and_currency_text_fit_signed_64_bits() {
    for kind in ["integer", "currency"] {
        check_numeric_text(
            kind,
            &[
                ("9223372036854775808", false),
                ("-9223372036854775809", false),
                ("9223372036854775807", true),
                ("-9223372036854775808", true),
                ("+0009223372036854775806", true),
                ("-0009223372036854775808", true),
                ("0009223372036854775808", false),
                ("-0", true),
                ("999999999999999999", true),
                ("10000000000000000000", false),
                ("1.0", false),
                ("1\n", false),
                ("", false),
            ],
        );
    }
}

#[test]
fn double_text_matches_float_syntax() {
    check_numeric_text(
        "double",
        &[
            ("not-a-number", false),
            ("NaN", true),
            ("inf", true),
            ("-inf", true),
            ("+Infinity", true),
            ("-nAn", true),
            ("-0", true),
            ("+.5", true),
            ("1.e+2", true),
            ("1.25E-308", true),
            (".", false),
            ("1e+", false),
            (" 1", false),
            ("1\n", false),
            ("", false),
        ],
    );
}
