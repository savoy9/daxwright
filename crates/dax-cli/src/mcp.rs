use crate::{load, refused};
use dax_contract::{CommandResult, ObjectKind, Outcome};
use dax_semantics::{Input, check, lookup_model};
use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::Path;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Check {
    expression: Option<String>,
    query: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    kind: Option<ObjectKind>,
    /// Exact home table, case insensitive.
    table: Option<String>,
    /// Case-insensitive substring of the object's name.
    name: Option<String>,
    /// Skip this many matches. Each page holds at most 100 definitions.
    #[serde(default)]
    offset: usize,
}

fn tools() -> Value {
    let output = schema_for!(CommandResult);
    json!({"tools": [
        {
            "name":"check",
            "description":"Check the TMDL model offline, or supply either expression or query to check only that DAX. No engine access.",
            "inputSchema":schema_for!(Check), "outputSchema":output,
            "annotations":{"readOnlyHint":true, "openWorldHint":false}
        },
        {
            "name":"lookup",
            "description":"Find table, column and measure definitions in the TMDL model. If truncated, advance offset by the number of objects returned.",
            "inputSchema":schema_for!(Lookup), "outputSchema":output,
            "annotations":{"readOnlyHint":true, "openWorldHint":false}
        }
    ]})
}

fn call(folder: &Path, params: &Value) -> Result<Value, String> {
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return Err("Expected an arguments object.".into());
    }
    let result = match params["name"].as_str() {
        Some("check") => {
            let args: Check = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let input = match (args.expression.as_deref(), args.query.as_deref()) {
                (None, None) => Input::Model,
                (Some(dax), None) => Input::Expression(dax),
                (None, Some(dax)) => Input::Query(dax),
                _ => return Err("Supply either expression or query, not both.".into()),
            };
            load(folder).map(|model| check(&model, input))
        }
        Some("lookup") => {
            let args: Lookup = serde_json::from_value(args).map_err(|e| e.to_string())?;
            load(folder).map(|model| {
                lookup_model(
                    &model,
                    args.kind,
                    args.table.as_deref(),
                    args.name.as_deref(),
                    args.offset,
                )
            })
        }
        _ => return Err("Expected tool name check or lookup.".into()),
    }
    .unwrap_or_else(refused);
    Ok(json!({
        "content":[{"type":"text","text":serde_json::to_string(&result).unwrap()}],
        "structuredContent":result,
        "isError":matches!(result.outcome, Outcome::Refused {..})
    }))
}

enum Phase {
    New,
    Initializing,
    Ready,
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}})
}

fn respond(folder: &Path, phase: &mut Phase, line: &str) -> Option<Value> {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Some(error(&Value::Null, -32700, "Parse error"));
    };
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0" || method.is_none() {
        return Some(error(&Value::Null, -32600, "Invalid request"));
    }
    let Some(id) = request.get("id") else {
        if method == Some("notifications/initialized") && matches!(phase, Phase::Initializing) {
            *phase = Phase::Ready;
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
            json!({
                "protocolVersion":version, "capabilities":{"tools":{}},
                "serverInfo":{"name":"daxwright", "version":env!("CARGO_PKG_VERSION")}
            })
        }
        "initialize" => return Some(error(id, -32600, "Already initialized")),
        _ if !matches!(phase, Phase::Ready) => return Some(error(id, -32002, "Not initialized")),
        "tools/list" => tools(),
        "tools/call" => match call(folder, params) {
            Ok(result) => result,
            Err(message) => return Some(error(id, -32602, &message)),
        },
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0", "id":id, "result":result}))
}

pub fn serve(folder: &Path) -> io::Result<()> {
    let mut phase = Phase::New;
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        if let Some(response) = respond(folder, &mut phase, &line?) {
            writeln!(stdout, "{response}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}
