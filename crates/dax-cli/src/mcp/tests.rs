use super::*;
use dax_contract::{Diagnostic, Severity, Source, SourceSpan};
use dax_live::{DEFAULT_BUDGET, Runner};
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn a_slow_call_does_not_block_ping_engine_errors_or_cancellation() {
    let (input, lines) = mpsc::channel::<Value>();
    let (output, replies) = mpsc::channel();
    let (started, running) = mpsc::channel();
    let wait = Duration::from_secs(5);
    std::thread::scope(|s| {
        s.spawn(move || {
            serve_with(
                lines.iter().map(|v| Ok(v.to_string())),
                |reply| {
                    output.send(reply).unwrap();
                    Ok(())
                },
                |params, cancel| {
                    if params["arguments"]["expression"] == "1" {
                        started.send(()).unwrap();
                        let start = std::time::Instant::now();
                        while !cancel.is_cancelled() {
                            assert!(start.elapsed() < wait);
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        return Ok(refused("Cancelled".into()));
                    }
                    // A synthetic engine rejection, not a transport or parsing error.
                    let mut result = Runner::new(DEFAULT_BUDGET)
                        .finish(Err("The engine rejected the DAX. See diagnostics.".into()));
                    result.diagnostics.push(Diagnostic {
                        code: "engine-error".into(),
                        severity: Severity::Error,
                        message: "Unknown measure".into(),
                        fix: None,
                        span: SourceSpan {
                            source: Source::Dax,
                            start: 0,
                            end: 1,
                        },
                    });
                    Ok(result)
                },
            )
            .unwrap();
        });
        input.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25"}})).unwrap();
        input
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .unwrap();
        assert_eq!(replies.recv_timeout(wait).unwrap()["id"], 0);
        let run = |id: Value, expression: &str| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"run","arguments":{"target":{"desktop":1},"expression":expression}}})
        };
        input.send(run(json!("1"), "1")).unwrap();
        running.recv_timeout(wait).unwrap();
        input
            .send(json!({"jsonrpc":"2.0","id":2,"method":"ping"}))
            .unwrap();
        assert_eq!(replies.recv_timeout(wait).unwrap()["id"], 2);
        input.send(run(json!(1), "[Missing]")).unwrap();
        let reply = replies.recv_timeout(wait).unwrap();
        assert_eq!(reply["id"], 1);
        let body = &reply["result"]["structuredContent"];
        assert_eq!(body["status"], "refused");
        assert_eq!(body["diagnostics"][0]["code"], "engine-error");
        assert!(body["engine"].get("queries").is_none());
        assert_eq!(reply["result"]["isError"], true);
        input.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"1"}})).unwrap();
        drop(input);
    });
    assert!(replies.try_recv().is_err());
}

#[test]
fn oversize_replay_does_not_leave_a_success_without_its_evidence() {
    let mut result = Runner::new(DEFAULT_BUDGET).finish(Ok(()));
    let Outcome::Ok {
        engine: Some(engine),
    } = &mut result.outcome
    else {
        panic!()
    };
    engine.used.queries = 1;
    engine.queries.push(dax_contract::QueryResult {
        dax: "x".repeat(MAX_RESULT),
        result_sets: vec![],
    });
    let reply = content(result);
    let body = &reply["structuredContent"];
    assert_eq!(body["status"], "refused");
    assert_eq!(body["truncated"], true);
    assert_eq!(body["engine"]["used"]["queries"], 1);
    assert!(body["engine"].get("queries").is_none());
    assert!(reply["content"][0]["text"].as_str().unwrap().len() <= MAX_RESULT);
}
