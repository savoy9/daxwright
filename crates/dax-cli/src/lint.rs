use crate::{
    USAGE, compose_model,
    config::{self, CONFIG, input_folder},
    dax_input, findings, load, load_with_sources, parameters, query_files,
};
use dax_contract::{CommandResult, Diagnostic, Outcome};
use dax_lint::{
    Rules,
    fix::{Edit, Plan, Skipped},
};
use dax_live::{Dax, Parameters};
use dax_model::Load;
use dax_semantics::Input;
use serde::Serialize;
use std::{fs, io::Write, path::Path, process::ExitCode};

pub fn offline(folder: &Path, input: Input<'_>) -> Result<CommandResult, String> {
    let model = load(folder)?;
    let root = input_folder(folder);
    Ok(config::load(root, None, false, Rules::parse)?.lint(&model, input, root))
}

pub fn command(args: &[String], format: &findings::Format) -> Result<ExitCode, String> {
    let (folder, mut file, mut args) = match args {
        [path, rest @ ..] if !path.starts_with("--") => {
            let path = Path::new(path);
            if path.is_dir() || crate::model_file::is_model(path) {
                (Some(path), None, rest)
            } else {
                (None, Some(path), rest)
            }
        }
        _ => (None, None, args),
    };
    let mut bindings = None;
    let mut stats = None;
    let (mut config, mut dax, mut rule, mut init) = (None, None, None, false);
    let (mut fix, mut write) = (false, false);
    while let [flag, rest @ ..] = args {
        let switch = match flag.as_str() {
            "--init" => Some(&mut init),
            "--fix" => Some(&mut fix),
            "--write" => Some(&mut write),
            _ => None,
        };
        if let Some(switch) = switch {
            if *switch {
                return Err(USAGE.into());
            }
            *switch = true;
            args = rest;
            continue;
        }
        let [value, tail @ ..] = rest else {
            return Err(USAGE.into());
        };
        if value.starts_with("--") && !matches!(flag.as_str(), "--expression" | "--query") {
            return Err(format!("Missing value for {flag}."));
        }
        match flag.as_str() {
            "--config" if config.is_none() => config = Some(Path::new(value)),
            "--stats" if stats.is_none() => stats = Some(Path::new(value)),
            "--file" if file.is_none() => file = Some(Path::new(value)),
            "--parameters" if bindings.is_none() => bindings = Some(parameters(value)?),
            "--rule" if rule.is_none() => rule = Some(value.as_str()),
            "--expression" | "--query" if dax.is_none() => dax = Some((flag.as_str(), value)),
            _ => return Err(USAGE.into()),
        }
        args = tail;
    }
    if [init, rule.is_some(), dax.is_some()]
        .into_iter()
        .filter(|x| *x)
        .count()
        > 1
        || (file.is_some() && dax.is_some())
        || (bindings.is_some() && (init || (rule.is_some() && !fix) || dax.is_some()))
        || (fix && (init || dax.is_some()))
    {
        return Err(USAGE.into());
    }
    if write && !fix {
        return Err("--write requires --fix.".into());
    }
    if fix && let Some(dir) = folder {
        crate::model_file::require_folder(dir)?;
    }
    let config_root = input_folder(folder.or(file).ok_or(USAGE)?);
    if stats.is_some() && (init || (rule.is_some() && !fix) || !folder.is_some_and(Path::is_dir)) {
        return Err("--stats requires linting a TMDL folder.".into());
    }
    let print = |result: CommandResult| {
        format.print(&result);
        Ok(ExitCode::from(result.outcome.exit_code()))
    };
    if init {
        if let Some(path) = folder {
            crate::model_file::require_folder(path)?;
        }
        let default = config_root.join(CONFIG);
        let path = config.unwrap_or(&default);
        fs::File::create_new(path)
            .and_then(|mut f| f.write_all(Rules::starter().as_bytes()))
            .map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
        return print(CommandResult {
            outcome: Outcome::Ok { engine: None },
            diagnostics: Vec::new(),
            truncated: false,
            objects: None,
            coverage: None,
            tests: None,
        });
    }
    let rules = config::load(config_root, config, true, Rules::parse)?;
    if let Some(name) = rule {
        let definition = rules.definition(name)?;
        if !fix {
            print!("{definition}");
            return Ok(ExitCode::SUCCESS);
        }
    }
    let mut tmdl = Vec::new();
    let mut model = match folder {
        Some(dir) => load_with_sources(dir, &mut tmdl, false)?,
        None => None,
    };
    if let Some(dir) = folder
        && model.is_none()
        && (file.is_some() || dax.is_some() || stats.is_some())
    {
        return Err(format!("No TMDL files in {}.", dir.display()));
    }
    if let (Some(load), Some(path)) = (&mut model, stats) {
        crate::model_file::attach_stats(&mut load.model, path)?;
    }
    if let (Some(model), Some(dir), None) = (&mut model, folder, file) {
        if bindings.is_some() {
            return Err("Lint parameters require query files.".into());
        }
        let mut stdin = String::new();
        let result = rules.lint(model, dax_input(dax, &mut stdin)?, input_folder(dir));
        if !fix {
            return print(result);
        }
        let mut plan = Plan::new(&tmdl, &result.diagnostics, rule)?;
        let mut report = result;
        while !plan.edits.is_empty() {
            let mut candidate = compose_model(dir, &updated(&tmdl, &plan), false)?;
            if let Some(d) = candidate
                .diagnostics
                .iter()
                .find(|d| d.severity == dax_model::Severity::Error)
            {
                return Err(format!("Cannot reload {}: {}", d.source.file, d.message));
            }
            if !plan.verify_model(&tmdl, &model.model, &candidate.model)? {
                continue;
            }
            if write {
                candidate.model.vpax = model.model.vpax.take();
                report = rules.lint(&candidate, Input::Model, input_folder(dir));
            }
            break;
        }
        return finish(plan, report, &tmdl.iter().collect::<Vec<_>>(), write);
    }
    let path = file.or(folder).ok_or(USAGE)?;
    let files = query_files(path)?;
    let model = model.unwrap_or_else(|| Load {
        model: Default::default(),
        diagnostics: vec![],
    });
    let root = input_folder(path);
    let mut result = rules.lint_files(&model, &files, root);
    let errors = parameter_errors(&files, bindings.as_ref());
    if !errors.is_empty() {
        result.diagnostics.extend(errors);
        result.outcome = Outcome::Refused {
            engine: None,
            reason: "Invalid query parameters.".into(),
        };
        return print(result);
    }
    if !fix {
        return print(result);
    }
    let mut plan = Plan::new(&files, &result.diagnostics, rule)?;
    while !plan.edits.is_empty() {
        if !plan.verify_queries(&model.model, &files)? {
            continue;
        }
        let candidate = updated(&files, &plan);
        if let Some(d) = parameter_errors(&candidate, bindings.as_ref()).first() {
            return Err(format!(
                "Lint fixes would invalidate query parameters: {}",
                d.message
            ));
        }
        if write {
            result = rules.lint_files(&model, &candidate, root);
        }
        break;
    }
    let inputs = tmdl.iter().chain(&files).collect::<Vec<_>>();
    finish(plan, result, &inputs, write)
}

