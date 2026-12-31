use super::{command, files};
use crate::refused;
use dax_contract::{McpResult, impact::ImpactReport};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(super) struct Impact {
    object: Option<String>,
    against: Option<String>,
    git: Option<String>,
    queries: Vec<String>,
    against_queries: Vec<String>,
    suites: Vec<String>,
    full: bool,
}

pub(super) fn call(
    folder: Option<&Path>,
    root: Option<&Path>,
    params: Value,
) -> Result<(McpResult, bool), String> {
    let input: Impact = serde_json::from_value(params.get("arguments").cloned().unwrap_or_else(|| json!({})))
        .map_err(|_| "Supply object, against or git; queries, againstQueries and suites take arrays of paths.")?;
    let folder = folder.ok_or("Start mcp with a model for impact.")?;
    let path = |name: &str| {
        files::resolve(root.ok_or(files::ROOT)?, name)?
            .into_os_string()
            .into_string()
            .map_err(|_| "Expected a UTF-8 path.".to_owned())
    };
    let mut args = vec![folder.display().to_string()];
    match (&input.object, &input.against, &input.git) {
        (Some(object), None, None) if !object.starts_with("--") && !object.trim().is_empty() => {
            args.push(object.clone())
        }
        (None, Some(older), None) => {
            let older = path(older)?;
            let model = Path::new(&older);
            if model.is_dir()
                && !crate::model_root(model)?.starts_with(
                    root.ok_or(files::ROOT)?
                        .canonicalize()
                        .map_err(|e| e.to_string())?,
                )
            {
                return Err(
                    "The earlier model and its recipe folder must be inside --root.".into(),
                );
            }
            args.extend(["--against".into(), older]);
        }
        (None, None, Some(revision))
            if !revision.is_empty()
                && !revision.starts_with('-')
                && revision
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._/-~^".contains(&c)) =>
        {
            args.extend(["--git".into(), revision.clone()])
        }
        _ => {
            return Err(
                "Supply exactly one object, against model path or git revision (e.g. HEAD).".into(),
            );
        }
    }
    if !input.against_queries.is_empty()
        && (input.against.is_none() || input.against_queries.len() != input.queries.len())
    {
        return Err(
            "Pair each queries folder with one againstQueries folder and supply against.".into(),
        );
    }
    for (i, folder) in input.queries.iter().enumerate() {
        args.extend(["--queries".into(), path(folder)?]);
        if let Some(older) = input.against_queries.get(i) {
            args.extend(["--against-queries".into(), path(older)?]);
        }
    }
    for suite in &input.suites {
        if !suite.ends_with(".json") {
            return Err("Expected a .json suite.".into());
        }
        args.extend(["--suite".into(), path(suite)?]);
    }
    let report = crate::impact::run(&args, None, |suite, name| {
        let parent = Path::new(suite).parent().ok_or("Expected a suite file.")?;
        let file = files::resolve(parent, name)?;
        crate::require_query_path(&file)?;
        Ok(file)
    });
    Ok(match report {
        Ok(report) => (McpResult::Impact(Box::new(report)), input.full),
        Err(reason) => command((refused(reason), true)),
    })
}

// Keep at least one example of every kind of evidence, on both sides.
pub(super) fn reduce(report: &mut ImpactReport) -> bool {
    fn halve<T>(items: &mut Vec<T>) -> bool {
        if items.len() <= 1 {
            return false;
        }
        items.truncate(items.len().div_ceil(2));
        true
    }
    report.truncated = true;
    let mut reduced = halve(&mut report.changes);
    reduced |= halve(&mut report.diagnostics);
    reduced |= halve(&mut report.query_outputs);
    for side in std::iter::once(&mut report.current).chain(&mut report.before) {
        reduced |= halve(&mut side.dependents);
        reduced |= halve(&mut side.not_analysed);
        reduced |= halve(&mut side.suggested_tests);
        for item in &mut side.dependents {
            reduced |= halve(&mut item.references);
        }
        for test in &mut side.suggested_tests {
            reduced |= halve(&mut test.references);
        }
    }
    reduced
}
