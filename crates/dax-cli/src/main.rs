use dax_contract::{CommandResult, Outcome};
use dax_live::Target;
use dax_model::{Load, load_tmdl};
use dax_semantics::{Input, check};
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

mod mcp;

const USAGE: &str = "Usage: daxwright check (<TMDL folder> | --desktop <port> | --service <workspace URL> <model>) [--expression <DAX|-> | --query <DAX|->]\n       daxwright mcp <TMDL folder>";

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
    let [command, source, args @ ..] = args else {
        return Err(USAGE.into());
    };
    if command != "check" {
        return Err(USAGE.into());
    }
    let (target, rest) = match (source.as_str(), args) {
        ("--desktop", [port, rest @ ..]) => {
            let port = port
                .parse::<std::num::NonZeroU16>()
                .map_err(|_| "Expected a Desktop port from 1 to 65535.")?;
            (Some(Target::Desktop(port.get())), rest)
        }
        ("--service", [workspace, model, rest @ ..])
            if !workspace.is_empty() && !model.is_empty() && !model.starts_with("--") =>
        {
            (Some(Target::Service { workspace, model }), rest)
        }
        (flag, _) if flag.starts_with("--") => return Err(USAGE.into()),
        _ => (None, args),
    };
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
    let (loaded, unavailable) = match target {
        None => (load(Path::new(source))?, Vec::new()),
        Some(target) => {
            let live = target.load()?;
            (
                Load {
                    model: live.model,
                    diagnostics: Vec::new(),
                },
                live.unavailable,
            )
        }
    };
    let mut result = check(&loaded, input);
    if !unavailable.is_empty() {
        let note = format!(
            "Unavailable at this compatibility level or edition: {}.",
            unavailable.join(", ")
        );
        match &mut result.outcome {
            Outcome::Ok { .. } => {
                result.outcome = Outcome::Degraded {
                    reason: note,
                    engine: None,
                }
            }
            Outcome::Degraded { reason, .. } | Outcome::Refused { reason } => {
                reason.push(' ');
                reason.push_str(&note);
            }
        }
    }
    Ok(result)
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
