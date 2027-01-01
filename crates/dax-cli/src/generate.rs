//! Stage a recipe-free copy. Never edit or look for generated files in the source.
mod render;
mod stage;

use crate::{compose_model, read_folder, refused};
use dax_contract::{GenerationReport, Outcome};
use dax_model::{Load, load_tmdl};
use std::{collections::BTreeMap, path::Path, process::ExitCode};

const GENERATED: &str = "definition/daxwright.measures.tmdl";
type Files = BTreeMap<String, String>;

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

fn run(args: &[String]) -> Result<GenerationReport, String> {
    let usage = "Expected generate <TMDL folder> --output <stage> [--write | --check]";
    let [source, flag, output, options @ ..] = args else {
        return Err(usage.into());
    };
    if source.starts_with("--") || flag != "--output" || output.starts_with("--") {
        return Err(usage.into());
    }
    let mode = match options {
        [] => "",
        [mode] if matches!(mode.as_str(), "--write" | "--check") => mode.as_str(),
        _ => return Err(usage.into()),
    };
    crate::model_file::require_folder(Path::new(source))?;
    let source = Path::new(source)
        .canonicalize()
        .map_err(|e| format!("{source}: {e}"))?;
    let output = stage::destination(&source, Path::new(output))?;
    let old = stage::read(&output)?;
    let files = build(&source)?;
    let mut report = GenerationReport {
        outcome: Outcome::Ok { engine: None },
        written: false,
        added: vec![],
        modified: vec![],
        removed: old
            .keys()
            .filter(|p| !files.contains_key(*p))
            .cloned()
            .collect(),
        before: old.get(GENERATED).cloned(),
        after: files.get(GENERATED).cloned(),
    };
    for (path, text) in &files {
        match old.get(path) {
            None => report.added.push(path.clone()),
            Some(prev) if prev != text => report.modified.push(path.clone()),
            _ => (),
        }
    }
    if old != files {
        if mode == "--check" {
            report.outcome = Outcome::Refused {
                reason: "Staged definition is out of date. Preview and rerun with --write.".into(),
                engine: None,
            };
        } else if mode == "--write" {
            report.outcome = stage::publish(&output, &old, &files, &source)?;
            report.written = true;
        }
    }
    Ok(report)
}

fn validate(load: &Load) -> Result<(), String> {
    if let Some(d) = load
        .diagnostics
        .iter()
        .find(|d| d.severity == dax_model::Severity::Error)
    {
        let at = load.model.files[&d.source.file]
            .positions
            .at(d.source.bytes.start);
        return Err(format!(
            "{}:{}:{}: {}",
            d.source.file, at.line, at.column, d.message
        ));
    }
    Ok(())
}

fn build(source: &Path) -> Result<Files, String> {
    let mut inputs = vec![];
    read_folder(source, "tmdl", &mut inputs).map_err(|e| format!("{}: {e}", source.display()))?;
    if inputs.is_empty() {
        return Err(format!("No TMDL files in {}.", source.display()));
    }
    let expanded = compose_model(source, &inputs, true)?;
    validate(&expanded)?;
    if !expanded.model.has_measure_families {
        return Err(format!(
            "No {} for {}. To remove all variants, keep the recipe with an empty families array.",
            crate::FAMILIES,
            source.display()
        ));
    }
    let generated = render::render(&expanded.model, &inputs)?;
    for (path, _) in &mut inputs {
        let relative = Path::new(path).strip_prefix(source).unwrap();
        let key = format!("definition/{}", stage::key(relative)?);
        if key.eq_ignore_ascii_case(GENERATED) {
            return Err(format!(
                "{path} is reserved for generated measures. Pass the source, not the stage."
            ));
        }
        *path = key;
    }
    if !generated.is_empty() {
        // read_folder visits root files before subdirectories, not in full path order.
        let index = inputs.partition_point(|(path, _)| {
            !path["definition/".len()..].contains('/') && path.as_str() < GENERATED
        });
        inputs.insert(index, (GENERATED.into(), generated));
    }
    let staged = load_tmdl(
        inputs
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    validate(&staged)?;
    if !expanded.model.tables.iter().map(|t| &t.name).eq(staged
        .model
        .tables
        .iter()
        .map(|t| &t.name))
    {
        return Err("Generated TMDL changed the table order.".into());
    }
    if let Some(change) = dax_semantics::impact::changes(&expanded.model, &staged.model)?.first() {
        return Err(format!(
            "Generated TMDL changed {} during round trip.",
            change.object.name
        ));
    }
    let mut files = inputs.into_iter().collect();
    stage::include_item_files(source, &mut files)?;
    Ok(files)
}
