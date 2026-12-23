use dax_contract::{CommandResult, Outcome};
use dax_live::{DEFAULT_BUDGET, Dax, Target};
use dax_model::{Load, load_tmdl};
use dax_semantics::{Input, check};
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

mod mcp;

const USAGE: &str = "Usage: daxwright check (<TMDL folder> | --desktop <port> | --service <workspace URL> <model>) [--expression <DAX|-> | --query <DAX|->]\n       daxwright run (--desktop <port> | --service <workspace URL> <model>) (--expression <DAX|-> | --query <DAX|->) [--edits <TMDL folder>] [--max-rows <rows>] [--timeout-ms <ms>]\n       daxwright equiv (--desktop <port> | --service <workspace URL> <model>) <left> (<right> | --edits <TMDL folder>) [--column <column>]... [--filter <filter>]... [--query <DAX|->] [--tolerance <absolute>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]\n       daxwright probe (--desktop <port> | --service <workspace URL> <model>) --query <DAX|-> --cell <JSON> --node <list|JSON path> [--edits <TMDL folder>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]\n       daxwright mcp <TMDL folder>";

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
    let result = run(&args).unwrap_or_else(|reason| {
        let mut result = refused(reason.clone());
        if args.first().is_some_and(|s| s == "probe") {
            result.diagnostics.push(dax_contract::Diagnostic {
                code: "probe-input".into(),
                message: reason,
                severity: dax_contract::Severity::Error,
                span: dax_contract::SourceSpan {
                    source: dax_contract::Source::Dax,
                    start: 0,
                    end: 0,
                },
                fix: None,
            });
        }
        result
    });
    println!("{}", serde_json::to_string(&result).unwrap());
    ExitCode::from(result.outcome.exit_code())
}

fn refused(reason: String) -> CommandResult {
    CommandResult {
        outcome: Outcome::Refused {
            reason,
            engine: None,
        },
        diagnostics: Vec::new(),
        truncated: false,
        objects: None,
    }
}

