use dax_contract::CommandResult;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const LAB: &str = "../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition";

fn request(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params})
}

fn session(requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .args(["mcp", LAB])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", request(0, "initialize", json!({
        "protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":"test","version":"1"}
    }))).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for req in requests {
        writeln!(input, "{req}").unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines = String::from_utf8(out.stdout).unwrap();
    let mut replies: Vec<Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.len() + 1);
    assert_eq!(replies.remove(0)["result"]["protocolVersion"], "2025-06-18");
    for (req, reply) in requests.iter().zip(&replies) {
        assert_eq!(reply["id"], req["id"]);
        assert_eq!(reply["jsonrpc"], "2.0");
    }
    replies
}

#[test]
fn check_is_the_cli_result_in_both_mcp_encodings() {
    let deep = format!("{}1", "+".repeat(300));
    let cases = [
        (json!({}), vec![], "ok"),
        (
            json!({"query":"EVALUATE { [Billed] }"}),
            vec!["--query", "EVALUATE { [Billed] }"],
            "ok",
        ),
        (
            json!({"expression":"1 + VAR x=4 RETURN x"}),
            vec!["--expression", "1 + VAR x=4 RETURN x"],
            "ok",
        ),
        (
            json!({"expression":"Dispatch[Units].[Billed]"}),
            vec!["--expression", "Dispatch[Units].[Billed]"],
            "ok",
        ),
        (
            json!({"expression":deep}),
            vec!["--expression", &deep],
            "degraded",
        ),
        (
            json!({"expression":"1 VAR x=4 RETURN x"}),
            vec!["--expression", "1 VAR x=4 RETURN x"],
            "refused",
        ),
        (
            json!({"expression":"Dispatch[Rate]"}),
            vec!["--expression", "Dispatch[Rate]"],
            "refused",
        ),
    ];
    let mut requests = vec![request(1, "tools/list", json!({}))];
    for (i, (args, _, _)) in cases.iter().enumerate() {
        requests.push(request(
            i as u32 + 2,
            "tools/call",
            json!({"name":"check","arguments":args}),
        ));
    }
    let replies = session(&requests);
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    for tool in tools {
        assert_eq!(
            tool["outputSchema"],
            json!(schemars::schema_for!(CommandResult))
        );
    }
    for (reply, (_, args, status)) in replies[1..].iter().zip(cases) {
        let cli = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args(["check", LAB])
            .args(args)
            .output()
            .unwrap();
        let result = &reply["result"];
        assert_eq!(result["structuredContent"]["status"], status);
        assert_eq!(result["isError"], status == "refused");
        assert_eq!(
            result["content"][0]["text"],
            String::from_utf8(cli.stdout.clone()).unwrap().trim_end()
        );
        assert_eq!(
            result["structuredContent"],
            serde_json::from_slice::<Value>(&cli.stdout).unwrap()
        );
    }
}

#[test]
fn lookup_filters_definitions_and_recovers_after_invalid_calls() {
    let replies = session(&[
        request(
            1,
            "tools/call",
            json!({"name":"check","arguments":{"query":"x","expression":"1"}}),
        ),
        request(
            2,
            "tools/call",
            json!({"name":"lookup","arguments":{"path":"other"}}),
        ),
        request(
            3,
            "tools/call",
            json!({"name":"lookup","arguments":{"table":"dispatch","name":"UNI"}}),
        ),
        request(
            4,
            "tools/call",
            json!({"name":"lookup","arguments":{"kind":"table"}}),
        ),
    ]);
    for reply in &replies[..2] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    let items = replies[2]["result"]["structuredContent"]["objects"]
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["kind"], "column");
    assert_eq!(items[0]["dataType"], "int64");
    assert_eq!(items[0]["sourceColumn"], "[Units]");
    assert_eq!(items[1]["kind"], "measure");
    assert_eq!(items[1]["expression"], "SUM ( Dispatch[Units] )");
    let span = &items[1]["expressionSpan"];
    let file = std::fs::read_to_string(span["source"]["path"].as_str().unwrap()).unwrap();
    assert_eq!(
        &file[span["start"].as_u64().unwrap() as usize..span["end"].as_u64().unwrap() as usize],
        items[1]["expression"]
    );
    let table = &replies[3]["result"]["structuredContent"]["objects"][0];
    assert_eq!(table["name"], "Dispatch");
    assert!(
        table["expression"]
            .as_str()
            .unwrap()
            .starts_with("DATATABLE")
    );
}
