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
                        return Ok((refused("Cancelled".into()), false));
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
                    Ok((result, false))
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
fn compact_answers_keep_typed_rows_and_full_replays_are_opt_in() {
    let result: CommandResult = serde_json::from_value(json!({
        "status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "queries":[{"dax":"EVALUATE {1}","resultSets":[{
            "columns":[{"name":"[Value]"}],"rows":[[{"kind":"integer","value":"1"}]]
        }]}]}
    }))
    .unwrap();
    let full = content(result.clone(), true);
    assert_eq!(full["structuredContent"], json!(result));
    let compact = content(result, false);
    let body = &compact["structuredContent"];
    assert_eq!(
        body["engine"]["queries"][0]["resultSets"],
        full["structuredContent"]["engine"]["queries"][0]["resultSets"]
    );
    assert!(body["engine"]["queries"][0].get("dax").is_none());
    assert!(body["engine"].get("budget").is_none());
    assert!(matches!(
        serde_json::from_value::<McpResult>(body.clone()).unwrap(),
        McpResult::Compact(_)
    ));
    assert_eq!(
        serde_json::from_str::<Value>(compact["content"][0]["text"].as_str().unwrap()).unwrap(),
        *body
    );
}

#[test]
fn comparison_keeps_only_cited_rows_and_rebases_each_side() {
    let query = |values: &[i64]| {
        json!({"dax":"x".repeat(MAX_RESULT),"resultSets":[{
            "columns":[{"name":"[value]"}],
            "rows":values.iter().map(|i| json!([{"kind":"integer","value":i.to_string()}])).collect::<Vec<_>>()
        }]})
    };
    let result = serde_json::from_value(json!({
        "status":"degraded","reason":"Different","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "queries":[query(&[8,1,2]),query(&[3,8])],
        "comparison":{"verdict":"different","summary":"Different","tolerance":0,"columns":[],"skipped":[],
        "pairs":[{"subject":"expressions","left":0,"right":1,"coverage":[],"differences":2,
            "firstDifferences":[{"kind":"value","resultSet":0,"leftRow":2,"rightRow":0},
                                {"kind":"missingRow","resultSet":0,"leftRow":1,"rightRow":null}]}]}}
    })).unwrap();
    let reply = content(result, false);
    let e = &reply["structuredContent"]["engine"];
    let differences = &e["comparison"]["pairs"][0]["firstDifferences"];
    assert_eq!(differences[0]["leftRow"], 0);
    assert_eq!(differences[1]["rightRow"], Value::Null);
    assert_eq!(
        e["queries"][0]["resultSets"][0]["rows"],
        query(&[2, 1])["resultSets"][0]["rows"]
    );
    assert_eq!(
        e["queries"][1]["resultSets"][0]["rows"],
        query(&[3])["resultSets"][0]["rows"]
    );
}

#[test]
fn oversized_divergence_preserves_the_gap_and_both_replays() {
    let diagnostic = json!({"code":"debug-unmatched","message":"Unsupported","severity":"warning",
        "span":{"source":{"kind":"dax"},"start":0,"end":1}});
    let result: CommandResult = serde_json::from_value(json!({
        "status":"degraded","reason":"Unchecked step","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "finding":{"kind":"difference","contexts":1,"gap":diagnostic},
        "nodes": ([0,1].map(|i| json!({"expression":i.to_string(),"path":[],"span":diagnostic["span"],
            "replay":{"query":i,"resultSet":0,"column":"[v]"}}))),
        "queries":([0,1].map(|i| json!({"dax":"x".repeat(MAX_RESULT),"resultSets":[{
            "columns":[{"name":"[v]"}],"rows":[[{"kind":"integer","value":i.to_string()}]]
        }]})))}
    })).unwrap();
    for full in [true, false] {
        let reply = content(result.clone(), full);
        let body = &reply["structuredContent"];
        assert_eq!(body["status"], "degraded");
        assert_eq!(body["truncated"], full);
        assert_eq!(body["engine"]["finding"]["gap"], diagnostic);
        assert_eq!(reply["isError"], false);
        for (i, node) in body["engine"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let q = node["replay"]["query"].as_u64().unwrap() as usize;
            assert_eq!(
                body["engine"]["queries"][q]["resultSets"][0]["rows"][0][0]["value"],
                i.to_string()
            );
        }
        assert!(reply["content"][0]["text"].as_str().unwrap().len() <= MAX_RESULT);
    }
}

