//! Preview a library against the candidate model. Only the last step
//! writes, and no source or target is inferred from the model's lock file.
mod model;
mod source;
mod suites;
mod types;

use crate::{query_files, refused};
use dax_contract::{
    Diagnostic, Outcome, Owner, Semantics, Severity, Source as Location, impact::ChangeKind,
    library::LibraryReport,
};
use dax_model::Load;
use dax_semantics::{
    Coverage, Input, check_with_coverage,
    impact::{ReferenceIndex, changes, select},
};
use model::ModelFiles;
use source::{Source, public};
use std::{collections::HashMap, path::Path, process::ExitCode};

const USAGE: &str = "Expected library status <TMDL folder>... [--check-updates] or library install|update <TMDL folder> <source|daxlib:id@version> [--git <revision>] [--daxlib <main|commit>] [--with <id>]... [--queries <folder>]... [--suite <suite.json> --fixtures <fixtures.json>]... [--semantics import|directlake] [--max-queries <n>] [--write]";

pub fn command(args: &[String]) -> ExitCode {
    match run(args, public::snapshot) {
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

fn run(
    args: &[String],
    snapshot: impl Fn(&str) -> Result<Source, String>,
) -> Result<LibraryReport, String> {
    let [action, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut report = LibraryReport {
        outcome: Outcome::Ok { engine: None },
        written: false,
        models: vec![],
        proposed: Default::default(),
        changes: vec![],
        measure_changes: vec![],
        impact: Default::default(),
        diagnostics: vec![],
        existing_diagnostics: vec![],
        tests: Default::default(),
        scope: "Local inventory only. Sources were not contacted.".into(),
    };
    if action == "status" {
        let check = rest.iter().filter(|a| *a == "--check-updates").count();
        if rest.len() == check
            || check > 1
            || rest
                .iter()
                .any(|a| a.starts_with("--") && a != "--check-updates")
        {
            return Err(USAGE.into());
        }
        for folder in rest.iter().filter(|a| *a != "--check-updates") {
            let inventory = ModelFiles::open(Path::new(folder))?.inventory()?;
            if inventory
                .compatibility_level
                .is_none_or(|level| level < 1702)
                && (inventory.libraries.is_empty()
                    || inventory
                        .libraries
                        .values()
                        .any(|p| !p.functions.is_empty()))
            {
                report.outcome = Outcome::Degraded {
                    reason: "A model lacks a confirmed compatibility level of at least 1702."
                        .into(),
                    engine: None,
                };
            }
            if !inventory.untracked.is_empty() {
                report.outcome = Outcome::Degraded {
                    reason: "Package annotations or templates without corresponding lock entries. Restore daxwright.lock.json from Git before relying on this inventory.".into(),
                    engine: None,
                };
            }
            report.models.push(inventory);
        }
        if check == 1
            && report
                .models
                .iter()
                .any(|m| m.libraries.values().any(|p| p.daxlib_sha256.is_some()))
        {
            let registry = snapshot("main");
            report.scope =
                "Local inventory and newer DAX Lib versions (including prereleases).".into();
            for model in &mut report.models {
                public::check(registry.as_ref(), model);
            }
            if report.models.iter().any(|m| !m.update_errors.is_empty()) {
                let mut reason =
                    "Incomplete DAX Lib version checks. See updateErrors for affected libraries."
                        .to_string();
                if let Outcome::Degraded {
                    reason: earlier, ..
                } = &report.outcome
                {
                    reason.push(' ');
                    reason.push_str(earlier);
                }
                report.outcome = Outcome::Degraded {
                    reason,
                    engine: None,
                };
            }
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
    let mut registry_revision = None;
    let mut write = false;
    let mut queries = Vec::new();
    let mut extra = Vec::new();
    let mut together = Vec::new();
    let mut suites = suites::Options::default();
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
            ("--daxlib", [rev, tail @ ..])
                if registry_revision.is_none() && !rev.starts_with("--") =>
            {
                registry_revision = Some(rev.as_str());
                tail
            }
            ("--with", [id, tail @ ..]) if action == "update" && !id.starts_with("--") => {
                together.push(id.as_str());
                tail
            }
            ("--semantics", [value, tail @ ..]) if suites.semantics.is_none() => {
                suites.semantics = Some(match value.as_str() {
                    "import" => Semantics::Import,
                    "directlake" => Semantics::DirectLake,
                    _ => return Err("Expected --semantics import or directlake.".into()),
                });
                tail
            }
            ("--max-queries", [value, tail @ ..]) if suites.queries.is_none() => {
                suites.queries = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("Expected a positive --max-queries.")?,
                );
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
        .untracked
        .iter()
        .any(|name| name.starts_with("template:"))
    {
        return Err("Untracked templates. Restore daxwright.lock.json and daxwright.templates.json from Git before changing libraries.".into());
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
    let source;
    let mut packages;
    if let Some(spec) = location.strip_prefix("daxlib:") {
        if registry_revision.is_some() {
            return Err("--daxlib is for private sources only.".into());
        }
        let (id, version) = public::request(spec)?;
        let mut pins = vec![(id.into(), version.into())];
        for peer in together {
            let spec = peer
                .strip_prefix("daxlib:")
                .ok_or("Expected --with daxlib:<id>@<version>.")?;
            let (id, version) = public::request(spec)?;
            if !inventory
                .libraries
                .iter()
                .any(|(name, lib)| name.eq_ignore_ascii_case(id) && lib.daxlib_sha256.is_some())
            {
                return Err(format!("Cannot update {id}: not installed from DAX Lib."));
            }
            pins.push((id.into(), version.into()));
        }
        source = snapshot(revision.unwrap_or("main"))?;
        packages = Vec::new();
        public::resolve(&source, pins, &mut packages)?;
    } else {
        for &id in &together {
            if !inventory.libraries.contains_key(id) {
                return Err(format!("Cannot update {id}: not installed."));
            }
        }
        source = Source::open(location, revision)?;
        packages = source.packages(&together)?;
        let pins = packages
            .iter()
            .flat_map(|p| p.manifest.public.clone())
            .collect::<Vec<_>>();
        if let Some(rev) = registry_revision {
            if pins.is_empty() {
                return Err("No daxlibDependencies in this private library.".into());
            }
            public::resolve(&snapshot(rev)?, pins, &mut packages)?;
        } else {
            for package in &mut packages {
                for (id, version) in std::mem::take(&mut package.manifest.public) {
                    let Some((name, _)) = inventory.libraries.iter().find(|(name, p)| {
                        name.eq_ignore_ascii_case(&id)
                            && p.daxlib_sha256.is_some()
                            && p.version == version
                    }) else {
                        return Err(format!(
                            "Requires DAX Lib {id}@{version}. Install it first or pass --daxlib main or --daxlib <commit>."
                        ));
                    };
                    if package
                        .manifest
                        .public
                        .insert(name.clone(), version)
                        .is_some()
                    {
                        return Err(format!("Duplicate DAX Lib dependency {name}."));
                    }
                }
            }
        }
    }
    if inventory
        .compatibility_level
        .is_none_or(|level| level < 1702)
        && packages.iter().any(|p| !p.functions.trim().is_empty())
    {
        let level = inventory
            .compatibility_level
            .map_or_else(|| "unknown".into(), |n| n.to_string());
        return Err(format!(
            "{folder}: functions require compatibility level 1702 or later; found {level}."
        ));
    }
    let incoming: Vec<_> = packages
        .iter()
        .flat_map(|p| p.templates.keys().map(String::as_str))
        .collect();
    let original = files.load(None, &incoming);
    if let Some(d) = original
        .diagnostics
        .iter()
        .find(|d| d.severity == dax_model::Severity::Error)
    {
        return Err(format!(
            "Cannot compare the original model: {}: {}",
            d.source.file, d.message
        ));
    }
    let mut plan = files.plan(
        &inventory,
        &original,
        &source,
        &packages,
        action == "update",
    )?;
    let candidate = files.load(Some(&plan), &[]);
    report.models.push(inventory);
    report.changes = std::mem::take(&mut plan.changes);
    report.proposed = std::mem::take(&mut plan.proposed);
    report.scope = format!(
        "Before: static model callers and {} supplied app queries. No reports or other app code searched. Strict checks compare both models; fixture tests use the proposed model.",
        queries.len()
    );
    check(&mut report, &original, &candidate, &queries)?;
    if candidate.has_errors() {
        report.scope.push_str(" Incomplete model; no tests run.");
    } else {
        report.tests = suites.run(&source, &packages, files.folder, &candidate, &extra);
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
    if write && !matches!(report.outcome, Outcome::Refused { .. }) {
        for (path, text) in &queries {
            if crate::read_query(Path::new(path))? != *text {
                return Err(format!("{path}: query changed during analysis."));
            }
        }
        suites.verify(&source, files.folder)?;
        report.written = files.write(&plan)?;
    }
    Ok(report)
}

fn check(
    report: &mut LibraryReport,
    original: &Load,
    candidate: &Load,
    queries: &[(String, String)],
) -> Result<(), String> {
    let mut roots = report
        .changes
        .iter()
        .filter(|c| c.before.is_some())
        .map(|c| select(&original.model, &format!("function:{}", c.name)))
        .collect::<Result<Vec<_>, _>>()?;
    let function_count = roots.len();
    if original.model.has_measure_families && !candidate.has_errors() {
        report.measure_changes = changes(&original.model, &candidate.model)?
            .into_iter()
            .filter(|c| c.object.kind == "measure")
            .collect();
        roots.extend(
            report
                .measure_changes
                .iter()
                .filter(|c| !matches!(c.change, ChangeKind::Added))
                .map(|c| c.object.clone()),
        );
    }
    let mut index = ReferenceIndex::new(&original.model);
    for (path, text) in queries {
        index.add_query(path, text);
    }
    report.impact = index.dependents(&roots);
    let (functions, measures) = roots.split_at(function_count);
    if !functions.is_empty() && !measures.is_empty() {
        // The combined trace excludes roots, even when a changed measure
        // is itself a caller of a changed function.
        report.impact.dependents.extend(
            index
                .dependents(functions)
                .dependents
                .into_iter()
                .filter(|caller| measures.contains(&caller.object)),
        );
    }
    let mut incomplete = false;
    for query in std::iter::once(None).chain(queries.iter().map(Some)) {
        let mut inspect = |load: &Load| {
            let input = query.map_or(Input::Model, |(_, text)| Input::Query(text));
            let mut result = check_with_coverage(load, input, Coverage::Strict);
            incomplete |= load.has_errors()
                || result.truncated
                || result
                    .coverage
                    .is_none_or(|coverage| !coverage.skipped.is_empty());
            if let Some((path, _)) = query {
                // Query checks also return the model load diagnostics, reported once above.
                result.diagnostics.retain_mut(|d| {
                    if !matches!(d.span.source, Location::Dax) {
                        return false;
                    }
                    d.span.source = Location::DaxFile { path: path.clone() };
                    true
                });
            }
            result.diagnostics
        };
        let before = inspect(original);
        let after = inspect(candidate);
        let mut counts = HashMap::new();
        for d in &before {
            *counts.entry(key(d)).or_insert(0usize) += 1;
        }
        for d in &after {
            if let Some(count) = counts.get_mut(&key(d))
                && *count > 0
            {
                *count -= 1;
                report.existing_diagnostics.push(d.clone());
            } else {
                report.diagnostics.push(d.clone());
            }
        }
        if candidate.has_errors() {
            break;
        }
    }
    if !incomplete {
        types::check(report, original, candidate, queries);
    }
    let reason = if incomplete {
        Some("Cannot compare incomplete, unparseable or truncated checks.")
    } else if report
        .diagnostics
        .iter()
        .any(|d| d.severity != Severity::Info)
    {
        Some("The proposed model or its callers have new diagnostics.")
    } else if report.existing_diagnostics.iter().any(|d| {
        (d.code.starts_with("unchecked-") || d.severity == Severity::Error)
            && report.impact.dependents.iter().any(|caller| {
                caller.direct
                    && caller
                        .references
                        .iter()
                        .any(|r| functions.contains(&r.target))
                    && match &d.span.source {
                        Location::DaxFile { path } => {
                            caller.object.kind == "query" && *path == caller.object.name
                        }
                        _ => d.location.as_ref().is_some_and(|loc| {
                            loc.object.name == caller.object.name
                                && loc.object.kind == caller.object.kind
                                && loc.object.table == caller.object.table
                        }),
                    }
            })
    }) {
        Some(
            "A direct caller already has an error or unchecked reference; the change is not proven safe.",
        )
    } else {
        None
    };
    if let Some(reason) = reason {
        report.outcome = Outcome::Refused {
            engine: None,
            reason: reason.into(),
        };
    } else if !report.existing_diagnostics.is_empty() {
        report.outcome = Outcome::Degraded { engine: None, reason: "Existing diagnostics remain. No new problems detected; check written and existingDiagnostics.".into() };
    }
    Ok(())
}

// Match a multiset per input and owner. A declaration inserted above another
// function can move every later span without changing any of its diagnostics.
fn key(d: &Diagnostic) -> (&str, Option<&Owner>, &str, &str, Severity) {
    let path = match &d.span.source {
        Location::Tmdl { path } | Location::DaxFile { path } => path.as_str(),
        Location::Model { object, .. } => object.as_str(),
        _ => "",
    };
    (
        path,
        d.location.as_ref().map(|l| &l.object),
        &d.code,
        &d.message,
        d.severity,
    )
}
