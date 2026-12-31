use crate::{
    USAGE,
    config::{self, CONFIG, input_folder},
    dax_input, load, optional_model, parameters, query_files,
};
use dax_contract::{CommandResult, Outcome};
use dax_lint::Rules;
use dax_live::Dax;
use dax_model::Load;
use dax_semantics::Input;
use std::{fs, io::Write, path::Path};

pub fn offline(folder: &Path, input: Input<'_>) -> Result<CommandResult, String> {
    let model = load(folder)?;
    let root = input_folder(folder);
    Ok(config::load(root, None, false, Rules::parse)?.lint(&model, input, root))
}

pub fn command(args: &[String]) -> Result<Option<CommandResult>, String> {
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
    while let [flag, rest @ ..] = args {
        if flag == "--init" && !init {
            init = true;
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
        || (bindings.is_some() && (init || rule.is_some() || dax.is_some()))
    {
        return Err(USAGE.into());
    }
    let config_root = input_folder(folder.or(file).ok_or(USAGE)?);
    if stats.is_some() && (init || rule.is_some() || !folder.is_some_and(Path::is_dir)) {
        return Err("--stats requires linting a TMDL folder.".into());
    }
    if init {
        if let Some(path) = folder {
            crate::model_file::require_folder(path)?;
        }
        let default = config_root.join(CONFIG);
        let path = config.unwrap_or(&default);
        fs::File::create_new(path)
            .and_then(|mut f| f.write_all(Rules::starter().as_bytes()))
            .map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
        return Ok(Some(CommandResult {
            outcome: Outcome::Ok { engine: None },
            diagnostics: Vec::new(),
            truncated: false,
            objects: None,
            coverage: None,
            tests: None,
        }));
    }
    let rules = config::load(config_root, config, true, Rules::parse)?;
    if let Some(name) = rule {
        print!("{}", rules.definition(name)?);
        return Ok(None);
    }
    let mut model = match folder {
        Some(dir) if file.is_some() || dax.is_some() || stats.is_some() => Some(load(dir)?),
        Some(dir) => optional_model(dir)?,
        None => None,
    };
    if let (Some(load), Some(path)) = (&mut model, stats) {
        crate::model_file::attach_stats(&mut load.model, path)?;
    }
    if let (Some(model), Some(dir), None) = (&model, folder, file) {
        if bindings.is_some() {
            return Err("Lint parameters require query files.".into());
        }
        let mut stdin = String::new();
        return Ok(Some(rules.lint(
            model,
            dax_input(dax, &mut stdin)?,
            input_folder(dir),
        )));
    }
    let path = file.or(folder).ok_or(USAGE)?;
    let files = query_files(path)?;
    let model = model.unwrap_or_else(|| Load {
        model: Default::default(),
        diagnostics: vec![],
    });
    let mut result = rules.lint_files(&model, &files, input_folder(path));
    if let Some(bindings) = bindings {
        let errors = bindings.check_inputs(
            files
                .iter()
                .map(|(path, text)| (Some(path.as_str()), Dax::Query(text))),
        );
        for error in errors.into_iter().filter(|d| d.code != "missing-parameter") {
            result.diagnostics.push(error);
            result.outcome = Outcome::Refused {
                engine: None,
                reason: "Invalid query parameters.".into(),
            };
        }
    }
    Ok(Some(result))
}
