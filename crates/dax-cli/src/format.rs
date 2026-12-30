mod dax;

use crate::{config, git, read_dax, read_text, visit_files};
use dax::Formatter;
use dax_core::SourceKind;
use dax_format::FormatOptions;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::ExitCode,
};
use tempfile::NamedTempFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(rename = "rules")]
    _rules: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    format: Settings,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    line_width: Option<NonZeroUsize>,
    #[serde(default)]
    compact_parentheses: bool,
    #[serde(default)]
    leading_commas: bool,
}

fn settings(yaml: &str) -> Result<FormatOptions, String> {
    let Config { format, .. } = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
    Ok(FormatOptions {
        line_width: format
            .line_width
            .map_or(FormatOptions::default().line_width, NonZeroUsize::get),
        compact_parentheses: format.compact_parentheses,
        leading_commas: format.leading_commas,
    })
}

enum Input<'a> {
    Files(&'a Path),
    Text(SourceKind, &'a str),
}

enum Against<'a> {
    Git(&'a str),
    Folder(&'a Path),
}

pub fn command(args: &[String]) -> ExitCode {
    match run(args) {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => ExitCode::FAILURE,
        Err(reason) => {
            eprintln!("{reason}");
            ExitCode::from(2)
        }
    }
}

fn run(mut args: &[String]) -> Result<bool, String> {
    let (mut input, mut check, mut config, mut against) = (None, false, None, None);
    while let [flag, rest @ ..] = args {
        args = rest;
        match flag.as_str() {
            "--check" if !check => check = true,
            "-" if input.is_none() => input = Some(Input::Text(SourceKind::Query, "-")),
            path if !path.starts_with('-') && input.is_none() => {
                input = Some(Input::Files(Path::new(path)))
            }
            option => {
                let [value, tail @ ..] = rest else {
                    return Err(crate::USAGE.into());
                };
                args = tail;
                if value.starts_with("--") && !matches!(option, "--expression" | "--query") {
                    return Err(format!("Missing value for {option}."));
                }
                match option {
                    "--config" if config.is_none() => config = Some(Path::new(value)),
                    "--against" if against.is_none() => {
                        against = Some(Against::Folder(Path::new(value)))
                    }
                    "--git" if against.is_none() => against = Some(Against::Git(value)),
                    "--expression" if input.is_none() => {
                        input = Some(Input::Text(SourceKind::Expression, value))
                    }
                    "--query" if input.is_none() => {
                        input = Some(Input::Text(SourceKind::Query, value))
                    }
                    _ => return Err(crate::USAGE.into()),
                }
            }
        }
    }
    let input = input.ok_or(crate::USAGE)?;
    let root = match input {
        Input::Files(path) => config::input_folder(path),
        Input::Text(..) if against.is_some() => {
            return Err("Change selection requires a file or folder.".into());
        }
        Input::Text(..) => Path::new("."),
    };
    let formatter = Formatter::new(config::load(root, config, true, settings)?);
    match input {
        Input::Text(kind, value) => {
            let mut stdin = String::new();
            let name = if value == "-" { "stdin" } else { "DAX" };
            let text = read_dax(value, &mut stdin)?;
            let output = formatted(&formatter, text, kind).map_err(|e| format!("{name}:{e}"))?;
            if check {
                return Ok(needs_format(name, text, &output));
            }
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(output.as_bytes())
                .and_then(|_| stdout.flush())
                .map_err(|e| format!("stdout: {e}"))?;
            Ok(false)
        }
        Input::Files(path) => files(&formatter, path, root, against, check),
    }
}

fn formatted(formatter: &Formatter, text: &str, kind: SourceKind) -> Result<String, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut output = formatter.format(body, kind)?;
    if body.len() != text.len() {
        output.insert(0, '\u{feff}');
    }
    Ok(output)
}

fn needs_format(name: &str, text: &str, output: &str) -> bool {
    if text == output {
        return false;
    }
    eprintln!("{name}: needs formatting");
    true
}

fn files(
    formatter: &Formatter,
    path: &Path,
    root: &Path,
    against: Option<Against<'_>>,
    check: bool,
) -> Result<bool, String> {
    let mut paths = Vec::new();
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        if let Some(Against::Folder(old)) = against {
            let base = old
                .canonicalize()
                .map_err(|e| format!("{}: {e}", old.display()))?;
            let current = path
                .canonicalize()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if base != current && base.starts_with(current) {
                return Err(
                    "The earlier folder must not be inside the folder being formatted.".into(),
                );
            }
        }
        visit_files(path, "dax", &mut |p| {
            paths.push(p.to_owned());
            Ok(())
        })
        .map_err(|e| format!("{}: {e}", path.display()))?;
        if paths.is_empty() {
            return Err(format!("No .dax files in {}.", path.display()));
        }
    } else if meta.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dax"))
    {
        paths.push(path.to_owned());
    } else {
        return Err(format!(
            "Expected a regular .dax file or folder: {}",
            path.display()
        ));
    }
    let baseline = Baseline::load(root, &paths, against)?;
    let (mut dirty, mut failed) = (false, false);
    for file in paths {
        let relative = file.strip_prefix(root).unwrap();
        match process(formatter, &file, relative, &baseline, check) {
            Ok(changed) => dirty |= changed,
            Err(e) => {
                eprintln!("{}:{e}", file.display());
                failed = true;
            }
        }
    }
    if failed {
        return Err("Could not format all files.".into());
    }
    Ok(dirty)
}

