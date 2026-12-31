use crate::refused;
use dax_contract::{CommandResult, McpResult, Outcome, Usage};
use dax_live::Cancellation;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Mutex;

mod compact;
#[cfg(test)]
mod tests;
mod tools;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Live,
    Folder,
    Schema,
}

const MAX_RESULT: usize = 64 * 1024;
const MAX_COLLECTED: usize = 16 * 1024 * 1024;
const MAX_ACTIVE: usize = 8;

fn content(mut result: CommandResult, full: bool) -> Value {
    let usage = match &result.outcome {
        Outcome::Ok { engine } | Outcome::Degraded { engine, .. } => engine
            .as_ref()
            .map(|e| (e.budget, e.used, e.fingerprints.clone())),
        Outcome::Refused { engine, .. } => engine
            .as_ref()
            .map(|e| (e.budget, e.used, e.fingerprints.clone())),
    };
    if !full
        && let Outcome::Refused {
            engine: Some(e), ..
        } = &mut result.outcome
    {
        e.queries = None;
    }
    let mut reply = McpResult::Full(Box::new(result));
    if !full {
        reply = compact::project(reply);
    }
    let mut buffer = vec![0; MAX_RESULT];
    let text = loop {
        let mut out = buffer.as_mut_slice();
        match serde_json::to_writer(&mut out, &reply) {
            Ok(()) => {
                let len = MAX_RESULT - out.len();
                buffer.truncate(len);
                break String::from_utf8(buffer).unwrap();
            }
            Err(e) if e.is_io() => {}
            Err(_) => {
                reply = McpResult::Full(Box::new(refused(
                    "Cannot encode the result as JSON.".into(),
                )));
                continue;
            }
        }
        match &mut reply {
            McpResult::Full(result) => {
                result.truncated = true;
                if result.diagnostics.len() > 1
                    && result.diagnostics.iter().any(|d| d.location.is_some())
                    && result.objects.is_none()
                    && result.tests.is_none()
                    && matches!(
                        result.outcome,
                        Outcome::Ok { engine: None }
                            | Outcome::Degraded { engine: None, .. }
                            | Outcome::Refused { engine: None, .. }
                    )
                {
                    result.diagnostics.truncate(result.diagnostics.len() / 2);
                    continue;
                }
                if let Some(objects) = &mut result.objects
                    && objects.len() > 1
                {
                    objects.truncate(objects.len() / 2);
                    continue;
                }
                if let Outcome::Refused {
                    engine: Some(e), ..
                } = &mut result.outcome
                    && e.queries.take().is_some()
                {
                    continue;
                }
                // Never turn an oversized full comparison into a truncated match.
                let matched = matches!(&result.outcome,
                    Outcome::Ok {engine:Some(e)} | Outcome::Degraded {engine:Some(e), ..}
                    if e.comparison.as_ref().is_some_and(|c| c.verdict == dax_contract::Verdict::NoDifferenceFound));
                if !matched {
                    reply = compact::project(reply);
                    if !matches!(reply, McpResult::Full(_)) {
                        continue;
                    }
                }
            }
            McpResult::Compact(result) => {
                if compact::reduce(result) {
                    continue;
                }
            }
            McpResult::Tests(result) => {
                let issues = &mut result.tests.issues;
                if !issues.is_empty() {
                    result.truncated = true;
                    issues.truncate(issues.len() / 2);
                    continue;
                }
            }
        }
        let mut result = refused("Result exceeds the 64 KiB MCP limit. Narrow the query, filters or node, lower row limits, or use the CLI.".into());
        result.truncated = true;
        if let Outcome::Refused { engine, .. } = &mut result.outcome {
            *engine = usage.clone().map(|(budget, used, fingerprints)| Usage {
                budget,
                used,
                fingerprints,
                identity: None,
                profile: None,
                queries: None,
                nodes: None,
            });
        }
        reply = McpResult::Full(Box::new(result));
    };
    let is_error = match &reply {
        McpResult::Full(result) => matches!(result.outcome, Outcome::Refused { .. }),
        McpResult::Tests(result) => matches!(result.outcome, Outcome::Refused { .. }),
        McpResult::Compact(_) => false,
    };
    json!({
        "content":[{"type":"text","text":text}],
        "structuredContent":reply,
        "isError":is_error
    })
}

