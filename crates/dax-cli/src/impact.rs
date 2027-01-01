use crate::{git, load, read_folder, refused};
use dax_contract::impact::{
    Analysis, Gap, HeaderChange, ImpactReport, Object, QueryOutput, ReportSearch,
};
use dax_contract::{Outcome, Severity, Source};
use dax_model::{Load, vpax::Export};
use dax_semantics::impact::{ReferenceIndex, changes, compare_outputs, growth, select, sizes};
use dax_semantics::load_diagnostics;
use dax_test::suite::ImpactSuite;
use std::collections::{BTreeMap, BTreeSet};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

mod reports;
mod summary;

const USAGE: &str = "Expected impact <model> (<object> | --against <older model> | --git <revision>) [--stats <file.vpax>] [--max-growth-bytes <N>] [--reports <folder>]... [--queries <folder> [--against-queries <older folder>]]... [--suite <suite.json>]... [--format json|summary]";

// Key both versions by the current path, keeping the actual source for spans.
type Files = BTreeMap<PathBuf, (String, String)>;

fn queries(folder: &Path, source: &Path) -> Result<Files, String> {
    let mut files = Files::new();
    let mut entries = Vec::new();
    read_folder(source, "dax", &mut entries)
        .map_err(|e| format!("Queries in {} not analysed: {e}", source.display()))?;
    for (path, text) in entries {
        let relative = Path::new(&path).strip_prefix(source).unwrap();
        files.insert(folder.join(relative), (path, text));
    }
    Ok(files)
}

