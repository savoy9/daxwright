use dax_contract::{CommandResult, Outcome};
use dax_model::{Load, load_tmdl};
use dax_semantics::{Input, check};
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

mod mcp;

const USAGE: &str = "Usage: daxwright check <TMDL folder> [--expression <DAX|-> | --query <DAX|->]\n       daxwright mcp <TMDL folder>";

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [command, folder] = args.as_slice()
        && command == "mcp"
    {
        return match mcp::serve(Path::new(folder)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("MCP stdio: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let result = run(&args).unwrap_or_else(refused);
    println!("{}", serde_json::to_string(&result).unwrap());
    ExitCode::from(result.outcome.exit_code())
}

fn refused(reason: String) -> CommandResult {
    CommandResult {
        outcome: Outcome::Refused { reason },
        diagnostics: Vec::new(),
        truncated: false,
        objects: None,
    }
}

fn run(args: &[String]) -> Result<CommandResult, String> {
    let [command, folder, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    if command != "check" {
        return Err(USAGE.into());
    }
    let mut stdin = String::new();
    let input = match rest {
        [] => Input::Model,
        [flag, value] if flag == "--expression" || flag == "--query" => {
            let text = if value == "-" {
                io::stdin()
                    .read_to_string(&mut stdin)
                    .map_err(|e| format!("stdin: {e}"))?;
                &stdin
            } else {
                value
            };
            if flag == "--query" {
                Input::Query(text)
            } else {
                Input::Expression(text)
            }
        }
        _ => return Err(USAGE.into()),
    };
    Ok(check(&load(Path::new(folder))?, input))
}

fn load(folder: &Path) -> Result<Load, String> {
    let mut files = Vec::new();
    read_folder(folder, &mut files)
        .map_err(|e| format!("Cannot load {}: {e}", folder.display()))?;
    if files.is_empty() {
        return Err(format!("No TMDL files in {}.", folder.display()));
    }
    Ok(load_tmdl(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    ))
}

fn read_folder(folder: &Path, files: &mut Vec<(String, String)>) -> io::Result<()> {
    let mut entries = fs::read_dir(folder)?
        .map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(io::Error::other(format!(
                    "Unexpected link: {}",
                    entry.path().display()
                )));
            }
            Ok((kind.is_dir(), entry.path()))
        })
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    for (directory, path) in entries {
        if directory {
            read_folder(&path, files)?;
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tmdl"))
        {
            let name = path
                .to_str()
                .ok_or_else(|| io::Error::other("Non-UTF-8 TMDL path"))?;
            let metadata = path.metadata()?;
            if !metadata.is_file() || metadata.len() > u32::MAX.into() {
                return Err(io::Error::other(format!(
                    "Expected a regular TMDL file under 4 GiB: {name}"
                )));
            }
            let text = fs::read_to_string(&path)
                .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
            files.push((name.into(), text));
        }
    }
    Ok(())
}
