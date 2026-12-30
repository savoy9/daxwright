//! Check the pinned suite in one process, loading each projected model once.
use dax_contract::Outcome;
use dax_semantics::{Input, check};
use serde::Deserialize;
use serde_json::json;
use std::io;

#[path = "../src/format/dax.rs"]
mod dax;

#[derive(Deserialize)]
#[serde(untagged)]
enum InputLine {
    Model {
        model: String,
        tmdl: String,
    },
    Query {
        id: String,
        accepted: bool,
        dax: String,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let formatter = std::env::args()
        .any(|arg| arg == "--format")
        .then(|| dax::Formatter::new(Default::default()));
    let lint = std::env::args()
        .any(|arg| arg == "--lint")
        .then(|| dax_lint::Rules::parse("rules: {}"))
        .transpose()?;
    let mut loaded = None;
    let mut failures = 0;
    let (mut accepted_count, mut rejected_count) = (0, 0);
    let (mut refused, mut warnings) = (0, 0);
    for line in io::stdin().lines() {
        match serde_json::from_str(&line?)? {
            InputLine::Model { model, tmdl } => {
                let load = dax_model::load_tmdl([("model.tmdl", tmdl.as_str())]);
                assert!(!load.has_errors(), "{model}: {:?}", load.diagnostics);
                loaded = Some(load);
            }
            InputLine::Query { id, accepted, dax } => {
                let model = loaded.as_ref().expect("model first");
                let result = match &lint {
                    Some(rules) => rules.lint(model, Input::Query(&dax), std::path::Path::new("")),
                    None => check(model, Input::Query(&dax)),
                };
                if accepted {
                    accepted_count += 1;
                    if let Some(formatter) = &formatter {
                        assert!(lint.is_none(), "use --format separately from --lint");
                        let format =
                            |text: &str| formatter.format(text, dax_core::SourceKind::Query);
                        let replay = format(&dax).and_then(|formatted| {
                            if format(&formatted)? != formatted {
                                return Err("second formatting pass changed the query".to_string());
                            }
                            if check(model, Input::Query(&formatted)) != result {
                                return Err("check results changed".to_string());
                            }
                            Ok(())
                        });
                        if let Err(e) = replay {
                            eprintln!("{id}: {e}");
                            failures += 1;
                        }
                    }
                    if matches!(result.outcome, Outcome::Refused { .. }) {
                        refused += 1;
                    } else if !result.diagnostics.is_empty() {
                        warnings += 1;
                    }
                } else {
                    rejected_count += 1;
                }
                if !result.diagnostics.is_empty() {
                    println!(
                        "{}",
                        json!({"id": id, "accepted": accepted, "diagnostics": result.diagnostics})
                    );
                }
            }
        }
    }
    assert_eq!((accepted_count, rejected_count), (7585, 312));
    assert_eq!(failures, 0, "format regressions");
    let command = if lint.is_some() { "lint" } else { "check" };
    eprintln!(
        "{accepted_count} accepted by Power BI: {refused} refused by {command}, {warnings} warning-only"
    );
    Ok(())
}