#[test]
fn oversized_iterator_returns_the_matched_witness_not_parallel_prefixes() {
    let large = json!({"kind":"string","value":"x".repeat(MAX_RESULT)});
    let node = |query| {
        json!({
            "expression":"[M]", "path":[], "span":{"source":{"kind":"dax"},"start":0,"end":3},
            "replay":{"query":query,"resultSet":0,"column":"[v]","rows":{"limit":2,"rowCount":"2","truncated":false}}
        })
    };
    let query = |a: Value, b: Value| {
        json!({"dax":"...","resultSets":[{
            "columns":[{"name":"[v]"}],"rows":[[a],[b]]
        }]})
    };
    let result = serde_json::from_value(json!({
        "status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "finding":{"kind":"difference","contexts":1,"iteration":[1,0]},
        "nodes":[node(0),node(1)],
        "queries":[query(large.clone(),json!({"kind":"blank"})),query(json!({"kind":"integer","value":"0"}),large)]}
    })).unwrap();
    let reply = content(result, false);
    let body = &reply["structuredContent"];
    assert_eq!(body["truncated"], true);
    let e = &body["engine"];
    assert_eq!(e["finding"]["iteration"], json!([0, 0]));
    assert_eq!(
        e["queries"][0]["resultSets"][0]["rows"],
        json!([[{"kind":"blank"}]])
    );
    assert_eq!(
        e["queries"][1]["resultSets"][0]["rows"],
        json!([[{"kind":"integer","value":"0"}]])
    );
    for node in e["nodes"].as_array().unwrap() {
        assert_eq!(node["replay"]["rows"]["truncated"], true);
        assert_eq!(node["replay"]["rows"]["rowCount"], "2");
    }
}

#[test]
fn oversized_explanation_keeps_a_closed_preorder_prefix() {
    let node = |query, parent| {
        json!({"expression":"[M]", "path":[], "parent":parent,
        "span":{"source":{"kind":"dax"},"start":0,"end":3},
        "replay":{"query":query,"resultSet":0,"column":"[v]"}})
    };
    let query = |n| {
        json!({"dax":"...","resultSets":[{"columns":[{"name":"[v]"}],
        "rows":[[{"kind":"string","value":"x".repeat(n)}]]}]})
    };
    let result = serde_json::from_value(json!({
        "status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "nodes":[node(1,None),node(0,Some(0))],"queries":[query(MAX_RESULT),query(1)]}
    }))
    .unwrap();
    let reply = content(result, false);
    let body = &reply["structuredContent"];
    assert_eq!(body["truncated"], true);
    assert_eq!(body["engine"]["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(body["engine"]["queries"][0], json!({}));
    assert_eq!(
        body["engine"]["queries"][1]["resultSets"],
        query(1)["resultSets"]
    );
}

#[test]
fn oversize_value_does_not_leave_a_success_without_its_evidence() {
    let mut result = Runner::new(DEFAULT_BUDGET).finish(Ok(()));
    let Outcome::Ok {
        engine: Some(engine),
    } = &mut result.outcome
    else {
        panic!()
    };
    engine.used.queries = 1;
    engine.queries.push(dax_contract::QueryResult {
        dax: "EVALUATE {1}".into(),
        result_sets: vec![dax_contract::ResultSet {
            columns: vec![dax_contract::Column {
                name: "[v]".into(),
                node_id: None,
            }],
            rows: vec![vec![dax_contract::Value::String("x".repeat(MAX_RESULT))]],
        }],
    });
    let reply = content(result, false);
    let body = &reply["structuredContent"];
    assert_eq!(body["status"], "refused");
    assert_eq!(body["truncated"], true);
    assert_eq!(body["engine"]["used"]["queries"], 1);
    assert!(body["engine"].get("queries").is_none());
    assert!(reply["content"][0]["text"].as_str().unwrap().len() <= MAX_RESULT);
}
