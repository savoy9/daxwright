use crate::{load, read_folder, refused};
use dax_contract::impact::{Analysis, Gap, ImpactReport, Object};
use dax_contract::{Outcome, Severity, Source};
use dax_model::Load;
use dax_semantics::impact::{ReferenceIndex, changes, select};
use dax_semantics::load_diagnostics;
use std::{path::Path, process::ExitCode};

mod git;

const USAGE: &str = "Expected impact <TMDL folder> (<object> | --against <older folder> | --git <revision>) [--queries <folder>]...";

pub fn command(args: &[String]) -> ExitCode {
    match run(args) {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report).unwrap());
            ExitCode::from(report.outcome.exit_code())
        }
        Err(reason) => {
            println!("{}", serde_json::to_string(&refused(reason)).unwrap());
            ExitCode::from(2)
        }
    }
}

fn run(args: &[String]) -> Result<ImpactReport, String> {
    let [folder, action, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let folder = Path::new(folder);
    let current = load(folder).map_err(|e| format!("Model not analysed: {e}"))?;
    let (before, selector, options) = match (action.as_str(), rest) {
        ("--against", [path, options @ ..]) if !path.starts_with("--") => (
            Some(load(Path::new(path)).map_err(|e| format!("Earlier model not analysed: {e}"))?),
            None,
            options,
        ),
        ("--git", [rev, options @ ..]) if !rev.starts_with("--") => (
            Some(git::load(folder, rev).map_err(|e| format!("Git model not analysed: {e}"))?),
            None,
            options,
        ),
        (name, options) if !name.starts_with("--") => (None, Some(name), options),
        _ => return Err(USAGE.into()),
    };
    let mut files = Vec::new();
    for pair in options.chunks(2) {
        let [flag, path] = pair else {
            return Err(USAGE.into());
        };
        if flag != "--queries" || path.starts_with("--") {
            return Err(USAGE.into());
        }
        read_folder(Path::new(path), "dax", &mut files)
            .map_err(|e| format!("Queries in {path} not analysed: {e}"))?;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.dedup_by(|a, b| a.0 == b.0);

    let mut scope = String::from(
        "Static references, not evaluated results. Power BI reports were not searched.",
    );
    if files.is_empty() {
        scope.push_str(" App queries were not searched.");
        if !options.is_empty() {
            scope.push_str(" No .dax files were found.");
        }
    }
    let incomplete = current.has_errors() || before.as_ref().is_some_and(Load::has_errors);
    let selected = if incomplete {
        None
    } else {
        selector.map(|s| select(&current.model, s)).transpose()?
    };
    let changes = match &before {
        Some(old) if !incomplete => changes(&old.model, &current.model)?,
        _ => Vec::new(),
    };
    let roots: Vec<_> = selected
        .iter()
        .chain(changes.iter().map(|c| &c.object))
        .cloned()
        .collect();
    let mut diagnostics = Vec::new();
    let mut analyse = |load: &Load| {
        let mut analysis = if incomplete {
            Analysis::default()
        } else {
            let mut index = ReferenceIndex::new(&load.model);
            for (path, text) in &files {
                index.add_query(path, text);
            }
            index.dependents(&roots)
        };
        for d in load_diagnostics(load) {
            if let Source::Tmdl { path } = &d.span.source
                && d.severity == Severity::Error
            {
                analysis.not_analysed.push(Gap {
                    object: Object {
                        kind: "file".into(),
                        table: None,
                        name: path.clone(),
                    },
                    property: "tmdl".into(),
                    span: d.span.clone(),
                    reason: d.message.clone(),
                });
            }
            diagnostics.push(d);
        }
        analysis
    };
    let current = analyse(&current);
    let before = before.as_ref().map(analyse);
    let outcome = if incomplete {
        Outcome::Refused {
            engine: None,
            reason: "Incomplete TMDL. The models and queries were not analysed.".into(),
        }
    } else if !current.not_analysed.is_empty()
        || before.as_ref().is_some_and(|a| !a.not_analysed.is_empty())
    {
        Outcome::Degraded { engine: None, reason: "Some expressions were not analysed completely. Only resolved references are shown; missing results do not establish no impact.".into() }
    } else {
        Outcome::Ok { engine: None }
    };
    Ok(ImpactReport {
        outcome,
        diagnostics,
        truncated: false,
        scope,
        query_files: files.len(),
        selected,
        changes,
        current,
        before,
    })
}