// Match suite-relative paths even if the query has since been deleted.
fn app_key(path: &Path) -> Result<PathBuf, String> {
    let full = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for parent in full.ancestors() {
        match parent.canonicalize() {
            Ok(root) => return Ok(root.join(full.strip_prefix(parent).unwrap())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!("Cannot resolve {}.", path.display()))
}

fn git_queries(folder: &Path, commit: &str, files: &mut Files) -> Result<(), String> {
    // The entire query folder may have been removed from the working tree.
    let root = folder
        .ancestors()
        .find(|p| p.is_dir())
        .unwrap_or(Path::new("."));
    let prefix = folder.strip_prefix(root).unwrap_or(folder);
    git::read_files(
        root,
        commit,
        |name, regular| {
            let path = Path::new(name);
            if !path.starts_with(prefix)
                || !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("dax"))
            {
                return Ok(false);
            }
            if !regular {
                return Err(format!("Expected a regular file: {commit}:{name}"));
            }
            Ok(true)
        },
        |id, name, text| {
            let path = folder.join(Path::new(name).strip_prefix(prefix).unwrap());
            files.insert(path, (format!("{id}:{name}"), text));
        },
    )
}

pub fn command(args: &[String]) -> ExitCode {
    let summary = args
        .windows(2)
        .find(|p| p[0] == "--format")
        .is_some_and(|p| p[1] == "summary");
    let mut sides = String::new();
    match run(args, summary.then_some(&mut sides), crate::test::query_path) {
        Ok(report) => {
            if summary {
                print!("{}", summary::render(&report, &sides));
            } else {
                println!("{}", serde_json::to_string(&report).unwrap());
            }
            ExitCode::from(report.outcome.exit_code())
        }
        Err(reason) => {
            if summary {
                print!("{}", summary::refused(&reason));
            } else {
                println!("{}", serde_json::to_string(&refused(reason)).unwrap());
            }
            ExitCode::from(2)
        }
    }
}

fn has_gaps(
    current: &Analysis,
    before: Option<&Analysis>,
    outputs: &[QueryOutput],
    reports: &[ReportSearch],
) -> bool {
    reports.iter().any(|r| !r.not_analysed.is_empty())
        || outputs
            .iter()
            .any(|q| matches!(q.change, HeaderChange::Unknown { .. }))
        || std::iter::once(current).chain(before).any(|a| {
            !a.not_analysed.is_empty() || a.suggested_tests.iter().any(|t| t.not_analysed.is_some())
        })
}

pub(crate) fn run(
    args: &[String],
    mut summary: Option<&mut String>,
    query_path: impl Fn(&str, &str) -> Result<PathBuf, String>,
) -> Result<ImpactReport, String> {
    let [folder, action, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let folder = Path::new(folder);
    let current = load(folder).map_err(|e| format!("Model not analysed: {e}"))?;
    let mut commit = None;
    let (before, selector, options) = match (action.as_str(), rest) {
        ("--against", [path, options @ ..]) if !path.starts_with("--") => (
            Some(load(Path::new(path)).map_err(|e| format!("Earlier model not analysed: {e}"))?),
            None,
            options,
        ),
        ("--git", [rev, options @ ..]) if !rev.starts_with("--") => {
            crate::model_file::require_folder(folder)?;
            let id = git::commit(folder, rev)?;
            let old = git::load(folder, &id).map_err(|e| format!("Git model not analysed: {e}"))?;
            commit = Some(id);
            (Some(old), None, options)
        }
        (name, options) if !name.starts_with("--") => (None, Some(name), options),
        _ => return Err(USAGE.into()),
    };
    for load in std::iter::once(&current).chain(&before) {
        if let Some(reason) = load.model.partial_reason() {
            return Err(reason.into());
        }
    }
    let mut files = Files::new();
    let mut old_files = Files::new();
    let mut suites = BTreeMap::new();
    let mut stats = None;
    let mut growth_check = None;
    let mut report_paths = BTreeSet::new();
    let mut searched_queries = false;
    let mut format_seen = false;
    let mut pairs = options.chunks(2).peekable();
    while let Some(pair) = pairs.next() {
        let [flag, path] = pair else {
            return Err(USAGE.into());
        };
        if path.starts_with("--") {
            return Err(USAGE.into());
        }
        if flag == "--reports" {
            report_paths.insert(Path::new(path));
            continue;
        }
        if flag == "--max-growth-bytes" {
            let Some(older) = &before else {
                return Err(USAGE.into());
            };
            if growth_check.is_some() {
                return Err(USAGE.into());
            }
            let limit = path
                .parse()
                .map_err(|_| "Expected a non-negative integer for --max-growth-bytes.")?;
            growth_check = Some(growth(&older.model, &current.model, limit)?);
            continue;
        }
        if flag == "--stats" {
            if stats.is_some()
                || current.model.vpax.is_some()
                || !path.to_lowercase().ends_with(".vpax")
            {
                return Err("Use --stats once with a TMDL or BIM model and a .vpax file.".into());
            }
            let export = crate::model_file::load(Path::new(path))?
                .model
                .vpax
                .filter(|e| !e.tables.is_empty())
                .ok_or("No VPAX table statistics in --stats.")?;
            stats = Some(export);
            continue;
        }
        if flag == "--format" {
            if format_seen || !matches!(path.as_str(), "json" | "summary") {
                return Err(USAGE.into());
            }
            format_seen = true;
            continue;
        }
        if flag == "--suite" {
            let text = crate::read_text(Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
            let suite = ImpactSuite::parse(&text).map_err(|e| format!("{path}: {e}"))?;
            suites.insert(path, suite);
            continue;
        }
        if flag != "--queries" {
            return Err(USAGE.into());
        }
        searched_queries = true;
        let folder = Path::new(path);
        if let Some(id) = &commit {
            git_queries(folder, id, &mut old_files)?;
            if !folder.try_exists().map_err(|e| format!("{path}: {e}"))?
                && old_files.keys().any(|key| key.starts_with(folder))
            {
                continue;
            }
        }
        let current_files = queries(folder, folder)?;
        if before.is_some() && commit.is_none() {
            if let Some([flag, older]) = pairs.peek().copied()
                && flag == "--against-queries"
                && !older.starts_with("--")
            {
                old_files.extend(queries(folder, Path::new(older))?);
                pairs.next();
            } else {
                old_files.extend(current_files.clone());
            }
        }
        files.extend(current_files);
    }
    let paths: BTreeSet<_> = files.keys().chain(old_files.keys()).collect();
    let mut app_paths = BTreeMap::new();
    if before.is_some() && !suites.is_empty() {
        for &path in &paths {
            app_paths.insert(app_key(path)?, path);
        }
    }

    let incomplete = current.has_errors() || before.as_ref().is_some_and(Load::has_errors);
    let mut scope = String::from("Static references, not evaluated results.");
    if report_paths.is_empty() || incomplete {
        scope.push_str(" Power BI reports were not searched.");
    } else {
        scope.push_str(" Only supplied PBIR definitions searched. Field names matched against affected objects in either model; relationship and role effects are possible filters, not bindings. Dataset connections not verified.");
    }
    if paths.is_empty() {
        scope.push_str(" App queries were not searched.");
        if searched_queries {
            scope.push_str(" No .dax files were found.");
        }
    }
    if suites.is_empty() {
        scope.push_str(" Test suites were not searched.");
    }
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
    let compare = before.is_some();
    let mut analyse = |label: &str, load: &Load, inputs: &Files, stats: Option<&Export>| {
        let mut shapes = BTreeMap::new();
        let mut analysis = if incomplete {
            Analysis::default()
        } else {
            let mut index = ReferenceIndex::new(&load.model);
            for (key, (path, text)) in inputs {
                if compare {
                    shapes.insert(key.clone(), index.add_query_with_outputs(path, text));
                } else {
                    index.add_query(path, text);
                }
            }
            for (path, suite) in &suites {
                suite.index(path, load, &mut index, |name| {
                    let file = query_path(path, name)?;
                    if !app_paths.is_empty()
                        && let Some(&key) = app_paths.get(&app_key(&file)?)
                    {
                        let (_, text) = inputs
                            .get(key)
                            .ok_or_else(|| format!("No {name} in this version."))?;
                        let previous = old_files.get(key).map(|(_, t)| t.replace("\r\n", "\n"));
                        let current = files.get(key).map(|(_, t)| t.replace("\r\n", "\n"));
                        return Ok((text.clone(), previous != current));
                    }
                    crate::read_query(&file).map(|text| (text, false))
                });
            }
            let mut analysis = index.dependents(&roots);
            if let Some(stats) = stats {
                analysis.sizes = Some(sizes(&load.model, stats, &roots, &analysis.dependents));
            }
            if let Some(out) = summary.as_deref_mut() {
                summary::side(out, label, &analysis, &index);
            }
            analysis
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
        (analysis, shapes)
    };
    let (now, shapes) = analyse("Current", &current, &files, stats.as_ref());
    let mut query_outputs = Vec::new();
    let earlier = before.as_ref().map(|load| {
        let (analysis, old_shapes) = analyse("Before", load, &old_files, None);
        for path in &paths {
            query_outputs.extend(compare_outputs(
                &path.display().to_string(),
                old_shapes.get(*path),
                shapes.get(*path),
            ));
        }
        analysis
    });
    let reports = if incomplete || report_paths.is_empty() {
        Vec::new()
    } else {
        let versions = std::iter::once((&current.model, &now))
            .chain(before.iter().map(|l| &l.model).zip(&earlier));
        reports::search(report_paths, &roots, selected.as_ref(), versions)
    };
    let external = selected
        .as_ref()
        .is_some_and(|o| matches!(o.kind.as_str(), "externalTable" | "externalMeasure"));
    let outcome = if incomplete {
        Outcome::Refused {
            engine: None,
            reason: "Incomplete TMDL. The models and queries were not analysed.".into(),
        }
    } else if external
        || now.external_references > 0
        || earlier.as_ref().is_some_and(|a| a.external_references > 0)
    {
        Outcome::Degraded { engine: None, reason: "Deploy-time names have no definitions. References are partial; missing results do not establish no impact.".into() }
    } else if has_gaps(&now, earlier.as_ref(), &query_outputs, &reports) {
        Outcome::Degraded { engine: None, reason: "Some expressions, tests, reports or output columns were not analysed completely. Missing results do not establish no impact.".into() }
    } else if let Some(check) = &growth_check
        && (!check.exceeded.is_empty() || !check.unknown.is_empty())
    {
        Outcome::Degraded {
            engine: None,
            reason: format!(
                "VPAX growth check: {} over limit, {} unknown.",
                check.exceeded.len(),
                check.unknown.len()
            ),
        }
    } else {
        Outcome::Ok { engine: None }
    };
    Ok(ImpactReport {
        outcome,
        diagnostics,
        truncated: false,
        totals: BTreeMap::new(),
        scope,
        query_files: paths.len(),
        query_outputs,
        test_suites: suites.len(),
        selected,
        changes,
        growth: growth_check,
        reports,
        current: now,
        before: earlier,
    })
}
