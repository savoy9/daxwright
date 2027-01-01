use dax_contract::{CommandResult, ObjectKind, Outcome};
use dax_live::{Dax, Parameters, Target};
use dax_model::{Load, load_tmdl};
use dax_semantics::Input;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

mod config;
mod findings;
mod format;
mod generate;
mod git;
mod impact;
mod library;
mod lint;
mod live;
mod lsp;
mod matching;
mod mcp;
mod model_file;
mod profile;
mod project;
mod rename;
mod schema;
mod search;
mod shape;
mod test;
use live::{Check, Limits, Operation};

const USAGE: &str = "Usage: daxwright check <TMDL folder|model.bim|model.vpax> [--expression <DAX|-> | --query <DAX|-> | --file <query.dax|folder>] [--parameters <JSON>] [--strict]
       daxwright check <schema.json> (--query <DAX|-> | --file <query.dax|folder>) [--parameters <JSON>] [--strict]
       daxwright check --project [--strict]
       daxwright check (--desktop <port> | --service <workspace URL> <model>) [--expression <DAX|-> | --query <DAX|-> | --file <query.dax|folder>] [--parameters <JSON>] [--strict] [--timeout-ms <ms>]
       daxwright schema (--desktop <port> | --service <workspace URL> <model>) --case-sensitive <true|false> --output <schema.json> [--check] [--timeout-ms <ms>]
       daxwright lint <folder|model.bim|model.vpax|query.dax> [--config <file>] [--rule <name> | --init]
       daxwright lint <TMDL folder> [--stats <file.vpax>] [--config <file>] [--expression <DAX|-> | --query <DAX|->]
       daxwright lint [<TMDL folder> [--stats <file.vpax>]] --file <query.dax|folder> [--config <file>] [--parameters <JSON>]
       daxwright lint <folder|query.dax> --fix [--stats <file.vpax>] [--rule <name>] [--config <file>] [--write]
       daxwright lint [<TMDL folder> [--stats <file.vpax>]] --file <query.dax|folder> --fix [--rule <name>] [--config <file>] [--parameters <JSON>] [--write]
       daxwright format <query.dax|file.tmdl|folder> [--git <revision> | --against <folder>] [--check] [--config <file>]
       daxwright format (- | --expression <DAX|-> | --query <DAX|->) [--check] [--config <file>]
       daxwright lookup <TMDL folder|model.bim|model.vpax> [--kind table|column|measure] [--table <name>] [--name <substring|reference>] [--offset <count>]
       daxwright impact <TMDL folder|model.bim|model.vpax> (<object> | --against <older model> | --git <revision>) [--stats <file.vpax>] [--max-growth-bytes <N>] [--reports <folder>]... [--queries <folder> [--against-queries <older folder>]]... [--suite <suite.json>]... [--format json|summary]
       daxwright rename <TMDL folder> <object> <new name> [--queries <folder>]... [--suite <suite.json>]... [--write]
       daxwright generate <TMDL folder> --output <stage> [--write | --check]
       daxwright library status <TMDL folder>... [--check-updates]
       daxwright library install|update <TMDL folder> <source|daxlib:id@version> [--git <revision>] [--daxlib <main|commit>] [--with <id>]... [--queries <folder>]... [--suite <suite.json> --fixtures <fixtures.json>]... [--semantics import|directlake] [--max-queries <n>] [--write]
       daxwright match <file|->... [--against <file|->...] [--format json|text]
       daxwright run (--desktop <port> | --service <workspace URL> <model>) (--expression <DAX|-> | --query <DAX|-> | --file <query.dax>) [--parameters <JSON>] [--edits <TMDL folder>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright test <suite.json> [--project] [--model <TMDL folder> [--edits <candidate>] | --model <recipe.json> | --edits <TMDL folder>] [--check | --record <new file> | --snapshot <file>] [--fixtures <file>] [--config <file>] [--target local|hosted|duckdb | --desktop <port> | --service <workspace URL> <model>] [--semantics import|directlake] [--case <id>]... [--clear-cache] [--format json|summary|junit] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>] [--next <local test arguments> ...]
       daxwright mutate <TMDL folder> --measure <name> --suite <file> --fixtures <file> --target duckdb|local|hosted [--config <file>] [--semantics import|directlake] [--max-mutations <count>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright counterexample <TMDL folder> <left> (<right> | --additive-over <column>) [--seed <n>] [--datasets <n>] [--column <column>]... [--tolerance <absolute>] [--confirm local|hosted [--workspace <URL>]] [--expect left|right] [--write <new folder>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright equiv (--desktop <port> | --service <workspace URL> <model>) <left> (<right> | --edits <TMDL folder>) [--column <column>]... [--filter <filter>]... [--query <DAX|->] [--tolerance <absolute>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright equiv (--desktop <port> | --service <workspace URL> <model>) (--query <DAX|-> | --file <query.dax>) (--compare <DAX|-> | --compare-file <query.dax>) [--parameters <JSON>]... [--column <output key>]... [--filter <filter>]... [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright probe (--desktop <port> | --service <workspace URL> <model>) (--query <DAX|-> | --file <query.dax>) [--parameters <JSON>] --cell <JSON> --node <list|JSON path> [--edits <TMDL folder>] [--row-limit <1..1000>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright explain (--desktop <port> | --service <workspace URL> <model>) (--query <DAX|-> | --file <query.dax>) [--parameters <JSON>] --cell <JSON> [--node <JSON path>] [--edits <TMDL folder>] [--row-limit <1..1000>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright diverge (--desktop <port> | --service <workspace URL> <model>) <left> (<right> | --edits <TMDL folder>) [--column <column>]... [--filter <filter>]... [--query <template|->] [--cell <JSON>] [--row-limit <1..1000>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright why_blank (--desktop <port> | --service <workspace URL> <model>) (--query <DAX|-> | --file <query.dax>) [--parameters <JSON>] --cell <JSON> [--node <JSON path>] [--edits <TMDL folder>] [--row-limit <1..1000>] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright profile (--desktop <port> | --service <workspace URL> <model>) (--query <DAX|-> | --file <query.dax>) [--parameters <JSON>] [--rank | --compare <DAX|-> | --compare-file <query.dax> | --without <alias|[measure]> | --equiv <left> [right]] [--edits <TMDL folder>] [--runs <count>] [--clear-cache] [--details] [--max-queries <count>] [--max-rows <rows>] [--timeout-ms <ms>]
       daxwright cleanup (--desktop <port> | --service <workspace URL> <model>) [--id <trace ID>] [--timeout-ms <ms>]
       daxwright cleanup --fixture <run ID>
       daxwright fixture generate <model.vpax> [--scale <fraction>] [--seed <n>] [--write <new recipe.json>]
       daxwright fixture deploy <recipe.json> --workspace <workspace URL> [--rebuild]
       daxwright fixture list --workspace <workspace URL>
       daxwright fixture remove <key> --workspace <workspace URL>
       daxwright mcp [folder] [--root <app folder>]
       daxwright mcp --offline <TMDL folder|model.bim|model.vpax|schema.json> [--root <app folder>]
       daxwright lsp <TMDL folder> [--queries <folder>]
       daxwright lsp --project
       daxwright --version";

const MATCH: &str =
    "Group Performance Analyzer exports (.json) or saved DAX queries by shape offline.
Compare captures with --against, even across models. Matches concern text, not results.
Delta is right minus left median in ms. Use stdin (-) once. Default format: json.";
const PROFILE: &str = "Profile defaults to 5 warm runs after one discarded warm-up per version.
--details includes storage queries and top physical plan operators. Treat as business data.
--clear-cache makes each run cold: drops cached results for EVERYONE using the model,
not columns already in memory. Traces may need more permissions than queries.
Profile and cleanup do not support View As (--role or --as-user).
--equiv uses a [__equiv] placeholder and an output named value.";
const CLEANUP: &str =
    "Cleanup only removes inactive, locally owned traces or a verified temporary fixture model.";
const FIXTURE: &str =
    "Fixture generate previews a source-free recipe offline. Fill in missing facts before deploying.
Fixture deploy keeps a synthetic Import model. --rebuild deletes a stale owned model first.";
const VIEW_AS: &str = "For query execution, append [--role <name>]... [--as-user <UPN>].
Desktop requires at least one role with --as-user.";

fn help(args: &[String]) -> bool {
    let [args @ .., flag] = args else {
        return false;
    };
    if !matches!(flag.as_str(), "--help" | "-h") {
        return false;
    }
    if args.is_empty() {
        println!("{USAGE}\n\n{MATCH}\n\n{PROFILE}\n{CLEANUP}\n{FIXTURE}\n\n{VIEW_AS}");
        return true;
    }
    let [command] = args else { return false };
    let mut forms = USAGE
        .trim_start_matches("Usage: ")
        .lines()
        .map(str::trim_start)
        .filter(|line| {
            line.split_whitespace().nth(1) == Some(command) && !command.starts_with('-')
        });
    let Some(first) = forms.next() else {
        return false;
    };
    println!("Usage: {first}");
    for form in forms {
        println!("       {form}");
    }
    if matches!(command.as_str(), "check" | "lint") {
        println!("\nFor findings: --format json|summary|sarif|azure (default: json).");
    }
    match command.as_str() {
        "check" => println!(
            "\n--strict ignores daxwright.external.json and rejects every unknown function when model functions are available. --project checks the nearest dax-interact.config.json with a saved schema per query. With a saved schema, --strict passes only when representable names are verified. Model functions and possible calendars are reported but not checked."
        ),
        "schema" => println!(
            "\nSave visible names and types for offline query checks. Confirm case sensitivity with the model owner. --check compares without writing. Review names before committing."
        ),
        "lint" => println!(
            "\nOffline conventions, not validity. --init creates daxlint.yaml; --rule prints the effective YAML definition. --fix previews checked edits in JSON; --rule limits edits and --write applies them."
        ),
        "match" => println!("\n{MATCH}"),
        "lsp" => println!(
            "\nOffline language server over stdio. Use a single model and optional query folder, or launch from a dax-interact project with saved schemas."
        ),
        "format" => println!(
            "\nFormat .dax queries in place, or read a query from stdin (-) and write to stdout. --check reports differences without writing. Settings come from daxlint.yaml."
        ),
        "impact" => println!(
            "\nOffline references to [Measure], Table[Column], a table, function or relationship. Use a kind: prefix for ambiguous names. Repeat --suite for suggested test cases. Repeat --queries for .dax folders. --git compares model and query files at the revision. With --against, follow each --queries with --against-queries to compare an older query folder, or omit it to compare the same queries against both models. Default: full JSON. Use --format summary for a short Markdown review."
        ),
        "rename" => println!(
            "\nPreview an offline rename of [Measure], Table[Column], table:Name or function:Name. Supply the new name without quotes or brackets. --write applies the checked edits. Suites are searched, not edited."
        ),
        "library" => println!(
            "\nPreview functions from daxlib:id@version or private functions and measure templates from a folder or Git. --daxlib opts into fetching private libraries' public dependencies. Runs private and model tests/suite.json with tests/fixtures.json on DuckDB. --write applies checked changes to files only."
        ),
        "generate" => println!(
            "\nPreview a standalone definition with measure families. Choose a separate, dedicated output folder. --write stages the files; --check refuses stale output without writing."
        ),
        "profile" => println!("\n{PROFILE}"),
        "cleanup" => println!("\n{CLEANUP}"),
        "fixture" => println!("\n{FIXTURE}"),
        "mutate" => println!(
            "\nRun fixture assertions first. Try up to 32 independent changes and compare survivors in sampled contexts. Exit 1 for demonstrated gaps or incomplete runs, 2 if the baseline or fixture cannot be verified."
        ),
        "counterexample" => println!(
            "\nSearch 256 small synthetic datasets on DuckDB (seed 1). Only --confirm opens a disposable Desktop model or writes a temporary hosted model. Nothing found is not proof. Choose the correct side with --expect before saving a rewrite test; the other side should fail until fixed."
        ),
        "test" => println!(
            "\n--project uses scalar defaults and expected output columns from the nearest dax-interact.config.json for queryFile cases.\n{VIEW_AS}"
        ),
        "run" | "equiv" | "probe" | "explain" | "diverge" | "why_blank" => {
            println!("\n{VIEW_AS}");
        }
        _ => {}
    }
    true
}

fn main() -> ExitCode {
    let Ok(args) = env::args_os()
        .skip(1)
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>()
    else {
        let result = refused("Expected UTF-8 command arguments.".into());
        println!("{}", serde_json::to_string(&result).unwrap());
        return ExitCode::from(result.outcome.exit_code());
    };
    if help(&args) {
        return ExitCode::SUCCESS;
    }
    if matches!(args.as_slice(), [flag] if flag == "--version" || flag == "-V") {
        println!("daxwright {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if matches!(
        args.first().map(String::as_str),
        Some("profile" | "cleanup")
    ) {
        std::panic::set_hook(Box::new(|_| {
            eprintln!("Internal error. Check ownership records before retrying cleanup.")
        }));
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "lsp"
    {
        return match lsp::serve(rest) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("Language server: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "format"
    {
        return format::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "impact"
    {
        return impact::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "generate"
    {
        return generate::command(rest);
    }
    if let [command, action, rest @ ..] = args.as_slice()
        && command == "fixture"
        && action == "generate"
    {
        return shape::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "library"
    {
        return library::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "rename"
    {
        return rename::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "match"
    {
        return matching::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "test"
    {
        return test::command(rest);
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "counterexample"
    {
        return match search::command(rest) {
            Ok(report) => {
                println!("{}", serde_json::to_string(&report).unwrap());
                report.result.outcome.exit_code().into()
            }
            Err(reason) => {
                println!("{}", serde_json::to_string(&refused(reason)).unwrap());
                ExitCode::from(2)
            }
        };
    }
    if let [command, rest @ ..] = args.as_slice()
        && command == "mutate"
    {
        return match test::mutate(rest) {
            Ok(report) => {
                println!("{}", serde_json::to_string(&report).unwrap());
                report.result.outcome.exit_code().into()
            }
            Err(reason) => {
                println!("{}", serde_json::to_string(&refused(reason)).unwrap());
                ExitCode::from(2)
            }
        };
    }
    if args == ["--mcp-impact-worker"] {
        return mcp::worker();
    }
    if let [command, options @ ..] = args.as_slice()
        && command == "mcp"
    {
        let (options, root) = match options {
            [rest @ .., flag, root] if flag == "--root" && !root.starts_with("--") => {
                (rest, Some(Path::new(root)))
            }
            _ => (options, None),
        };
        let (folder, offline) = match options {
            [] => (None, false),
            [folder] if !folder.starts_with("--") => (Some(Path::new(folder)), false),
            [flag, folder] if flag == "--offline" && !folder.starts_with("--") => {
                (Some(Path::new(folder)), true)
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        };
        // A panic payload could contain private DAX or engine data.
        std::panic::set_hook(Box::new(|_| eprintln!("MCP internal error.")));
        return match mcp::serve(folder, offline, root) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("MCP stdio: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let mut args = args;
    let format = match findings::Format::take(&mut args) {
        Ok(format) => format,
        Err(reason) => {
            findings::Format::Json.print(&refused(reason));
            return ExitCode::from(2);
        }
    };
    let result = if let [command, rest @ ..] = args.as_slice()
        && command == "lint"
    {
        match lint::command(rest, &format) {
            Ok(code) => return code,
            Err(reason) => refused(reason),
        }
    } else {
        run(&args).unwrap_or_else(|reason| input_error(args.first().map(String::as_str), reason))
    };
    if matches!(args.first().map(String::as_str), Some("check" | "lint")) {
        format.print(&result);
    } else {
        println!("{}", serde_json::to_string(&result).unwrap());
    }
    ExitCode::from(result.outcome.exit_code())
}

fn input_error(command: Option<&str>, reason: String) -> CommandResult {
    let mut result = refused(reason.clone());
    if let Some(command @ ("probe" | "explain" | "diverge" | "why_blank")) = command {
        result.diagnostics.push(dax_contract::Diagnostic {
            code: format!("{command}-input"),
            message: reason,
            severity: dax_contract::Severity::Error,
            span: dax_contract::SourceSpan {
                source: dax_contract::Source::Dax,
                start: 0,
                end: 0,
            },
            location: None,
            fix: None,
        });
    }
    result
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
        coverage: None,
        tests: None,
    }
}

fn parameters(value: &str) -> Result<Parameters, String> {
    serde_json::from_str(value).map_err(|e| format!("Invalid --parameters: {e}"))
}

fn dax_input<'a>(
    dax: Option<(&str, &'a String)>,
    stdin: &'a mut String,
) -> Result<Input<'a>, String> {
    let Some((flag, value)) = dax else {
        return Ok(Input::Model);
    };
    let text = read_dax(value, stdin)?;
    Ok(if flag == "--query" {
        Input::Query(text)
    } else {
        Input::Expression(text)
    })
}

fn read_dax<'a>(value: &'a str, stdin: &'a mut String) -> Result<&'a str, String> {
    if value == "-" {
        io::stdin()
            .read_to_string(stdin)
            .map_err(|e| format!("stdin: {e}"))?;
        Ok(stdin.as_str())
    } else {
        Ok(value)
    }
}

fn run(args: &[String]) -> Result<CommandResult, String> {
    let [command, source, args @ ..] = args else {
        return Err(USAGE.into());
    };
    if command == "check" && source == "--project" {
        return match args {
            [] => schema::project(false),
            [flag] if flag == "--strict" => schema::project(true),
            _ => Err(USAGE.into()),
        };
    }
    if command == "lookup" && !source.starts_with("--") {
        let (mut kind, mut table, mut name, mut offset) = (None, None, None, None);
        for pair in args.chunks(2) {
            let [flag, value] = pair else {
                return Err(USAGE.into());
            };
            if value.starts_with("--") {
                return Err(format!("Missing value for {flag}."));
            }
            match flag.as_str() {
                "--kind" if kind.is_none() => {
                    kind = Some(match value.as_str() {
                        "table" => ObjectKind::Table,
                        "column" => ObjectKind::Column,
                        "measure" => ObjectKind::Measure,
                        _ => return Err("Expected --kind table, column or measure.".into()),
                    })
                }
                "--table" if table.is_none() => table = Some(value.as_str()),
                "--name" if name.is_none() => name = Some(value.as_str()),
                "--offset" if offset.is_none() => {
                    offset = Some(
                        value
                            .parse()
                            .map_err(|_| "Expected a nonnegative offset.")?,
                    )
                }
                _ => return Err(USAGE.into()),
            }
        }
        return Ok(dax_semantics::lookup_model(
            &load(Path::new(source))?,
            kind,
            table,
            name,
            offset.unwrap_or(0),
        ));
    }
    if command == "fixture" {
        let (action, argument, flag, workspace) = match (source.as_str(), args) {
            ("list", [flag, workspace]) => ("list", "-", flag, workspace),
            ("remove" | "deploy", [arg, flag, workspace]) => {
                (source.as_str(), arg.as_str(), flag, workspace)
            }
            ("deploy", [arg, flag, workspace, rebuild]) if rebuild == "--rebuild" => {
                ("rebuild", arg.as_str(), flag, workspace)
            }
            _ => return Err(USAGE.into()),
        };
        if flag != "--workspace" || workspace.starts_with("--") || argument.starts_with("--") {
            return Err(USAGE.into());
        }
        return dax_test::suite::kept(action, workspace, argument);
    }
    if command == "cleanup"
        && source == "--fixture"
        && let [id] = args
    {
        return profile::cleanup_fixture(id);
    }
    let debug = matches!(
        command.as_str(),
        "probe" | "explain" | "diverge" | "why_blank"
    );
    let paired = matches!(command.as_str(), "equiv" | "diverge");
    if !debug
        && !matches!(
            command.as_str(),
            "check" | "schema" | "run" | "equiv" | "profile" | "cleanup"
        )
    {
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
    if command == "schema" {
        return schema::command(target.ok_or(USAGE)?, rest);
    }
    if matches!(command.as_str(), "profile" | "cleanup") {
        return profile::run(command, target.ok_or(USAGE)?, rest);
    }
    let mut expressions = None;
    let mut other = None;
    let mut parameter_sets = Vec::new();
    let mut columns = Vec::new();
    let mut filters = Vec::new();
    let mut tolerance = None;
    let mut queries = None;
    let mut dax = None;
    let mut file = None;
    let mut bindings = None;
    let mut folder = None;
    let mut rows = None;
    let mut row_limit = None;
    let mut timeout = None;
    let mut cell = None;
    let mut node = None;
    let mut roles = Vec::new();
    let mut user = None;
    let mut strict = false;
    let mut rest = rest;
    while let [flag, tail @ ..] = rest {
        if flag == "--strict" && command == "check" && !strict {
            strict = true;
            rest = tail;
            continue;
        }
        let expression = |s: &str| !s.starts_with("--") || s.contains(['\r', '\n']);
        if paired && expressions.is_none() && expression(flag) {
            let (right, tail) = match tail {
                [b, tail @ ..] if expression(b) => (Some(b), tail),
                _ => (None, tail),
            };
            expressions = Some((flag, right));
            rest = tail;
            continue;
        }
        let [value, tail @ ..] = tail else {
            return Err(USAGE.into());
        };
        let positive = || {
            value
                .parse::<std::num::NonZeroU32>()
                .map(|n| n.get())
                .map_err(|_| format!("Expected a positive integer for {flag}."))
        };
        match flag.as_str() {
            "--role" if command != "check" && !value.starts_with("--") => roles.push(value.clone()),
            "--as-user" if command != "check" && user.is_none() && !value.starts_with("--") => {
                user = Some(value.clone())
            }
            _ if command == "diverge" && expressions.is_none() => return Err(USAGE.into()),
            "--compare" | "--compare-file" if command == "equiv" && other.is_none() => {
                other = Some((flag.as_str(), value));
            }
            "--parameters" if command == "equiv" => parameter_sets.push(parameters(value)?),
            "--cell" if debug && cell.is_none() => cell = Some(value),
            "--node"
                if matches!(command.as_str(), "probe" | "explain" | "why_blank")
                    && node.is_none() =>
            {
                node = Some(value.as_str())
            }
            "--row-limit" if debug && row_limit.is_none() => {
                row_limit = Some(positive()?);
            }
            "--expression" if matches!(command.as_str(), "check" | "run") && dax.is_none() => {
                dax = Some((flag, value))
            }
            "--query" if dax.is_none() => dax = Some((flag, value)),
            "--file" if command != "diverge" && file.is_none() => file = Some(Path::new(value)),
            "--parameters" if !paired && bindings.is_none() => bindings = Some(parameters(value)?),
            "--edits" if command != "check" && folder.is_none() => folder = Some(Path::new(value)),
            "--max-rows" if command != "check" && rows.is_none() => rows = Some(positive()?),
            "--timeout-ms" if target.is_some() && timeout.is_none() => timeout = Some(positive()?),
            "--max-queries" if (debug || command == "equiv") && queries.is_none() => {
                queries = Some(positive()?)
            }
            "--column" if paired => columns.push(value.as_str()),
            "--filter" if paired => filters.push(value.as_str()),
            "--tolerance" if command == "equiv" && tolerance.is_none() => {
                tolerance = Some(value.parse().map_err(|_| "Expected a numeric tolerance.")?);
            }
            _ => return Err(USAGE.into()),
        }
        rest = tail;
    }
    if (paired && expressions.is_none() && other.is_none())
        || (expressions.is_some()
            && (other.is_some() || file.is_some() || !parameter_sets.is_empty()))
        || (other.is_some() && (folder.is_some() || tolerance.is_some()))
        || (command == "run" && (target.is_none() || (dax.is_none() && file.is_none())))
        || (file.is_some() && dax.is_some())
    {
        return Err(USAGE.into());
    }
    if matches!(other, Some(("--compare", v)) if v == "-") && dax.is_some_and(|(_, v)| v == "-") {
        return Err("Use stdin for only one query.".into());
    }
    let mut stdin = String::new();
    let files;
    let input = match file {
        Some(path) if command != "check" => {
            stdin = read_query(path)?;
            Input::Query(&stdin)
        }
        _ => dax_input(dax.map(|(flag, value)| (flag.as_str(), value)), &mut stdin)?,
    };
    let bindings = bindings.unwrap_or_default();
    let cell = cell
        .map(|s| {
            serde_json::from_str(s)
                .map_err(|_| "Expected a Cell JSON object with resultSet, row and column.")
        })
        .transpose()?;
    let execute = |op: Operation<'_>| {
        op.execute(
            target
                .ok_or(USAGE)?
                .view_as(roles, user)
                .with_parameters(bindings.clone()),
            folder,
            Limits {
                queries,
                rows,
                timeout,
                row_limit,
            },
        )
    };
    if let Some((flag, value)) = other {
        let Input::Query(left) = input else {
            return Err(USAGE.into());
        };
        let mut second = String::new();
        let right = if flag == "--compare-file" {
            second = read_query(Path::new(value))?;
            &second
        } else {
            let Input::Query(query) = dax_input(Some(("--query", value)), &mut second)? else {
                return Err(USAGE.into());
            };
            query
        };
        return execute(Operation::Queries(dax_test::queries::Request {
            left,
            right,
            keys: columns.into_iter().map(str::to_owned).collect(),
            filters,
            parameter_sets,
        }));
    }
    if debug && !paired {
        let Input::Query(query) = input else {
            return Err(USAGE.into());
        };
        let cell = cell.ok_or(USAGE)?;
        let path: Option<Vec<dax_contract::NodeId>> = match (command.as_str(), node) {
            ("probe", Some("list")) | ("explain" | "why_blank", None) => None,
            (_, Some(text)) => Some(
                serde_json::from_str(text)
                    .map_err(|_| "Expected a JSON array of node IDs from probe --node list.")?,
            ),
            _ => return Err(USAGE.into()),
        };
        return execute(match command.as_str() {
            "why_blank" => Operation::WhyBlank { query, cell, path },
            "explain" => Operation::Explain { query, cell, path },
            _ => Operation::Probe { query, cell, path },
        });
    }
    if let Some((left, right)) = expressions {
        let pair = live::Pair {
            left,
            right: right.map(String::as_str),
            columns,
            filters,
            query: if let Input::Query(text) = input {
                Some(text)
            } else {
                None
            },
        };
        return execute(if command == "diverge" {
            Operation::Diverge { pair, cell }
        } else {
            Operation::Equiv { pair, tolerance }
        });
    }
    if command == "run" {
        let input = match input {
            Input::Query(text) => Dax::Query(text),
            Input::Expression(text) => Dax::Expression(text),
            Input::Model => return Err(USAGE.into()),
        };
        return execute(Operation::Run(input));
    }
    let input = if let Some(path) = file {
        files = query_files(path)?;
        Check::Files(&files)
    } else {
        Check::One(input)
    };
    match target {
        None if schema::is_schema(Path::new(source)) => {
            schema::check(Path::new(source), input, &bindings, strict)
        }
        None => Ok(live::check_input(
            &load_for_check(Path::new(source), strict)?,
            input,
            dax_semantics::Coverage::model(strict),
            &bindings,
        )),
        Some(_) => execute(Operation::Check(input, &bindings, strict)),
    }
}

fn load(folder: &Path) -> Result<Load, String> {
    load_for_check(folder, false)
}

fn load_for_check(folder: &Path, strict: bool) -> Result<Load, String> {
    load_with_sources(folder, &mut Vec::new(), strict)?
        .ok_or_else(|| format!("No TMDL files in {}.", folder.display()))
}

const FAMILIES: &str = "measure-families.json";
const TEMPLATES: &str = "daxwright.templates.json";
const EXTERNAL: &str = "daxwright.external.json";

fn is_definition(folder: &Path) -> bool {
    folder
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("definition"))
}

fn execution_model(folder: &Path) -> Result<Load, String> {
    model_file::require_folder(folder)?;
    let mut load = load(folder)?;
    if let Some(d) = load
        .diagnostics
        .iter()
        .find(|d| d.code == "invalid-measure-family")
    {
        let pos = load.model.files[&d.source.file]
            .positions
            .at(d.source.bytes.start);
        return Err(format!(
            "{}:{}:{}: {}",
            d.source.file, pos.line, pos.column, d.message
        ));
    }
    if load.model.external != Default::default() {
        if let Some(reference) = dax_semantics::bind_model(&load.model).find_map(|body| {
            body.bindings
                .external
                .first()
                .map(|r| r.message(body.expression.text()))
        }) {
            return Err(format!(
                "{reference} Execution requires real definitions. Supply the generated model."
            ));
        }
        load.model.external = Default::default();
    }
    Ok(load)
}

fn load_with_sources(
    folder: &Path,
    files: &mut Vec<(String, String)>,
    ignore_external: bool,
) -> Result<Option<Load>, String> {
    if model_file::is_model(folder) {
        return model_file::load(folder).map(Some);
    }
    read_folder(folder, "tmdl", files)
        .map_err(|e| format!("Cannot load {}: {e}", folder.display()))?;
    if files.is_empty() {
        return Ok(None);
    }
    Ok(Some(compose_model(folder, files, ignore_external)?))
}

fn compose_model(
    folder: &Path,
    files: &[(String, String)],
    ignore_external: bool,
) -> Result<Load, String> {
    let source = load_tmdl(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    Sidecars::read(folder, ignore_external, read_text)?.compose(source, None)
}

#[derive(Default)]
struct Sidecars {
    recipe: Option<(String, String)>,
    templates: Option<(String, String)>,
    external: Option<(String, String)>,
}

impl Sidecars {
    fn read(
        folder: &Path,
        ignore_external: bool,
        read: impl Fn(&Path) -> io::Result<String>,
    ) -> Result<Self, String> {
        let root = model_root(folder)?;
        let optional = |name: &str| {
            let path = root.join(name);
            read_optional(&path, &read)
                .map(|text| text.map(|t| (path.to_string_lossy().into_owned(), t)))
        };
        let recipe = optional(FAMILIES)?;
        Ok(Self {
            templates: if recipe.is_some() {
                optional(TEMPLATES)?
            } else {
                None
            },
            external: if ignore_external {
                None
            } else {
                optional(EXTERNAL)?
            },
            recipe,
        })
    }

    fn compose(
        &self,
        source: Load,
        cache: Option<&mut dax_semantics::BindingCache>,
    ) -> Result<Load, String> {
        fn pair((path, text): &(String, String)) -> (&str, &str) {
            (path, text)
        }
        dax_semantics::external::compose(source, self.external.as_ref().map(pair), |source| {
            let Some((path, text)) = &self.recipe else {
                return source;
            };
            let library = self.templates.as_ref().map(pair);
            match cache {
                Some(cache) => {
                    dax_semantics::families::compose_cached(source, path, text, library, cache)
                }
                None => {
                    dax_semantics::families::compose_with_templates(source, path, text, library)
                }
            }
        })
    }
}

fn read_optional(
    path: &Path,
    read: impl FnOnce(&Path) -> io::Result<String>,
) -> Result<Option<String>, String> {
    match read(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
    }
}

fn model_root(folder: &Path) -> Result<PathBuf, String> {
    model_file::require_folder(folder)?;
    let mut root = folder
        .canonicalize()
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    if is_definition(&root) {
        root.pop();
    }
    Ok(root)
}

fn read_query(path: &Path) -> Result<String, String> {
    require_query_path(path)?;
    read_text(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))
}

fn require_query_path(path: &Path) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("dax"))
    {
        return Err(format!("Expected a .dax file: {}", path.display()));
    }
    Ok(())
}

fn query_files(path: &Path) -> Result<Vec<(String, String)>, String> {
    if !path.is_dir() {
        return Ok(vec![(path.display().to_string(), read_query(path)?)]);
    }
    let mut files = Vec::new();
    read_folder(path, "dax", &mut files)
        .map_err(|e| format!("Cannot load {}: {e}", path.display()))?;
    if files.is_empty() {
        return Err(format!("No .dax files in {}.", path.display()));
    }
    Ok(files)
}

fn read_text(path: &Path) -> io::Result<String> {
    if mcp::in_worker() {
        use std::io::Read;
        let file = mcp::open_input(path)?;
        let size = file.metadata()?.len();
        mcp::charge_input(size, true)?;
        let text = io::read_to_string(file.take(size + 1))?;
        if text.len() as u64 != size {
            return Err(io::Error::other("MCP input changed during analysis."));
        }
        return Ok(text);
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > u32::MAX.into() {
        return Err(io::Error::other("Expected a regular file under 4 GiB"));
    }
    fs::read_to_string(path)
}

fn replace(path: &Path, original: &str, output: &str) -> io::Result<()> {
    use io::Write;
    let permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::other("File is read-only."));
    }
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(output.as_bytes())?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    if read_text(path)? != original {
        return Err(io::Error::other("File changed during editing."));
    }
    temp.persist(path)?;
    Ok(())
}

fn read_folder(
    folder: &Path,
    extension: &str,
    files: &mut Vec<(String, String)>,
) -> io::Result<()> {
    if extension == "tmdl" {
        model_file::require_folder(folder).map_err(io::Error::other)?;
    }
    visit_files(folder, extension, &mut |path| {
        let name = path
            .to_str()
            .ok_or_else(|| io::Error::other("Non-UTF-8 file path"))?;
        let text = read_text(path).map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
        files.push((name.into(), text));
        Ok(())
    })
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn visit_files(
    folder: &Path,
    extension: &str,
    visit: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let mut entries = fs::read_dir(folder)?
        .map(|entry| {
            let entry = entry?;
            if mcp::in_worker() {
                mcp::charge_input(entry.path().as_os_str().len() as u64 + 64, false)?;
            }
            let kind = entry.file_type()?;
            if kind.is_symlink()
                || (cfg!(windows) && mcp::in_worker() && is_link(&entry.metadata()?))
            {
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
            visit_files(&path, extension, visit)?;
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        {
            visit(&path)?;
        }
    }
    Ok(())
}
