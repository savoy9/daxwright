use crate::{read_folder, read_query, read_text, refused, replace, test::query_path};
use dax_contract::{
    Outcome,
    impact::{HeaderChange, RenameReport},
};
use dax_semantics::{impact::ReferenceIndex, rename::plan};
use dax_test::suite::ImpactSuite;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Expected rename <TMDL folder> <object> <new name> [--queries <folder>]... [--suite <suite.json>]... [--write]";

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

fn run(args: &[String]) -> Result<RenameReport, String> {
    let [folder, selector, new, mut_options @ ..] = args else {
        return Err(USAGE.into());
    };
    if [folder, selector, new].iter().any(|s| s.starts_with("--")) {
        return Err(USAGE.into());
    }
    let mut options = mut_options;
    let mut write = false;
    let mut suites = BTreeSet::new();
    let mut queries = Vec::new();
    while let [flag, rest @ ..] = options {
        if flag == "--write" && !write {
            write = true;
            options = rest;
            continue;
        }
        let [path, tail @ ..] = rest else {
            return Err(USAGE.into());
        };
        if path.starts_with("--") {
            return Err(USAGE.into());
        }
        match flag.as_str() {
            "--queries" => read_folder(Path::new(path), "dax", &mut queries)
                .map_err(|e| format!("{path}: {e}"))?,
            "--suite" => {
                suites.insert(path);
            }
            _ => return Err(USAGE.into()),
        }
        options = tail;
    }
    let root = crate::model_root(Path::new(folder))?;
    let external = root.join(crate::EXTERNAL);
    if external
        .try_exists()
        .map_err(|e| format!("{}: {e}", external.display()))?
    {
        return Err(format!(
            "Rename cannot update deploy-time declarations or inspect their definitions. Use the generated model without {}.",
            external.display()
        ));
    }
    let recipe = root.join(crate::FAMILIES);
    if recipe
        .try_exists()
        .map_err(|e| format!("{}: {e}", recipe.display()))?
    {
        return Err(format!(
            "Rename cannot update measure families. Edit {} and its callers together, then run check.",
            recipe.display()
        ));
    }
    let mut model = Vec::new();
    read_folder(Path::new(folder), "tmdl", &mut model).map_err(|e| format!("{folder}: {e}"))?;
    if model.is_empty() {
        return Err(format!("No TMDL files in {folder}."));
    }
    let mut unique = BTreeSet::new();
    let mut files = Vec::new();
    for (path, text) in queries {
        if unique.insert(
            Path::new(&path)
                .canonicalize()
                .map_err(|e| format!("{path}: {e}"))?,
        ) {
            files.push((path, text));
        }
    }
    let plan = plan(&model, &files, selector, new)?;
    let mut scope = String::from(
        "Static bindings only, not values. Power BI reports, app code and query folders not supplied with --queries were not searched for edits.",
    );
    if files.is_empty() {
        scope.push_str(" No app queries were searched.");
    }
    let mut suggested_tests = Vec::new();
    if suites.is_empty() {
        scope.push_str(" Test suites were not searched.");
    } else {
        scope.push_str(" Suite inputs were searched, not edited. Review direct cases and check assertions for changed headers.");
        let mut index = ReferenceIndex::new(&plan.original.model);
        let changed = plan
            .changed
            .keys()
            .map(|path| {
                Path::new(path)
                    .canonicalize()
                    .map_err(|e| format!("{path}: {e}"))
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        for path in &suites {
            let text = read_text(Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
            let suite = ImpactSuite::parse(&text).map_err(|e| format!("{path}: {e}"))?;
            suite.index(path, &plan.original, &mut index, |name| {
                let file = query_path(path, name)?;
                let text = read_query(&file)?;
                let key = file.canonicalize().map_err(|e| format!("{name}: {e}"))?;
                Ok((text, changed.contains(&key)))
            });
        }
        suggested_tests = index
            .dependents(std::slice::from_ref(&plan.selected))
            .suggested_tests;
    }
    let outcome = if let Some((case, reason)) = suggested_tests
        .iter()
        .find_map(|t| t.not_analysed.as_ref().map(|reason| (t, reason)))
    {
        Outcome::Refused {
            engine: None,
            reason: format!("{} case {}: {reason}", case.suite, case.id),
        }
    } else if plan
        .query_outputs
        .iter()
        .any(|q| matches!(q.change, HeaderChange::Unknown { .. }))
    {
        Outcome::Degraded {
            engine: None,
            reason: "Bindings checked, but some result column names are unknown.".into(),
        }
    } else {
        Outcome::Ok { engine: None }
    };
    let written = write && !matches!(outcome, Outcome::Refused { .. });
    if written {
        let inputs = model.iter().chain(&files).collect::<Vec<_>>();
        apply(&inputs, &plan.changed)?;
    }
    Ok(RenameReport {
        outcome,
        scope,
        written,
        selected: plan.selected,
        new_name: new.clone(),
        edits: plan.edits,
        query_files: files.len(),
        query_outputs: plan.query_outputs,
        test_suites: suites.len(),
        suggested_tests,
    })
}

pub(crate) fn apply(
    inputs: &[&(String, String)],
    changed: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (path, original) in inputs {
        if read_text(Path::new(path)).map_err(|e| format!("{path}: {e}"))? != *original {
            return Err(format!("{path}: file changed during analysis."));
        }
    }
    let mut written = Vec::new();
    for (path, original) in inputs {
        let Some(output) = changed.get(path) else {
            continue;
        };
        if let Err(e) = replace(Path::new(path), original, output) {
            let mut reason = format!("{path}: {e}");
            let mut remaining = Vec::new();
            for (file, before, after) in written.into_iter().rev() {
                if let Err(e) = replace(file, after, before) {
                    remaining.push(format!("{}: {e}", file.display()));
                }
            }
            if remaining.is_empty() {
                reason.push_str(" No edits remain.");
            } else {
                reason.push_str(&format!(" Could not restore: {}", remaining.join("; ")));
            }
            return Err(reason);
        }
        written.push((Path::new(path), original.as_str(), output.as_str()));
    }
    Ok(())
}
