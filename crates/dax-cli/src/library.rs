//! Preview a private library against the candidate model. Only the last step
//! writes, and no source or target is inferred from the model's lock file.
mod model;
mod source;
mod suites;

use crate::{query_files, refused};
use dax_contract::{Outcome, Source as Location, library::LibraryReport};
use dax_model::Load;
use dax_semantics::{
    Coverage, Input, check_with_coverage,
    impact::{ReferenceIndex, select},
};
use model::ModelFiles;
use source::Source;
use std::{path::Path, process::ExitCode};

const USAGE: &str = "Expected library status <TMDL folder>... or library install|update <TMDL folder> <source> [--git <revision>] [--queries <folder>]... [--suite <suite.json> --fixtures <fixtures.json>]... [--write]";

pub fn command(args: &[String]) -> ExitCode {
    match run(args) {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report).unwrap());
            report.outcome.exit_code().into()
        }
        Err(reason) => {
            println!("{}", serde_json::to_string(&refused(reason)).unwrap());
            2.into()
        }
    }
}

fn run(args: &[String]) -> Result<LibraryReport, String> {
    let [action, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut report = LibraryReport {
        outcome: Outcome::Ok { engine: None },
        written: false,
        models: vec![],
        proposed: Default::default(),
        changes: vec![],
        impact: Default::default(),
        diagnostics: vec![],
        tests: Default::default(),
        scope: "Local inventory only. Sources were not contacted.".into(),
    };
    if action == "status" && !rest.is_empty() && rest.iter().all(|a| !a.starts_with("--")) {
        for folder in rest {
            let inventory = ModelFiles::open(Path::new(folder))?.inventory()?;
            if inventory
                .compatibility_level
                .is_none_or(|level| level < 1702)
            {
                report.outcome = Outcome::Degraded {
                    reason: "A model lacks a confirmed compatibility level of at least 1702."
                        .into(),
                    engine: None,
                };
            }
            report.models.push(inventory);
        }
        return Ok(report);
    }
    let [folder, location, options @ ..] = rest else {
        return Err(USAGE.into());
    };
    if !matches!(action.as_str(), "install" | "update")
        || folder.starts_with("--")
        || location.starts_with("--")
    {
        return Err(USAGE.into());
    }
    let mut args = options;
    let mut revision = None;
    let mut write = false;
    let mut queries = Vec::new();
    let mut extra = Vec::new();
    while let [flag, rest @ ..] = args {
        args = match (flag.as_str(), rest) {
            ("--write", tail) if !write => {
                write = true;
                tail
            }
            ("--git", [rev, tail @ ..]) if revision.is_none() && !rev.starts_with("--") => {
                revision = Some(rev.as_str());
                tail
            }
            ("--queries", [path, tail @ ..]) if !path.starts_with("--") => {
                queries.extend(query_files(Path::new(path))?);
                tail
            }
            ("--suite", [suite, flag, fixtures, tail @ ..])
                if flag == "--fixtures"
                    && !suite.starts_with("--")
                    && !fixtures.starts_with("--") =>
            {
                if extra.iter().any(|&(path, _)| path == suite) {
                    return Err(format!("Duplicate model suite: {suite}."));
                }
                extra.push((suite.as_str(), fixtures.as_str()));
                tail
            }
            _ => return Err(USAGE.into()),
        };
    }
    let files = ModelFiles::open(Path::new(folder))?;
    let inventory = files.inventory()?;
    if inventory
        .compatibility_level
        .is_none_or(|level| level < 1702)
    {
        let level = inventory
            .compatibility_level
            .map_or_else(|| "unknown".into(), |n| n.to_string());
        return Err(format!(
            "{folder}: functions require compatibility level 1702 or later; found {level}."
        ));
    }
    if !inventory.edited.is_empty() || !inventory.missing.is_empty() {
        return Err(format!(
            "Local edits or deletions: {}. Reconcile them before changing libraries.",
            inventory
                .edited
                .iter()
                .chain(&inventory.missing)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let original = files.load(None);
    if original.has_errors() {
        return Err("Cannot determine function ownership. Run check on the original model.".into());
    }
    let source = Source::open(location, revision)?;
    let packages = source.packages()?;
    let plan = files.plan(
        &inventory,
        &original,
        &source,
        &packages,
        action == "update",
    )?;
    let candidate = files.load(Some(&plan.functions));
    report.models.push(inventory);
    report.changes = plan.changes;
    report.proposed = plan.proposed;
    report.scope = format!(
        "Before: static model callers and {} supplied app queries. No reports or other app code searched. Diagnostics and fixture tests use the proposed model.",
        queries.len()
    );
    check(&mut report, &original, &candidate, &queries)?;
    if candidate.has_errors() {
        report.scope.push_str(" Incomplete model; no tests run.");
    } else {
        report.tests = suites::run(&source, &packages, files.folder, &candidate, &extra);
        if report.tests.is_empty() {
            report.scope.push_str(" No fixture suites found.");
        }
        if report.tests.values().any(|run| run.error.is_some()) {
            report.outcome = Outcome::Refused {
                engine: None,
                reason: "One or more fixture suites failed or could not run.".into(),
            };
        }
    }
    if write && matches!(report.outcome, Outcome::Ok { .. }) {
        for (path, text) in &queries {
            if crate::read_query(Path::new(path))? != *text {
                return Err(format!("{path}: query changed during analysis."));
            }
        }
        report.written = files.write(&plan.functions, &plan.lock)?;
    }
    Ok(report)
}

fn check(
    report: &mut LibraryReport,
    original: &Load,
    candidate: &Load,
    queries: &[(String, String)],
) -> Result<(), String> {
    let roots = report
        .changes
        .iter()
        .filter(|c| c.before.is_some())
        .map(|c| select(&original.model, &format!("function:{}", c.name)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut index = ReferenceIndex::new(&original.model);
    for (path, text) in queries {
        index.add_query(path, text);
    }
    report.impact = index.dependents(&roots);
    let mut inspect = |input, path: Option<&String>| {
        let mut result = check_with_coverage(candidate, input, Coverage::Strict);
        if let Some(path) = path {
            for d in &mut result.diagnostics {
                d.span.source = Location::DaxFile { path: path.clone() };
            }
        }
        if !matches!(result.outcome, Outcome::Ok { .. })
            || result.truncated
            || result
                .diagnostics
                .iter()
                .any(|d| d.code == "unchecked-function")
        {
            report.outcome = Outcome::Refused {
                engine: None,
                reason: "The proposed model or its callers did not pass strict checks.".into(),
            };
        }
        report.diagnostics.extend(result.diagnostics);
    };
    inspect(Input::Model, None);
    if !candidate.has_errors() {
        for (path, text) in queries {
            inspect(Input::Query(text), Some(path));
        }
    }
    Ok(())
}