fn parameter_errors(files: &[(String, String)], bindings: Option<&Parameters>) -> Vec<Diagnostic> {
    let Some(bindings) = bindings else {
        return Vec::new();
    };
    bindings
        .check_inputs(
            files
                .iter()
                .map(|(path, text)| (Some(path.as_str()), Dax::Query(text))),
        )
        .into_iter()
        .filter(|d| d.code != "missing-parameter")
        .collect()
}

fn updated(files: &[(String, String)], plan: &Plan) -> Vec<(String, String)> {
    files
        .iter()
        .map(|(p, text)| (p.clone(), plan.changed.get(p).unwrap_or(text).clone()))
        .collect()
}

#[derive(Serialize)]
struct Report {
    #[serde(flatten)]
    result: CommandResult,
    edits: Vec<Edit>,
    skipped: Vec<Skipped>,
    written: bool,
}

fn finish(
    plan: Plan,
    result: CommandResult,
    inputs: &[&(String, String)],
    write: bool,
) -> Result<ExitCode, String> {
    let written = write && !plan.edits.is_empty();
    if written {
        crate::rename::apply(inputs, &plan.changed)?;
    }
    let exit = ExitCode::from(result.outcome.exit_code());
    findings::print_json(&Report {
        result,
        edits: plan.edits,
        skipped: plan.skipped,
        written,
    });
    Ok(exit)
}
