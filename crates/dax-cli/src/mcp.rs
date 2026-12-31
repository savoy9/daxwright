use crate::refused;
use dax_contract::{CommandResult, McpResult, Outcome, Usage};
use dax_live::Cancellation;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Mutex;

mod compact;
mod files;
mod impact;
mod rayfin;
#[cfg(test)]
mod tests;
mod tools;

pub(crate) use files::open as open_input;
pub(crate) use impact::{charge_input, in_worker, worker};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Live,
    Folder,
    Schema,
}

const MAX_RESULT: usize = 64 * 1024;
pub(crate) const MAX_COLLECTED: usize = 16 * 1024 * 1024;
const MAX_ACTIVE: usize = 8;

fn command((result, full): (CommandResult, bool)) -> (McpResult, bool) {
    (McpResult::Full(Box::new(result)), full)
}

fn bounded(mut reply: McpResult, full: bool) -> (McpResult, String) {
    let usage = if let McpResult::Full(result) = &reply {
        match &result.outcome {
            Outcome::Ok { engine } | Outcome::Degraded { engine, .. } => engine
                .as_ref()
                .map(|e| (e.budget, e.used, e.fingerprints.clone())),
            Outcome::Refused { engine, .. } => engine
                .as_ref()
                .map(|e| (e.budget, e.used, e.fingerprints.clone())),
        }
    } else {
        None
    };
    if !full
        && let McpResult::Full(result) = &mut reply
        && let Outcome::Refused {
            engine: Some(e), ..
        } = &mut result.outcome
    {
        e.queries = None;
    }
    if !full {
        reply = compact::project(reply);
    }
    let limit = if !full && matches!(reply, McpResult::Impact(_)) {
        8192
    } else {
        MAX_RESULT
    };
    let mut buffer = vec![0; limit];
    let text = loop {
        let mut out = buffer.as_mut_slice();
        match serde_json::to_writer(&mut out, &reply) {
            Ok(()) => {
                let len = limit - out.len();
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
            McpResult::Impact(report) => {
                if impact::reduce(report) {
                    continue;
                }
                let mut result = refused(
                    "Impact evidence exceeds the MCP limit. Use full:true or the CLI.".into(),
                );
                result.truncated = true;
                reply = McpResult::Full(Box::new(result));
                continue;
            }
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
                if compact::reduce_tests(result) {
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
    (reply, text)
}

fn encode(reply: McpResult, full: bool) -> Value {
    let (reply, text) = bounded(reply, full);
    let is_error = match &reply {
        McpResult::Impact(report) => matches!(report.outcome, Outcome::Refused { .. }),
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
        if profile {
            cancellation.cancel_on_disconnect();
        }
        active.insert(
            id.clone(),
            Active {
                cancel: Some(cancellation.clone()),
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
            .filter_map(|c| c.cancel.as_ref())
        {
            if failed {
                cancel.cancel();
            } else {
                cancel.disconnect();
            }
        }
    }

    fn finish(&self, id: &Value) {
        self.0.lock().unwrap().remove(id);
    }
}

fn send_reply(
    id: &Value,
    calls: &Calls,
    result: Result<(McpResult, bool), String>,
    output: &Mutex<impl Fn(Value) -> io::Result<()>>,
    mut stderr: impl Write,
) -> io::Result<()> {
    let cleanup_failed = matches!(&result, Ok((McpResult::Full(result), _))
        if matches!(&result.outcome, Outcome::Refused {reason, ..} if reason.ends_with(dax_profile::TRACE_DELETE_FAILED)));
    let response = match result {
        Ok((result, full)) => success(id, encode(result, full)),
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
            let files = "Use queryFile instead of query for .dax files. Paths are relative to --root or the startup model directory. No links; only saved suites can use .. in suite-relative queryFile paths within the root.";
            result["instructions"] = if mode == Mode::Live {
                let limits = tools::LIMITS.map(|(field, max)| format!("{field}: {max}"));
                json!(format!(
                    "Positive budgets up to {}. edits:true previews TMDL. asUser takes a UPN; Desktop requires roles. Use exact run labels in cell; row:{{}} for one row. Parameters: string, integer, currency (ten-thousandths), double, boolean, dateTime, blank. Quote numbers. {files} Use compareFile instead of compare, leftFile/rightFile with queries:true. target:{{rayfin:\"connectorName\"}} selects a fabric-semanticmodel in rayfin/rayfin.yml; never guess a target.",
                    limits.join(", ")
                ))
            } else {
                json!(files)
            };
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
    call: impl Fn(Value, Cancellation) -> Result<(McpResult, bool), String> + Sync,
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

pub fn serve(folder: Option<&Path>, offline: bool, root: Option<&Path>) -> io::Result<()> {
    let root = root.or_else(|| folder.filter(|path| path.is_dir()));
    if root.is_some_and(|path| !path.is_dir()) {
        return Err(io::Error::other("Expected a directory for --root."));
    }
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
                tools::schema_check(folder.unwrap(), root, params).map(command)
            } else if params["name"] == "impact" {
                impact::call(folder, root, params, &cancel)
            } else {
                let rayfin = params["arguments"]["target"].get("rayfin").is_some();
                let reply = tools::call(folder, root, &cache, &db, params, cancel);
                if rayfin
                    && !matches!(&reply, Ok((result, _)) if !matches!(result.outcome, Outcome::Refused { .. }))
                {
                    cache.clear_service_names();
                }
                reply.map(command)
            }
        },
    );
    let _ = cache.close();
    result
}