enum Phase {
    New,
    Initializing,
    Ready,
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}})
}

fn success(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "result":result})
}

struct Active {
    cancel: Option<Cancellation>,
    profile: bool,
}

#[derive(Default)]
struct Calls(Mutex<HashMap<Value, Active>>);

impl Calls {
    fn start(&self, id: &Value, profile: bool) -> Result<Cancellation, Value> {
        let mut active = self.0.lock().unwrap();
        if active.contains_key(id) {
            return Err(error(id, -32600, "Request ID already in use"));
        }
        if active.len() >= MAX_ACTIVE {
            return Err(error(
                id,
                -32000,
                "Too many active calls. Wait for a result or cancel a request.",
            ));
        }
        let cancellation = Cancellation::with_result_limit(MAX_COLLECTED);
        active.insert(
            id.clone(),
            Active {
                cancel: Some(cancellation.clone()),
                profile,
            },
        );
        Ok(cancellation)
    }

    fn cancel(&self, id: &Value) {
        if let Some(cancel) = self
            .0
            .lock()
            .unwrap()
            .get(id)
            .and_then(|c| c.cancel.as_ref())
        {
            cancel.cancel();
        }
    }

    // Once the writer owns the reply, keep the ID and slot until the flush
    // finishes, but don't let a later cancellation claim to have stopped it.
    fn claim(&self, id: &Value) -> bool {
        self.0
            .lock()
            .unwrap()
            .get_mut(id)
            .and_then(|c| c.cancel.take())
            .is_some_and(|cancel| !cancel.is_cancelled())
    }

    // Ordinary piped calls drain at clean EOF, but not after a transport failure.
    fn stop(&self, failed: bool) {
        for cancel in self
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|c| failed || c.profile)
            .filter_map(|c| c.cancel.as_ref())
        {
            cancel.cancel();
        }
    }

    fn finish(&self, id: &Value) {
        self.0.lock().unwrap().remove(id);
    }
}

fn send_reply(
    id: &Value,
    calls: &Calls,
    result: Result<(CommandResult, bool), String>,
    output: &Mutex<impl Fn(Value) -> io::Result<()>>,
    mut stderr: impl Write,
) -> io::Result<()> {
    let cleanup_failed = matches!(&result, Ok((result, _))
        if matches!(&result.outcome, Outcome::Refused {reason, ..} if reason.ends_with(dax_profile::TRACE_DELETE_FAILED)));
    let response = match result {
        Ok((result, full)) => success(id, content(result, full)),
        Err(message) => error(id, -32602, &message),
    };
    let write = output.lock().unwrap();
    let claimed = calls.claim(id);
    let sent = if claimed { write(response) } else { Ok(()) };
    calls.finish(id);
    drop(write);
    if cleanup_failed && (!claimed || sent.is_err()) {
        let _ = writeln!(stderr, "{}", dax_profile::TRACE_DELETE_FAILED);
    }
    sent
}