fn run(args: &[String]) -> Result<CommandResult, String> {
    let [command, source, args @ ..] = args else {
        return Err(USAGE.into());
    };
    if !matches!(command.as_str(), "check" | "run" | "equiv" | "probe") {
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
    let (expressions, rest) = if command == "equiv" {
        match rest {
            [a, b, rest @ ..] if !a.starts_with("--") && !b.starts_with("--") => {
                (Some((a, Some(b))), rest)
            }
            [a, rest @ ..] if !a.starts_with("--") => (Some((a, None)), rest),
            _ => return Err(USAGE.into()),
        }
    } else {
        (None, rest)
    };
    let mut columns = Vec::new();
    let mut filters = Vec::new();
    let mut tolerance = None;
    let mut queries = None;
    let mut dax = None;
    let mut folder = None;
    let mut rows = None;
    let mut timeout = None;
    let mut cell = None;
    let mut node = None;
    let mut rest = rest;
    while let [flag, value, tail @ ..] = rest {
        let positive = || {
            value
                .parse::<std::num::NonZeroU32>()
                .map(|n| n.get())
                .map_err(|_| format!("Expected a positive integer for {flag}."))
        };
        match flag.as_str() {
            "--cell" if command == "probe" && cell.is_none() => cell = Some(value),
            "--node" if command == "probe" && node.is_none() => node = Some(value.as_str()),
            "--expression" if matches!(command.as_str(), "check" | "run") && dax.is_none() => {
                dax = Some((flag, value))
            }
            "--query" if dax.is_none() => dax = Some((flag, value)),
            "--edits" if command != "check" && folder.is_none() => folder = Some(Path::new(value)),
            "--max-rows" if command != "check" && rows.is_none() => rows = Some(positive()?),
            "--timeout-ms" if command != "check" && timeout.is_none() => {
                timeout = Some(positive()?)
            }
            "--max-queries"
                if matches!(command.as_str(), "equiv" | "probe") && queries.is_none() =>
            {
                queries = Some(positive()?)
            }
            "--column" if command == "equiv" => columns.push(value.as_str()),
            "--filter" if command == "equiv" => filters.push(value.as_str()),
            "--tolerance" if command == "equiv" && tolerance.is_none() => {
                tolerance = Some(value.parse().map_err(|_| "Expected a numeric tolerance.")?);
            }
            _ => return Err(USAGE.into()),
        }
        rest = tail;
    }
    if !rest.is_empty() || (command == "run" && (target.is_none() || dax.is_none())) {
        return Err(USAGE.into());
    }
    let mut stdin = String::new();
    let input = if let Some((flag, value)) = dax {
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
    } else {
        Input::Model
    };
    if command == "probe" {
        let Input::Query(query) = input else {
            return Err(USAGE.into());
        };
        let cell = serde_json::from_str(cell.ok_or(USAGE)?)
            .map_err(|_| "Expected a Cell JSON object with resultSet, row and column.")?;
        let path: Option<Vec<dax_contract::NodeId>> = match node.ok_or(USAGE)? {
            "list" => None,
            text => Some(
                serde_json::from_str(text)
                    .map_err(|_| "Expected list or a JSON array of node IDs.")?,
            ),
        };
        let defaults = dax_debug::DEFAULT_BUDGET;
        let budget = dax_contract::Budget {
            queries: queries.unwrap_or(defaults.queries),
            rows: rows.unwrap_or(defaults.rows),
            time_ms: timeout.unwrap_or(defaults.time_ms),
        };
        return Ok(dax_debug::probe(
            target.ok_or(USAGE)?,
            query,
            &cell,
            path.as_deref(),
            folder.map(load).transpose()?.as_ref(),
            budget,
        ));
    }
    if let Some((left, right)) = expressions {
        let target = target.ok_or(USAGE)?;
        let loaded;
        let candidate = match (right, folder) {
            (Some(text), None) => dax_test::Candidate::Expression(text),
            (None, Some(path)) => {
                loaded = load(path)?;
                dax_test::Candidate::Edits(&loaded)
            }
            _ => return Err(USAGE.into()),
        };
        let request = dax_test::Request {
            left,
            candidate,
            columns,
            filters,
            query: if let Input::Query(text) = input {
                Some(text)
            } else {
                None
            },
            tolerance: tolerance.unwrap_or(dax_test::DEFAULT_TOLERANCE),
        };
        let defaults = dax_test::DEFAULT_BUDGET;
        let budget = dax_contract::Budget {
            queries: queries.unwrap_or(defaults.queries),
            rows: rows.unwrap_or(defaults.rows),
            time_ms: timeout.unwrap_or(defaults.time_ms),
        };
        return Ok(dax_test::equiv(target, &request, budget));
    }
    if command == "run" {
        let input = match input {
            Input::Query(text) => Dax::Query(text),
            Input::Expression(text) => Dax::Expression(text),
            Input::Model => return Err(USAGE.into()),
        };
        let budget = dax_contract::Budget {
            rows: rows.unwrap_or(DEFAULT_BUDGET.rows),
            time_ms: timeout.unwrap_or(DEFAULT_BUDGET.time_ms),
            ..DEFAULT_BUDGET
        };
        return Ok(dax_live::run(
            target.unwrap(),
            input,
            folder.map(load).transpose()?.as_ref(),
            budget,
        ));
    }
    let (loaded, unavailable) = match target {
        None => (load(Path::new(source))?, Vec::new()),
        Some(target) => {
            let live = target.load()?;
            (
                Load {
                    model: live.model,
                    diagnostics: Vec::new(),
                    unprojected: Vec::new(),
                },
                live.unavailable,
            )
        }
    };
    let mut result = check(&loaded, input);
    if let Some(note) = dax_live::availability_note(&unavailable) {
        match &mut result.outcome {
            Outcome::Ok { .. } => {
                result.outcome = Outcome::Degraded {
                    reason: note,
                    engine: None,
                }
            }
            Outcome::Degraded { reason, .. } | Outcome::Refused { reason, .. } => {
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
