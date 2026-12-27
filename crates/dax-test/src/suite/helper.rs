use super::{Config, Fixtures, Location};
use dax_contract::{Budget, CommandResult, KeptFixture, Outcome, Value};
use dax_live::{Dax, Edits, Runner, Target, TypedResult};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const INSTALL: &str =
    "Install .NET and publish Daxwright.Helper.dll beside daxwright or set DAXWRIGHT_HELPER.";

fn helper() -> Result<Command, String> {
    let dll = match std::env::var_os("DAXWRIGHT_HELPER") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("Daxwright.Helper.dll"),
    };
    if !dll.is_absolute() || !dll.is_file() {
        return Err(INSTALL.into());
    }
    let mut command = Command::new("dotnet");
    command.arg(dll).stdout(Stdio::piped());
    Ok(command)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Event {
    Ready {
        model: String,
        marker: String,
    },
    Desktop {
        port: std::num::NonZeroU16,
        marker: String,
    },
    Schema(String),
    Models(Vec<KeptFixture>),
    Verify {
        model: String,
        marker: String,
        checks: Vec<Readback>,
    },
    Done(bool),
    Error(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Readback {
    dax: String,
    expected: Vec<Value>,
}

pub fn recipe_schema(path: &Path) -> Result<dax_model::Load, String> {
    let output = helper()?
        .args(["kept", "schema", "-"])
        .arg(path)
        .output()
        .map_err(|e| format!("{INSTALL} {e}"))?;
    match event(&String::from_utf8_lossy(&output.stdout))? {
        Event::Schema(text) if output.status.success() => {
            Ok(dax_model::load_tmdl([("recipe.tmdl", text.as_str())]))
        }
        _ => Err("Invalid recipe schema reply.".into()),
    }
}

fn verify(
    runner: &mut Runner,
    workspace: &str,
    model: &str,
    marker: &str,
    checks: Vec<Readback>,
) -> Result<(), String> {
    if !model.starts_with("Daxwright_Kept_") || checks.is_empty() {
        return Err("Missing kept model or import checks.".into());
    }
    // Service routing can lag behind TOM after replacing a catalog. Retry
    // opening only; never repeat an owner check or a query.
    for delay in [0, 2, 4, 8] {
        std::thread::sleep(std::time::Duration::from_secs(delay));
        let mut opened = false;
        let result =
            runner.with_connection(Target::Service { workspace, model }, |runner, session| {
                opened = true;
                runner.verify_annotation(session, "DaxwrightFixtureOwner", marker)?;
                for (i, check) in checks.iter().enumerate() {
                    let query = runner.prepare(Dax::Query(&check.dax), &Edits::default())?;
                    match runner.execute_typed(session, query)? {
                        TypedResult::Rows(set, _)
                            if set.rows.as_slice() == std::slice::from_ref(&check.expected) => {}
                        _ => return Err(format!("Import readback differed for table {}.", i + 1)),
                    }
                }
                Ok(())
            });
        if opened || delay == 8 {
            return result;
        }
    }
    unreachable!()
}

pub fn kept(action: &str, workspace: &str, argument: &str) -> Result<CommandResult, String> {
    let mut runner = Runner::new(Budget {
        queries: 32,
        rows: 32,
        time_ms: 1_200_000,
    });
    let mut child = helper()?
        .args(["kept", action, workspace, argument])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{INSTALL} {e}"))?;
    let mut pipe = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || {
        let line = lines.next().transpose().map_err(|e| e.to_string())?;
        event(line.as_deref().unwrap_or_default())
    };
    let first = next();
    let mut verified = Ok(());
    let reply = match first {
        Ok(Event::Verify {
            model,
            marker,
            checks,
        }) => {
            verified = verify(&mut runner, workspace, &model, &marker, checks)
                .and_then(|()| pipe.write_all(b"verified\n").map_err(|e| e.to_string()));
            drop(pipe);
            next()
        }
        other => {
            drop(pipe);
            other
        }
    };
    let exit = child
        .wait()
        .map_err(|e| format!("Unknown deployment outcome: {e}"))?;
    let models = match reply {
        Ok(Event::Models(models)) if exit.success() => Ok(models),
        Err(reason) => Err(reason),
        _ => Err("Unexpected kept fixture reply.".into()),
    };
    let status = match (verified, &models) {
        (Err(check), Err(reason)) => Err(format!("{check} {reason}")),
        (Err(check), _) => Err(check),
        (_, Err(reason)) => Err(reason.clone()),
        _ => Ok(()),
    };
    let mut result = runner.finish(status);
    if let Outcome::Ok {
        engine: Some(report),
    }
    | Outcome::Degraded {
        engine: Some(report),
        ..
    } = &mut result.outcome
    {
        report.fixtures = Some(models?);
    }
    Ok(result)
}

fn event(line: &str) -> Result<Event, String> {
    match serde_json::from_str(line) {
        Ok(Event::Error(reason)) => Err(reason),
        Ok(event) => Ok(event),
        Err(_) => Err(format!(
            "No valid fixture helper reply. {INSTALL} Check the model ledger."
        )),
    }
}

pub fn cleanup(run: &str) -> Result<(), String> {
    if run.len() != 32 || !run.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Expected a fixture run ID (32 hexadecimal digits).".into());
    }
    let output = helper()?
        .args(["cleanup", run])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("{INSTALL} {e}"))?;
    match event(&String::from_utf8_lossy(&output.stdout))? {
        Event::Done(true) if output.status.success() => Ok(()),
        _ => Err("Fixture cleanup not confirmed.".into()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    folder: &'a Path,
    workspace: Option<&'a str>,
    desktop: bool,
    reuse_desktop: bool,
    timeout_ms: u32,
    #[serde(flatten)]
    fixtures: &'a Fixtures,
}

pub(super) fn run(
    config: &Config,
    folder: &Path,
    fixtures: &Fixtures,
    timeout_ms: u32,
    work: impl FnOnce(Target<'_>, &str) -> Result<(), String>,
) -> Result<(), String> {
    let workspace = match config.target {
        Some(Location::Hosted) => Some(
            config
                .workspace
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing workspace.")?,
        ),
        Some(Location::Local) if cfg!(windows) => None,
        Some(Location::Local) => {
            return Err("Local fixture tests require Power BI Desktop on Windows.".into());
        }
        None => return Err("Choose --target local or hosted for fixtures.".into()),
    };
    let mut request = serde_json::to_vec(&Request {
        folder,
        workspace,
        desktop: workspace.is_none(),
        reuse_desktop: config.reuse_desktop,
        fixtures,
        timeout_ms,
    })
    .map_err(|e| e.to_string())?;
    request.push(b'\n');
    let mut child = helper()?
        .arg("fixture")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{INSTALL} {e}"))?;
    let mut pipe = child.stdin.take().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let ready = pipe
        .write_all(&request)
        .and_then(|_| replies.read_line(&mut line))
        .map_err(|e| e.to_string())
        .and_then(|_| event(&line));
    let leased = matches!(ready, Ok(Event::Ready { .. } | Event::Desktop { .. }));
    let mut status = match (workspace, ready) {
        (
            Some(workspace),
            Ok(Event::Ready {
                ref model,
                ref marker,
            }),
        ) if model.strip_prefix("Daxwright_").is_some_and(|suffix| {
            suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        }) =>
        {
            work(Target::Service { workspace, model }, marker)
        }
        (None, Ok(Event::Desktop { port, marker })) => work(Target::Desktop(port.get()), &marker),
        (_, Ok(_)) => Err("Fixture setup cancelled or invalid helper reply.".into()),
        (_, Err(reason)) => Err(reason),
    };
    // A timeout or a killed parent must not look like a request to keep Desktop.
    if workspace.is_none() && config.reuse_desktop && status.is_ok() {
        status = pipe
            .write_all(b"keep\n")
            .map_err(|e| format!("Cannot retain Desktop: {e}"));
    }
    // Keep the lease until all query sessions have closed, even after failure.
    drop(pipe);
    let exit = child
        .wait()
        .map_err(|e| format!("Fixture cleanup unknown: {e}"))?;
    if leased {
        line.clear();
        replies.read_line(&mut line).map_err(|e| e.to_string())?;
        if !matches!(event(&line)?, Event::Done(true)) || !exit.success() {
            return Err("Fixture cleanup not confirmed. Check the model ledger.".into());
        }
    }
    status
}