fn respond(
    phase: &mut Phase,
    calls: &Calls,
    mode: Mode,
    line: &str,
    start: impl FnOnce(Value, Value, Cancellation),
) -> Option<Value> {
    let Ok(mut request) = serde_json::from_str::<Value>(line) else {
        return Some(error(&Value::Null, -32700, "Parse error"));
    };
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0" || method.is_none() {
        return Some(error(&Value::Null, -32600, "Invalid request"));
    }
    let Some(id) = request.get("id") else {
        if method == Some("notifications/initialized") && matches!(phase, Phase::Initializing) {
            *phase = Phase::Ready;
        } else if method == Some("notifications/cancelled") {
            calls.cancel(&request["params"]["requestId"]);
        }
        return None;
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(error(&Value::Null, -32600, "Invalid request ID"));
    }
    let params = &request["params"];
    let result = match method.unwrap() {
        "ping" => json!({}),
        "initialize" if matches!(phase, Phase::New) => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return Some(error(id, -32602, "Expected protocolVersion"));
            };
            *phase = Phase::Initializing;
            let version = match version {
                "2025-06-18" => version,
                _ => "2025-11-25",
            };
            let mut result = json!({
                "protocolVersion":version, "capabilities":{"tools":{}},
                "serverInfo":{"name":"daxwright", "version":env!("CARGO_PKG_VERSION")}
            });
            if mode == Mode::Live {
                let limits = tools::LIMITS.map(|(field, max)| format!("{field}: {max}"));
                result["instructions"] = json!(format!(
                    "Maximum tool budgets: {}. edits:true previews TMDL. asUser takes a UPN; Desktop requires roles.",
                    limits.join(", ")
                ));
            }
            result
        }
        "initialize" => return Some(error(id, -32600, "Already initialized")),
        _ if !matches!(phase, Phase::Ready) => return Some(error(id, -32002, "Not initialized")),
        "tools/list" => tools::list(mode),
        "tools/call" if mode != Mode::Live && !tools::offline_call(params, mode) => {
            return Some(error(
                id,
                -32602,
                "Offline mode allows only the advertised offline tools and arguments.",
            ));
        }
        "tools/call" => match calls.start(id, params["name"] == "profile") {
            Ok(cancel) => {
                start(id.clone(), request["params"].take(), cancel);
                return None;
            }
            Err(reply) => return Some(reply),
        },
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(success(id, result))
}

fn serve_with(
    mode: Mode,
    mut lines: impl Iterator<Item = io::Result<String>>,
    write: impl Fn(Value) -> io::Result<()> + Send,
    call: impl Fn(Value, Cancellation) -> Result<(CommandResult, bool), String> + Sync,
) -> io::Result<()> {
    let mut phase = Phase::New;
    let calls = &Calls::default();
    let output = &Mutex::new(move |response| write(response).inspect_err(|_| calls.stop(true)));
    let call = &call;
    std::thread::scope(|scope| {
        let mut workers = Vec::<std::thread::ScopedJoinHandle<io::Result<()>>>::new();
        let input = lines.try_for_each(|line| -> io::Result<()> {
            while let Some(i) = workers.iter().position(|w| w.is_finished()) {
                workers
                    .swap_remove(i)
                    .join()
                    .map_err(|_| io::Error::other("Worker failed"))??;
            }
            if let Some(response) =
                respond(&mut phase, calls, mode, &line?, |id, params, cancel| {
                    workers.push(scope.spawn(move || {
                        let result = call(params, cancel);
                        send_reply(&id, calls, result, output, io::stderr())
                    }));
                })
            {
                output.lock().unwrap()(response)?;
            }
            Ok(())
        });
        calls.stop(input.is_err());
        input?;
        for worker in workers {
            worker
                .join()
                .map_err(|_| io::Error::other("Worker failed"))??;
        }
        Ok(())
    })
}

pub fn serve(folder: Option<&Path>, offline: bool) -> io::Result<()> {
    let mode = if !offline {
        Mode::Live
    } else if folder.is_some_and(crate::schema::is_schema) {
        Mode::Schema
    } else {
        Mode::Folder
    };
    let cache = dax_live::ServiceCache::default();
    let db = dax_test::suite::DuckDb::isolated();
    let result = serve_with(
        mode,
        io::stdin().lock().lines(),
        |response| {
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "{response}")?;
            stdout.flush()
        },
        |params, cancel| {
            if mode == Mode::Schema {
                tools::schema_check(folder.unwrap(), params)
            } else {
                tools::call(folder, &cache, &db, params, cancel)
            }
        },
    );
    let _ = cache.close();
    result
}
