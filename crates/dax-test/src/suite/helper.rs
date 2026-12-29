use super::{Config, Fixtures, Location};
use dax_contract::{Budget, CommandResult, KeptFixture, Outcome, Value};
use dax_live::{Dax, Edits, Runner, Target, TypedResult};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

#[cfg(test)]
mod tests;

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
    schema_reply(&output.stdout, output.status.success())
}

fn schema_reply(stdout: &[u8], success: bool) -> Result<dax_model::Load, String> {
    match event(&String::from_utf8_lossy(stdout))? {
        Event::Schema(text) if success => {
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
    let runner = Runner::new(Budget {
        queries: 32,
        rows: 32,
        time_ms: 1_200_000,
    });
    spawn(&["kept", action, workspace, argument])?.kept(runner, |runner, model, marker, checks| {
        verify(runner, workspace, model, marker, checks)
    })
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

fn next(replies: &mut impl BufRead) -> Result<Event, String> {
    let mut line = String::new();
    replies.read_line(&mut line).map_err(|e| e.to_string())?;
    event(&line)
}

fn combine<T, U>(first: Result<T, String>, second: Result<U, String>) -> Result<U, String> {
    match (first, second) {
        (Err(reason), Err(failure)) => Err(format!("{reason} {failure}")),
        (Err(reason), _) => Err(reason),
        (Ok(_), reply) => reply,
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
    cleanup_reply(&output.stdout, output.status.success())
}

fn cleanup_reply(stdout: &[u8], success: bool) -> Result<(), String> {
    match event(&String::from_utf8_lossy(stdout))? {
        Event::Done(true) if success => Ok(()),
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
    spawn(&["fixture"])?.temporary(workspace, config.reuse_desktop, &request, work)
}

struct Exchange<W, R, F> {
    pipe: W,
    replies: R,
    wait: F,
}

type Process<F> = Exchange<ChildStdin, BufReader<ChildStdout>, F>;

fn spawn(args: &[&str]) -> Result<Process<impl FnOnce() -> io::Result<bool>>, String> {
    let mut child = helper()?
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{INSTALL} {e}"))?;
    Ok(Exchange {
        pipe: child.stdin.take().unwrap(),
        replies: BufReader::new(child.stdout.take().unwrap()),
        wait: move || child.wait().map(|exit| exit.success()),
    })
}

impl<W: Write, R: BufRead, F: FnOnce() -> io::Result<bool>> Exchange<W, R, F> {
    fn kept(
        self,
        mut runner: Runner,
        verify: impl FnOnce(&mut Runner, &str, &str, Vec<Readback>) -> Result<(), String>,
    ) -> Result<CommandResult, String> {
        let Self {
            mut pipe,
            mut replies,
            wait,
        } = self;
        let mut verified = Ok(());
        let reply = match next(&mut replies) {
            Ok(Event::Verify {
                model,
                marker,
                checks,
            }) => {
                verified = verify(&mut runner, &model, &marker, checks)
                    .and_then(|()| pipe.write_all(b"verified\n").map_err(|e| e.to_string()));
                drop(pipe);
                next(&mut replies)
            }
            other => {
                drop(pipe);
                other
            }
        };
        let exit = match wait() {
            Ok(exit) => exit,
            Err(e) => {
                let status = combine(verified, reply);
                return combine(status, Err(format!("Unknown deployment outcome: {e}")));
            }
        };
        let models = match reply {
            Ok(Event::Models(models)) if exit => Ok(models),
            Err(reason) => Err(reason),
            _ => Err("Unexpected kept fixture reply.".into()),
        };
        let models = match combine(verified, models) {
            Ok(models) => models,
            Err(reason) => return Ok(runner.finish(Err(reason))),
        };
        let mut result = runner.finish(Ok(()));
        if let Outcome::Ok {
            engine: Some(report),
        }
        | Outcome::Degraded {
            engine: Some(report),
            ..
        } = &mut result.outcome
        {
            report.fixtures = Some(models);
        }
        Ok(result)
    }

    fn temporary(
        self,
        workspace: Option<&str>,
        reuse_desktop: bool,
        request: &[u8],
        work: impl FnOnce(Target<'_>, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let Self {
            mut pipe,
            mut replies,
            wait,
        } = self;
        let ready = pipe
            .write_all(request)
            .map_err(|e| e.to_string())
            .and_then(|_| next(&mut replies));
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
            (None, Ok(Event::Desktop { port, marker })) => {
                work(Target::Desktop(port.get()), &marker)
            }
            (_, Ok(_)) => Err("Fixture setup cancelled or invalid helper reply.".into()),
            (_, Err(reason)) => Err(reason),
        };
        // A timeout or a killed parent must not look like a request to keep Desktop.
        if workspace.is_none() && reuse_desktop && status.is_ok() {
            status = pipe
                .write_all(b"keep\n")
                .map_err(|e| format!("Cannot retain Desktop: {e}"));
        }
        // Keep the lease until all query sessions have closed, even after failure.
        drop(pipe);
        let reply = leased.then(|| next(&mut replies)).transpose();
        let cleanup = match wait() {
            Err(e) => combine(reply, Err(format!("Fixture cleanup unknown: {e}"))),
            Ok(exit) => match reply {
                Ok(None) => Ok(()),
                Ok(Some(Event::Done(true))) if exit => Ok(()),
                Err(reason) => Err(reason),
                _ => Err("Fixture cleanup not confirmed. Check the model ledger.".into()),
            },
        };
        combine(status, cleanup)
    }
}