enum Baseline<'a> {
    All,
    Git(HashMap<PathBuf, String>),
    Folder(&'a Path),
}

impl<'a> Baseline<'a> {
    fn load(root: &Path, paths: &[PathBuf], against: Option<Against<'a>>) -> Result<Self, String> {
        match against {
            None => Ok(Self::All),
            Some(Against::Folder(old)) if old.is_dir() => Ok(Self::Folder(old)),
            Some(Against::Folder(old)) => {
                Err(format!("Expected an earlier folder: {}", old.display()))
            }
            Some(Against::Git(rev)) => {
                let selected: HashSet<_> = paths
                    .iter()
                    .map(|p| p.strip_prefix(root).unwrap())
                    .collect();
                let mut previous = HashMap::new();
                let dir = if root.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    root
                };
                git::read_files(
                    dir,
                    rev,
                    |name, regular| Ok(regular && selected.contains(Path::new(name))),
                    |_, name, text| {
                        previous.insert(PathBuf::from(name), text);
                    },
                )?;
                Ok(Self::Git(previous))
            }
        }
    }

    fn unchanged(&self, relative: &Path, text: &str) -> Result<bool, String> {
        match self {
            Self::All => Ok(false),
            // A CRLF checkout can differ from a committed LF blob without edits.
            Self::Git(files) => Ok(files.get(relative).is_some_and(|old| {
                old == text || old.replace("\r\n", "\n") == text.replace("\r\n", "\n")
            })),
            Self::Folder(folder) => {
                let other = folder.join(relative);
                match read_text(&other) {
                    Ok(old) => Ok(old == text),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                    Err(e) => Err(format!("{}: {e}", other.display())),
                }
            }
        }
    }
}

fn process(
    formatter: &Formatter,
    file: &Path,
    relative: &Path,
    baseline: &Baseline,
    check: bool,
) -> Result<bool, String> {
    let text = read_text(file).map_err(|e| e.to_string())?;
    if baseline.unchanged(relative, &text)? {
        return Ok(false);
    }
    let output = formatted(formatter, &text, SourceKind::Query)?;
    if check {
        return Ok(needs_format(&file.display().to_string(), &text, &output));
    }
    if output != text {
        replace(file, &text, &output).map_err(|e| e.to_string())?;
    }
    Ok(false)
}

fn replace(path: &Path, original: &str, output: &str) -> io::Result<()> {
    let permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::other("File is read-only."));
    }
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(output.as_bytes())?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    if read_text(path)? != original {
        return Err(io::Error::other("File changed during formatting."));
    }
    temp.persist(path)?;
    Ok(())
}
