use crate::{USAGE, dax_input, load};
use dax_contract::{CommandResult, Outcome};
use dax_lint::Rules;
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

pub fn command(args: &[String]) -> Result<Option<CommandResult>, String> {
    let [folder, options @ ..] = args else {
        return Err(USAGE.into());
    };
    let folder = Path::new(folder);
    if !folder.is_dir() {
        return Err(format!("Expected a TMDL folder: {}", folder.display()));
    }
    let mut args = options;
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
            "--rule" if rule.is_none() => rule = Some(value.as_str()),
            "--expression" | "--query" if dax.is_none() => dax = Some((flag.as_str(), value)),
            _ => return Err(USAGE.into()),
        }
        args = tail;
    }
    if (init && (rule.is_some() || dax.is_some())) || (rule.is_some() && dax.is_some()) {
        return Err(USAGE.into());
    }
    if init {
        let default = folder.join(CONFIG);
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
        None => discover(folder, true)?,
    };
    if let Some(name) = rule {
        print!("{}", rules.definition(name)?);
        return Ok(None);
    }
    let mut stdin = String::new();
    let input = dax_input(dax, &mut stdin)?;
    Ok(Some(rules.lint(&load(folder)?, input, folder)))
}
