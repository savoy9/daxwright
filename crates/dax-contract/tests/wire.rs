use dax_contract::{CommandResult, Diagnostic, NodeId, Outcome, QueryCell, Value};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};

fn round_trip<T: DeserializeOwned + Serialize>(wire: Json) -> T {
    let decoded: T = serde_json::from_str(&wire.to_string()).unwrap();
    let encoded = serde_json::to_string(&decoded).unwrap();
    assert_eq!(serde_json::from_str::<Json>(&encoded).unwrap(), wire);
    decoded
}

#[test]
fn outcomes_require_explicit_truncation_and_explain_fallbacks_and_refusals() {
    for (status, exit) in [("ok", 0), ("degraded", 1), ("refused", 2)] {
        let mut wire = json!({"status": status, "diagnostics": [], "truncated": false});
        if status != "ok" {
            assert!(serde_json::from_value::<CommandResult>(wire.clone()).is_err());
            wire["reason"] = json!("No original query supplied");
        }
        let result = round_trip::<CommandResult>(wire.clone());
        assert_eq!(result.outcome.exit_code(), exit);
        wire.as_object_mut().unwrap().remove("truncated");
        assert!(serde_json::from_value::<CommandResult>(wire).is_err());
    }
}

#[test]
fn replay_keeps_overrides_and_result_order_and_reports_actual_usage() {
    let dax = "DEFINE\r\n MEASURE T[M] = 2\r\n MEASURE T[N] = [M]+1\r\n\
               EVALUATE ROW(\"n\", [N])\r\nEVALUATE ROW(\"m\", [M])\r\n";
    let node = NodeId::new("[M]+1", 1);
    let mut wire = json!({
        "status": "ok", "diagnostics": [], "truncated": true,
        "engine": {
            "budget": {"queries": 2, "rows": 1, "timeMs": 1000},
            "used": {"queries": 1, "rows": 1, "timeMs": 27},
            "queries": [{"dax": dax, "resultSets": [
                {"columns": [{"name": "[n]", "nodeId": node}],
                 "rows": [[{"kind": "integer", "value": "3"}]]},
                {"columns": [{"name": "[m]"}], "rows": []}
            ]}]
        }
    });
    let result = round_trip::<CommandResult>(wire.clone());
    let Outcome::Ok {
        engine: Some(report),
    } = result.outcome
    else {
        panic!("expected engine results");
    };
    assert_eq!(
        report.queries[0].result_sets[0].columns[0].node_id,
        Some(node)
    );

    wire["engine"]["identity"] =
        json!({"roles": ["East", "West"], "user": "viewer@example.invalid"});
    let result = round_trip::<CommandResult>(wire.clone());
    let log = format!("{result:?}");
    assert!(!log.contains("East") && !log.contains("viewer@example.invalid"));

    wire["status"] = json!("refused");
    wire["reason"] = json!("Deploy the calculated column first");
    assert!(serde_json::from_value::<CommandResult>(wire.clone()).is_err());
    wire["status"] = json!("degraded");
    wire["engine"]["queries"][0]
        .as_object_mut()
        .unwrap()
        .remove("dax");
    assert!(serde_json::from_value::<CommandResult>(wire).is_err());
}

#[test]
fn diagnostics_point_into_original_utf8_and_only_offer_safe_edits() {
    let text = "\u{feff}table T\r\n\tmeasure café noir = 1";
    let start = text.find("café").unwrap();
    let end = text.find(" =").unwrap();
    let diagnostic = round_trip::<Diagnostic>(json!({
        "code": "unquoted-name", "severity": "error", "message": "Quote the name",
        "span": {"source": {"kind": "tmdl", "path": "tables/T.tmdl"}, "start": start, "end": end},
        "fix": {"replacement": "'café noir'"}
    }));
    let span = diagnostic.span;
    let mut edited = text.to_owned();
    edited.replace_range(
        span.start as usize..span.end as usize,
        &diagnostic.fix.unwrap().replacement,
    );
    assert_eq!(edited, "\u{feff}table T\r\n\tmeasure 'café noir' = 1");

    round_trip::<Diagnostic>(json!({
        "code": "unknown-measure", "severity": "error", "message": "Unknown measure [X]",
        "span": {"source": {"kind": "dax"}, "start": 0, "end": 3}
    }));
}

#[test]
fn node_handles_distinguish_repetitions_and_changed_sources() {
    let text = "[M]+[M]";
    let handle = NodeId::for_source(text);
    let left = handle(1);
    assert_eq!(
        json!(left),
        "afddf964966293f36c0fbdd0091cfcdd1faa606455e9d5239ffa021f9130664d:1"
    );
    assert_eq!(left, NodeId::new(text, 1));
    assert_ne!(left, handle(2));
    assert_eq!(handle(2), NodeId::new(text, 2));
    assert_ne!(left, NodeId::new("[M]-[M]", 1));
}

#[test]
fn cell_selects_a_row_in_the_original_query_not_a_filter_context() {
    let mut wire = json!({
        "dax": "EVALUATE SUMMARIZECOLUMNS(Product[Category], \"value\", [Margin %])",
        "cell": {
            "resultSet": 0, "column": "[value]",
            "row": {"Product[Category]": {"kind": "string", "value": "Bikes"}}
        }
    });
    round_trip::<QueryCell>(wire.clone());
    wire["cell"]["filters"] = json!([]);
    assert!(serde_json::from_value::<QueryCell>(wire).is_err());
}

#[test]
fn scalars_survive_clients_that_read_json_numbers_as_doubles() {
    for n in [i64::MIN, -1, 9_007_199_254_740_993, i64::MAX] {
        for (kind, expected) in [
            ("integer", Value::Integer(n)),
            ("currency", Value::Currency(n)),
        ] {
            let wire = json!({"kind": kind, "value": n.to_string()});
            assert_eq!(round_trip::<Value>(wire), expected);
            assert!(serde_json::from_value::<Value>(json!({"kind": kind, "value": n})).is_err());
        }
    }
    for date in ["2024-02-29", "2024-02-29T23:59:59.1234567"] {
        assert_eq!(
            round_trip::<Value>(json!({"kind": "dateTime", "value": date})),
            Value::DateTime(date.into())
        );
    }
    let blank = round_trip::<Value>(json!({"kind": "blank"}));
    let empty = round_trip::<Value>(json!({"kind": "string", "value": ""}));
    assert_ne!(blank, empty);
    for n in [-0.0, 1.0000000000000002, f64::INFINITY, f64::NAN] {
        let Value::Double(decoded) = round_trip(json!({"kind": "double", "value": n.to_string()}))
        else {
            panic!("expected double");
        };
        assert_eq!(decoded.to_bits(), n.to_bits());
    }
}
