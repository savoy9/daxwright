use crate::{USAGE, dax_input, load, optional_model, parameters, query_files};
use dax_contract::{CommandResult, Outcome};
use dax_lint::Rules;
use dax_live::Dax;
use dax_model::Load;
use dax_semantics::Input;
use std::{fs, io::Write, path::Path};

const CONFIG: &str = "daxlint.yaml";

fn read(path: &Path) -> Result<Rules, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "Expected a regular configuration file: {}",
            path.display()
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Rules::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn discover(folder: &Path, parents: bool) -> Result<Rules, String> {
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut root = folder.as_path();
    if parents {
        for dir in folder.ancestors() {
            if dir.join(".git").try_exists().map_err(|e| e.to_string())? {
                root = dir;
                break;
            }
        }
    }
    for dir in folder.ancestors() {
        let path = dir.join(CONFIG);
        if path
            .try_exists()
            .map_err(|e| format!("{}: {e}", path.display()))?
        {
            return read(&path);
        }
        if dir == root {
            break;
        }
    }
    Rules::parse("rules: {}")
}

pub fn offline(folder: &Path, input: Input<'_>) -> Result<CommandResult, String> {
    let model = load(folder)?;
    Ok(discover(folder, false)?.lint(&model, input, folder))
}

fn input_folder(path: &Path) -> &Path {
    if !path.is_file() {
        path
    } else {
        path.parent().unwrap_or(Path::new(""))
    }
}

pub fn command(args: &[String]) -> Result<Option<CommandResult>, String> {
    let (folder, mut file, mut args) = match args {
        [path, rest @ ..] if !path.starts_with("--") => {
            let path = Path::new(path);
            if path.is_dir() {
                (Some(path), None, rest)
            } else {
                (None, Some(path), rest)
            }
        }
        _ => (None, None, args),
    };
    let mut bindings = None;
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
    let config_root = folder.or_else(|| file.map(input_folder)).ok_or(USAGE)?;
    if init {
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
            tests: None,
        }));
    }
    let rules = match config {
        Some(path) => read(path)?,
        None if config_root.as_os_str().is_empty() => discover(Path::new("."), true)?,
        None => discover(config_root, true)?,
    };
    if let Some(name) = rule {
        print!("{}", rules.definition(name)?);
        return Ok(None);
    }
    let model = match folder {
        Some(dir) if file.is_some() || dax.is_some() => Some(load(dir)?),
        Some(dir) => optional_model(dir)?,
        None => None,
    };
    if let (Some(model), Some(dir), None) = (&model, folder, file) {
        if bindings.is_some() {
            return Err("Lint parameters require query files.".into());
        }
        let mut stdin = String::new();
        return Ok(Some(rules.lint(model, dax_input(dax, &mut stdin)?, dir)));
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
