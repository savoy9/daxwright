//! Both commands discover the same file, but interpret only their own section.
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const CONFIG: &str = "daxlint.yaml";

pub fn input_folder(path: &Path) -> &Path {
    if !path.is_file() {
        path
    } else {
        path.parent().unwrap_or(Path::new(""))
    }
}

pub fn load<T>(
    folder: &Path,
    explicit: Option<&Path>,
    parents: bool,
    parse: fn(&str) -> Result<T, String>,
) -> Result<T, String> {
    let path = match explicit {
        Some(path) => path.to_owned(),
        None => match discover(folder, parents)? {
            Some(path) => path,
            None => return parse("rules: {}"),
        },
    };
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "Expected a regular configuration file: {}",
            path.display()
        ));
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn discover(folder: &Path, parents: bool) -> Result<Option<PathBuf>, String> {
    let folder = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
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
            return Ok(Some(path));
        }
        if dir == root {
            break;
        }
    }
    Ok(None)
}
