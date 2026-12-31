use super::{Config, Fixtures, Location};
use dax_contract::{Budget, CommandResult, KeptFixture, Outcome, Value};
use dax_live::{Cancellation, Dax, Edits, Runner, Target, TypedResult};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

mod process;
use process::spawn;
#[cfg(test)]
mod tests;

const INSTALL: &str =
    "Install .NET and publish Daxwright.Helper.dll beside daxwright or set DAXWRIGHT_HELPER.";
const REPLY: Duration = Duration::from_secs(10 * 60);
// The helper allows 15 minutes each for a kept-model create and import.
const KEPT_REPLY: Duration = Duration::from_secs(30 * 60);
const KEPT_RECOVERY: &str = "A kept fixture model may remain. Check `daxwright fixture list --workspace <workspace URL>` before using `daxwright fixture remove <key> --workspace <workspace URL>`.";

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
    schema_reply(spawn(
        helper()?.args(["kept", "schema", "-"]).arg(path),
        REPLY,
    )?)
}

fn schema_reply(helper: impl Exchange) -> Result<dax_model::Load, String> {
    match helper.one_shot()? {
        Event::Schema(text) => Ok(dax_model::load_tmdl([("recipe.tmdl", text.as_str())])),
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
    spawn(
        helper()?.args(["kept", action, workspace, argument]),
        KEPT_REPLY,
    )?
    .kept(runner, |runner, model, marker, checks| {
        verify(runner, workspace, model, marker, checks)
    })
}

fn event(line: &str) -> Result<Event, String> {
    if line.is_empty() {
        return Err(format!(
            "Fixture helper closed stdout without a reply. {INSTALL}"
        ));
    }
    serde_json::from_str(line)
        .map_err(|_| format!("No valid fixture helper reply. {INSTALL} Check the model ledger."))
}

fn valid_run(run: &str) -> bool {
    run.len() == 32 && run.bytes().all(|b| b.is_ascii_hexdigit())
}

fn recovery(reason: String, run: &str) -> String {
    let command = format!("daxwright cleanup --fixture {run}");
    if reason.contains(&command) {
        return reason;
    }
    format!("{reason} A fixture model may remain. Run {command}.")
}

fn combine<T, U>(first: Result<T, String>, second: Result<U, String>) -> Result<U, String> {
    match (first, second) {
        (Err(reason), Err(failure)) => Err(format!("{reason} {failure}")),
        (Err(reason), _) => Err(reason),
        (Ok(_), reply) => reply,
    }
}

pub fn cleanup(run: &str) -> Result<(), String> {
    if !valid_run(run) {
        return Err("Expected a fixture run ID (32 hexadecimal digits).".into());
    }
    cleanup_reply(spawn(helper()?.args(["cleanup", run]), REPLY)?, run)
}

fn cleanup_reply(helper: impl Exchange, run: &str) -> Result<(), String> {
    helper
        .one_shot()
        .and_then(|reply| match reply {
            Event::Done(true) => Ok(()),
            _ => Err("Fixture cleanup not confirmed.".into()),
        })
        .map_err(|reason| recovery(reason, run))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    folder: &'a Path,
    measures: Vec<Generated<'a>>,
    workspace: Option<&'a str>,
    desktop: bool,
    reuse_desktop: bool,
    timeout_ms: u32,
    #[serde(flatten)]
    fixtures: &'a Fixtures,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Generated<'a> {
    table: &'a str,
    name: &'a str,
    expression: &'a str,
    description: Option<&'a str>,
    display_folder: Option<&'a str>,
    format_string: Option<&'a str>,
    is_hidden: bool,
    perspectives: &'a [String],
}

pub(super) fn run(
    config: &Config,
    folder: &Path,
    model: &dax_model::Model,
    fixtures: &Fixtures,
    timeout_ms: u32,
    cancel: &Cancellation,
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
        Some(Location::DuckDb) => return Err("DuckDB does not use the fixture helper.".into()),
        None => return Err("Choose --target local, hosted or duckdb for fixtures.".into()),
    };
    let mut measures = Vec::new();
    for table in &model.tables {
        for m in table.measures.iter().filter(|m| m.generated.is_some()) {
            measures.push(Generated {
                table: &table.name,
                name: &m.name,
                expression: m
                    .expression
                    .as_ref()
                    .ok_or("Missing generated expression.")?
                    .text(),
                description: m.description.as_deref(),
                display_folder: m.display_folder.as_deref(),
                format_string: m.format_string.as_deref(),
                is_hidden: m.is_hidden,
                perspectives: &m.perspectives,
            });
        }
    }
    // An older helper would silently ignore new JSON fields.
    let command = if measures.is_empty() {
        "fixture"
    } else {
        "fixture-families"
    };
    let mut request = serde_json::to_vec(&Request {
        folder,
        measures,
        workspace,
        desktop: workspace.is_none(),
        reuse_desktop: config.reuse_desktop,
        fixtures,
        timeout_ms,
    })
    .map_err(|e| e.to_string())?;
    request.push(b'\n');
    if cancel.is_cancelled() {
        return Err("Fixture setup cancelled.".into());
    }
    spawn(helper()?.arg(command), REPLY)?
        .cancellable(cancel)
        .temporary(workspace, config.reuse_desktop, &request, work)
}

trait Exchange: Sized {
    fn cancelled(&self) -> bool {
        false
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn release(&mut self);
    fn next(&mut self) -> Result<Event, String>;
    fn wait(&mut self) -> io::Result<bool>;
    fn run_id(&self) -> Option<String>;

    fn reply(&mut self) -> Result<Event, String> {
        match self.next()? {
            Event::Error(reason) => Err(reason),
            event => Ok(event),
        }
    }

    fn one_shot(mut self) -> Result<Event, String> {
        self.release();
        let reply = self.reply();
        match self.wait() {
            Ok(true) => reply,
            Ok(false) => reply.and(Err("Fixture helper exited unsuccessfully.".into())),
            Err(e) => combine(reply, Err(format!("Unknown fixture helper outcome: {e}"))),
        }
    }

    fn kept(
        mut self,
        mut runner: Runner,
        verify: impl FnOnce(&mut Runner, &str, &str, Vec<Readback>) -> Result<(), String>,
    ) -> Result<CommandResult, String> {
        let mut verified = Ok(());
        let reply = match self.next() {
            Ok(Event::Verify {
                model,
                marker,
                checks,
            }) => {
                verified = verify(&mut runner, &model, &marker, checks)
                    .and_then(|()| self.send(b"verified\n").map_err(|e| e.to_string()));
                self.release();
                self.next()
            }
            other => {
                self.release();
                other
            }
        };
        let models = match self.wait() {
            Ok(exit) => match reply {
                Ok(Event::Models(models)) if exit => Ok(models),
                Ok(Event::Error(reason)) => Err(reason),
                Err(reason) => Err(format!("{reason} {KEPT_RECOVERY}")),
                _ => Err(format!("Unexpected kept fixture reply. {KEPT_RECOVERY}")),
            },
            Err(e) => {
                let detail = match reply {
                    Ok(Event::Error(reason)) | Err(reason) => Err(reason),
                    _ => Ok(()),
                };
                let status = combine(verified, detail);
                return combine(
                    status,
                    Err(format!("Unknown deployment outcome: {e} {KEPT_RECOVERY}")),
                );
            }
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
        mut self,
        workspace: Option<&str>,
        reuse_desktop: bool,
        request: &[u8],
        work: impl FnOnce(Target<'_>, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let ready = self
            .send(request)
            .map_err(|e| e.to_string())
            .and_then(|_| self.reply());
        let leased = matches!(ready, Ok(Event::Ready { .. } | Event::Desktop { .. }));
        let run = match &ready {
            Ok(Event::Ready { model, .. }) => model
                .strip_prefix("Daxwright_")
                .filter(|s| valid_run(s))
                .map(str::to_owned),
            _ => None,
        };
        let cancelled = self.cancelled();
        let mut status = match (workspace, &ready) {
            _ if cancelled => Err("Fixture setup cancelled.".into()),
            (Some(workspace), Ok(Event::Ready { model, marker })) if run.is_some() => {
                work(Target::Service { workspace, model }, marker)
            }
            (None, Ok(Event::Desktop { port, marker })) => {
                work(Target::Desktop(port.get()), marker)
            }
            (_, Ok(_)) => Err("Fixture setup cancelled or invalid helper reply.".into()),
            (_, Err(reason)) => Err(reason.clone()),
        };
        // A timeout or a killed parent must not look like a request to keep Desktop.
        if workspace.is_none() && reuse_desktop && status.is_ok() {
            status = self
                .send(b"keep\n")
                .map_err(|e| format!("Cannot retain Desktop: {e}"));
        }
        // Keep the lease until all query sessions have closed, even after failure.
        self.release();
        // Cancellation can yield a terminal reply directly or race with readiness.
        let reply = if leased {
            self.reply().map(Some)
        } else if cancelled {
            ready.map(Some)
        } else {
            Ok(None)
        };
        let cleanup = match self.wait() {
            Err(e) => combine(reply, Err(format!("Fixture cleanup unknown: {e}"))),
            Ok(exit) => match reply {
                Ok(None) => Ok(()),
                Ok(Some(Event::Done(true))) if exit => Ok(()),
                Err(reason) => Err(reason),
                _ => Err("Fixture cleanup not confirmed. Check the model ledger.".into()),
            },
        };
        let confirmed = (leased || cancelled) && cleanup.is_ok();
        combine(status, cleanup).map_err(|reason| {
            if !confirmed && let Some(run) = self.run_id().or(run) {
                return recovery(reason, &run);
            }
            reason
        })
    }
}
