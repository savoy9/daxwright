use super::*;
use dax_contract::{Diagnostic, Severity, Source, SourceSpan};
use dax_live::{DEFAULT_BUDGET, Runner};
use std::sync::mpsc;
use std::time::Duration;

fn content(result: CommandResult, full: bool) -> Value {
    encode(command((result, full)).0, full)
}

#[test]
fn only_selected_cases_expand_files_and_share_a_size_limit() {
    let root = tempfile::tempdir().unwrap();
    let suite = json!({"cases":[
        {"id":"inline","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}}},
        {"id":"a","kind":"dev model","input":{"queryFile":"q.dax"},"expect":{"structure":{"minRows":1}}},
        {"id":"b","kind":"dev model","input":{"queryFile":"q.dax"},"expect":{"structure":{"minRows":1}}}
    ]});
    let reason = |suite: &Value, select: Value| {
        let cancel = Cancellation::default();
        cancel.cancel();
        let (result, _) = tools::call(
            None,
            Some(root.path()),
            &dax_live::ServiceCache::default(),
            &dax_test::suite::DuckDb::isolated(),
            json!({"name":"test","arguments":{"suite":suite,"select":select,"target":{"desktop":1}}}),
            cancel,
        ).unwrap();
        let Outcome::Refused { reason, .. } = result.outcome else {
            panic!()
        };
        reason
    };
    let selected = reason(&suite, json!(["inline"]));
    assert!(selected.to_lowercase().contains("cancelled"), "{selected}");
    std::fs::create_dir(root.path().join("tests")).unwrap();
    let saved = root.path().join("tests/cases.json");
    let nested = |file: &str| {
        let mut suite = suite.clone();
        suite["cases"][1]["input"]["queryFile"] = json!(file);
        std::fs::write(&saved, suite.to_string()).unwrap();
        reason(&json!("tests/cases.json"), json!(["a"]))
    };
    std::fs::write(root.path().join("q.dax"), "EVALUATE {1}").unwrap();
    assert!(nested("../q.dax").to_lowercase().contains("cancelled"));
    assert!(nested("../../q.dax").contains("relative path"));
    std::fs::write(root.path().join("q.dax"), vec![b' '; MAX_COLLECTED / 2 + 1]).unwrap();
    assert!(reason(&suite, json!([])).contains("16 MiB"));
}

#[test]
fn invalid_profile_modes_do_not_lookup_a_rayfin_connector() {
    for (options, expected) in [
        (json!({"runs":101}), "runs"),
        (json!({"rank":true,"compare":"EVALUATE {1}"}), "at most one"),
        (json!({"edits":true}), "TMDL"),
    ] {
        let mut args = options;
        args["target"] = json!({"rayfin":"sales"});
        args["query"] = json!("EVALUATE {1}");
        let error = tools::call(
            None,
            None,
            &dax_live::ServiceCache::default(),
            &dax_test::suite::DuckDb::isolated(),
            json!({"name":"profile","arguments":args}),
            Cancellation::default(),
        )
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn files_are_read_at_call_time_for_checks_comparisons_and_tests() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("q.dax");
    let cache = dax_live::ServiceCache::default();
    let db = dax_test::suite::DuckDb::isolated();
    let call = |name: &str, arguments: Value| {
        let cancel = Cancellation::default();
        if name != "check" {
            cancel.cancel();
        }
        tools::call(
            Some(Path::new("tests/impact/model")),
            Some(root.path()),
            &cache,
            &db,
            json!({"name":name,"arguments":arguments}),
            cancel,
        )
        .map(|(result, _)| result)
    };
    let input = json!({"queryFile":"q.dax"});
    std::fs::write(&file, "EVALUATE {[Total]}").unwrap();
    assert!(call("check", input.clone()).unwrap().diagnostics.is_empty());
    let suite = json!({"cases":[{"id":"q","kind":"dev model","input":input,"expect":{"structure":{"minRows":1}}}]});
    let test = call("test", json!({"target":{"desktop":1},"suite":suite})).unwrap();
    assert!(matches!(test.outcome, Outcome::Refused{reason,..} if reason.contains("cancelled")));
    std::fs::write(&file, "EVALUATE {@missing}").unwrap();
    let check = call("check", input).unwrap();
    assert_eq!(check.diagnostics[0].code, "missing-parameter");
    assert_eq!(
        check.diagnostics[0].span.source,
        Source::DaxFile {
            path: "q.dax".into()
        }
    );
    for (name, args) in [
        ("run", json!({"queryFile":"q.dax"})),
        (
            "equiv",
            json!({"queries":true,"leftFile":"q.dax","rightFile":"q.dax"}),
        ),
        (
            "probe",
            json!({"queryFile":"q.dax","cell":{"resultSet":0,"row":{},"column":"[Value]"},"node":"list"}),
        ),
        (
            "profile",
            json!({"queryFile":"q.dax","compareFile":"q.dax"}),
        ),
    ] {
        let mut args = args;
        args["target"] = json!({"desktop":1});
        let result = call(name, args).unwrap();
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "missing-parameter"),
            "{name}: {:?}",
            result.outcome
        );
    }
    for bad in [
        "../q.dax",
        r"..\q.dax",
        "q.dax:stream.dax",
        "q.txt",
        ".",
        "missing.dax",
    ] {
        assert!(call("check", json!({"queryFile":bad})).is_err());
    }
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        "EVALUATE {@missing}"
    );
}

#[cfg(unix)]
#[test]
fn query_paths_cannot_cross_a_link() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("q.dax"), "EVALUATE {1}").unwrap();
    for (source, alias) in [("q.dax", "link.dax"), (".", "sub")] {
        std::os::unix::fs::symlink(source, dir.path().join(alias)).unwrap();
    }
    for file in ["link.dax", "sub/q.dax"] {
        assert!(
            files::query(Some(dir.path()), file)
                .unwrap_err()
                .contains("links")
        );
    }
}

#[test]
fn cancelled_calls_report_only_actionable_trace_cleanup_failures_on_stderr() {
    let calls = Calls::default();
    let mut warnings = Vec::new();
    let recovery = dax_profile::TRACE_DELETE_FAILED;
    for reason in [
        "private engine details",
        recovery,
        &format!("Trace startup failed: private engine details. {recovery}"),
    ] {
        calls.start(&json!(1), true).unwrap();
        calls.cancel(&json!(1));
        send_reply(
            &json!(1),
            &calls,
            Ok(command((refused(reason.into()), false))),
            &Mutex::new(|_| panic!("cancelled call wrote to stdout")),
            &mut warnings,
        )
        .unwrap();
    }
    assert_eq!(
        String::from_utf8(warnings).unwrap(),
        format!("{recovery}\n{recovery}\n")
    );
}

#[test]
fn oversized_execution_budgets_are_argument_errors_before_execution() {
    let list = tools::list(Mode::Live);
    for (field, max) in tools::LIMITS {
        for tool in list["tools"].as_array().unwrap() {
            if let Some(schema) = tool["inputSchema"]["properties"].get(field) {
                assert_eq!(schema["maximum"], max, "{}: {field}", tool["name"]);
            }
        }
        let cancel = Cancellation::default();
        cancel.cancel();
        let result = tools::call(
            None,
            None,
            &dax_live::ServiceCache::default(),
            &dax_test::suite::DuckDb::isolated(),
            json!({"name":"equiv","arguments":{"target":{"desktop":1},
                "left":"1","right":"2", (field):max + 1}}),
            cancel,
        );
        assert!(matches!(result, Err(e) if e.contains(field)), "{field}");
    }
}

#[test]
fn a_pending_write_counts_toward_the_limit_and_a_queued_reply_can_be_cancelled() {
    let calls = Calls::default();
    let first = calls.start(&json!(0), false).unwrap();
    for i in 1..MAX_ACTIVE {
        calls.start(&json!(i), true).unwrap();
    }
    let output = Mutex::new(|reply: Value| {
        assert_eq!(reply["id"], 0);
        calls.cancel(&json!(0));
        assert!(!first.is_cancelled());
        let error = calls.start(&json!("extra"), false).err().unwrap();
        assert_eq!(error["error"]["code"], -32000);
        Ok(())
    });
    let mut warnings = Vec::new();
    std::thread::scope(|s| {
        let held = output.lock().unwrap();
        s.spawn(|| {
            send_reply(
                &json!(1),
                &calls,
                Ok(command((
                    refused(dax_profile::TRACE_DELETE_FAILED.into()),
                    false,
                ))),
                &output,
                &mut warnings,
            )
            .unwrap();
        });
        calls.cancel(&json!(1));
        drop(held);
    });
    assert_eq!(
        String::from_utf8(warnings).unwrap().trim(),
        dax_profile::TRACE_DELETE_FAILED
    );
    calls.start(&json!(1), false).unwrap();
    send_reply(
        &json!(0),
        &calls,
        Err("bad arguments".into()),
        &output,
        io::sink(),
    )
    .unwrap();
    calls.start(&json!("extra"), false).unwrap();
}

#[test]
fn oversized_check_keeps_located_findings_and_the_original_outcome() {
    let model = format!(
        "table T\n{}",
        (0..400)
            .map(|i| format!("\tmeasure M{i} = [Missing]\n"))
            .collect::<String>()
    );
    let load = dax_model::load_tmdl([("T.tmdl", model.as_str())]);
    let result = dax_semantics::check(&load, dax_semantics::Input::Model);
    let reply = content(result, false);
    let body = &reply["structuredContent"];
    assert_eq!(body["status"], "refused");
    assert_eq!(body["truncated"], true);
    assert_eq!(body["diagnostics"][0]["location"]["object"]["name"], "M0");
    assert!(reply["content"][0]["text"].as_str().unwrap().len() <= MAX_RESULT);
}

#[test]
fn oversized_full_comparison_cannot_publish_a_truncated_match() {
    let body = json!({"status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
            "queries":[{"dax":"x".repeat(MAX_RESULT),"resultSets":[]}],
            "comparison":{"summary":"Evidence, not proof.","verdict":"noDifferenceFound",
                "columns":[],"tolerance":0.0,"skipped":[],"pairs":[]}}});
    let reply = content(serde_json::from_value(body).unwrap(), true);
    assert_eq!(reply["structuredContent"]["status"], "refused");
    assert_eq!(reply["structuredContent"]["truncated"], true);
    assert!(!reply.to_string().contains("noDifferenceFound"));
}

#[test]
fn query_equiv_checks_every_parameter_set_without_a_folder() {
    let cancel = Cancellation::default();
    cancel.cancel();
    let (result, _) = tools::call(
        None,
        None,
        &dax_live::ServiceCache::default(),
        &dax_test::suite::DuckDb::isolated(),
        json!({"name":"equiv","arguments":{
            "target":{"desktop":1},"queries":true,"left":"EVALUATE {@p}","right":"EVALUATE {@p}",
            "columns":["[Value]"],"filters":["T[K] = 1"],"parameterSets":[{"p":{"kind":"integer","value":"1"}},{}]
        }}),
        cancel,
    ).unwrap();
    assert_eq!(result.diagnostics[0].code, "missing-parameter");
    assert!(matches!(result.outcome,Outcome::Refused{reason,..} if reason.contains("set 2")));
}

#[test]
fn live_check_without_a_folder_honors_cancellation_and_never_falls_back() {
    let cache = dax_live::ServiceCache::default();
    let call = |args| {
        let cancel = Cancellation::default();
        cancel.cancel();
        tools::call(
            None,
            None,
            &cache,
            &dax_test::suite::DuckDb::isolated(),
            json!({"name":"check","arguments":args}),
            cancel,
        )
    };
    for input in [
        json!({}),
        json!({"expression":"1"}),
        json!({"query":"EVALUATE {1}"}),
    ] {
        let mut args = input;
        args["target"] = json!({"desktop":12345});
        args["timeoutMs"] = json!(128);
        let (result, full) = call(args).unwrap();
        let reply = content(result, full);
        let body = &reply["structuredContent"];
        assert!(body["reason"].as_str().unwrap().contains("cancelled"));
        assert_eq!(body["engine"]["budget"]["timeMs"], 128);
        assert_eq!(body["engine"]["used"]["queries"], 0);
    }
    for invalid in [
        json!({"target":null}),
        json!({"target":{"desktop":0}}),
        json!({"target":{"desktop":1},"roles":["Reader"]}),
        json!({"target":{"desktop":1},"edits":true}),
        json!({"timeoutMs":123}),
    ] {
        assert!(call(invalid).is_err());
    }
}

#[test]
fn tests_refuse_unsupported_selections_before_connecting_and_confine_saved_suites() {
    let cache = dax_live::ServiceCache::default();
    let folder = Path::new("../dax-test/tests");
    let call = |folder, suite: Value, select: Value, full| {
        let cancel = Cancellation::default();
        cancel.cancel();
        let args = json!({"target":{"desktop":1},"suite":suite,"select":select,"full":full});
        tools::call(
            folder,
            folder,
            &cache,
            &dax_test::suite::DuckDb::isolated(),
            json!({"name":"test","arguments":args}),
            cancel,
        )
        .map(|(result, full)| content(result, full))
    };
    let saved = json!("dispatch.json");
    let reply = call(Some(folder), saved.clone(), json!([]), false).unwrap();
    assert_eq!(reply["isError"], true);
    let body = &reply["structuredContent"];
    assert_eq!(body["tests"]["notRun"], 5);
    assert_eq!(body["tests"]["source"], "deployed");
    assert_eq!(body["tests"]["injectedDefinitions"], 0);
    assert!(
        body["tests"]["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Snapshot")
    );
    let selected = call(Some(folder), saved.clone(), json!(["east"]), true).unwrap();
    assert!(
        selected["structuredContent"]["reason"]
            .as_str()
            .unwrap()
            .contains("cancelled")
    );
    assert_eq!(
        selected["structuredContent"]["tests"]["cases"][0]["verdict"],
        "notRun"
    );
    assert!(call(None, saved, json!([]), false).is_err());
    for path in [
        "../tests/dispatch.json",
        r"..\tests\dispatch.json",
        r"\outside.json",
        "data:stream.json",
        "file.txt",
    ] {
        assert!(call(Some(folder), json!(path), json!([]), false).is_err());
    }

    let mut case = json!({"id":"a","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}}});
    for (cache, reason) in [("cold", "--clear-cache"), ("warm", "cancelled")] {
        let mut performance = case.clone();
        performance["performance"] = json!({"cache":cache,"maxScans":0});
        let reply = call(None, json!({"cases":[performance]}), json!([]), true).unwrap();
        assert_eq!(reply["isError"], true);
        assert!(
            reply["structuredContent"]["reason"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{reply}"
        );
    }
    let mut suite = json!({"cases":[case]});
    case["kind"] = json!("fixture");
    case["id"] = json!("b");
    suite["cases"].as_array_mut().unwrap().push(case);
    let reply = call(None, suite, json!([]), false).unwrap();
    let body = &reply["structuredContent"];
    assert_eq!(reply["isError"], true);
    assert!(body["reason"].as_str().unwrap().contains("CLI"));
    assert_eq!(body["engine"]["used"]["queries"], 0);
    assert_eq!(body["tests"]["ran"], 0);
    assert_eq!(body["tests"]["passed"], 0);
    assert_eq!(body["tests"]["notRun"], 2);
    assert_eq!(body["tests"]["issues"][1]["verdict"], "notRun");
}

#[cfg(unix)]
#[test]
fn a_saved_suite_cannot_be_a_link_outside_the_startup_folder() {
    let folder = std::env::temp_dir().join(format!("daxwright-suite-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let link = folder.join("cases.json");
    std::os::unix::fs::symlink(
        Path::new("../dax-test/tests/dispatch.json")
            .canonicalize()
            .unwrap(),
        &link,
    )
    .unwrap();
    let cancel = Cancellation::default();
    cancel.cancel();
    let reply = tools::call(
        Some(&folder),
        Some(&folder),
        &dax_live::ServiceCache::default(),
        &dax_test::suite::DuckDb::isolated(),
        json!({"name":"test","arguments":{"target":{"desktop":1},"suite":"cases.json"}}),
        cancel,
    );
    std::fs::remove_file(link).unwrap();
    std::fs::remove_dir(folder).unwrap();
    assert!(matches!(reply, Err(reason) if reason.contains("link")));
}

#[test]
fn local_test_cancellation_precedes_file_loading() {
    let cancel = Cancellation::default();
    cancel.cancel();
    let (result, _) = tools::call(
        Some(Path::new(".")),
        Some(Path::new(".")),
        &dax_live::ServiceCache::default(),
        &dax_test::suite::DuckDb::isolated(),
        json!({"name":"test","arguments":{"target":{"duckdb":"missing.json"},"suite":"missing.json"}}),
        cancel,
    ).unwrap();
    assert!(
        matches!(result.outcome, Outcome::Refused { reason, .. } if reason.to_lowercase().contains("cancel"))
    );
}

#[test]
fn local_tests_require_a_folder_and_reject_live_options_and_fixture_paths() {
    let db = dax_test::suite::DuckDb::isolated();
    let cache = dax_live::ServiceCache::default();
    let call = |folder, args| {
        tools::call(
            folder,
            folder,
            &cache,
            &db,
            json!({"name":"test","arguments":args}),
            Cancellation::default(),
        )
    };
    let folder = Some(Path::new("../dax-test/tests"));
    let args = json!({"target":{"duckdb":{"tables":[]}},"suite":{"cases":[]}});
    assert!(call(None, args.clone()).is_err());
    for invalid in [
        json!({"edits":true}),
        json!({"roles":["Reader"]}),
        json!({"asUser":"private"}),
        json!({"target":{"duckdb":"data.json","desktop":1}}),
        json!({"target":{"duckdb":"data.json","semantics":"unknown"}}),
        json!({"maxQueries":0}),
    ] {
        let mut input = args.clone();
        input
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        assert!(call(folder, input).is_err());
    }
    let mut input = args;
    input["target"]["duckdb"] = json!("../tests/dispatch.json");
    let (result, _) = call(folder, input).unwrap();
    assert!(
        matches!(result.outcome, Outcome::Refused { reason, .. } if reason.contains("startup folder"))
    );
}

#[test]
fn oversized_fixture_defaults_keep_passing_counts_and_prioritize_case_warnings() {
    let names = vec!["x".repeat(80); 1000];
    let mut body = json!({"status":"ok","diagnostics":[],"truncated":false,
        "tests":{"source":"localDuckDb","injectedDefinitions":0,"comparisons":1,
        "cases":[{"id":"a","kind":"fixture","verdict":"passed","types":[],"message":"Matched."}],
        "fixtureDefaults":{"emptyTables":names,"blankColumns":{"T":names},"referencedBy":{"a":["T[K]"]}}}});
    for full in [false, true] {
        let reply = content(serde_json::from_value(body.clone()).unwrap(), full);
        let compact = &reply["structuredContent"];
        assert_eq!(compact["status"], "ok");
        assert_eq!(compact["truncated"], true);
        assert_eq!(compact["tests"]["passed"], 1);
        assert_eq!(
            compact["tests"]["fixtureDefaults"]["referencedBy"]["a"][0],
            "T[K]"
        );
        assert!(reply["content"][0]["text"].as_str().unwrap().len() <= MAX_RESULT);
    }
    body["tests"]["fixtureDefaults"]["referencedBy"]["a"] = json!(names);
    let reply = content(serde_json::from_value(body).unwrap(), false);
    assert_eq!(reply["structuredContent"]["tests"]["passed"], 1);
    assert_eq!(reply["structuredContent"]["truncated"], true);
}

#[test]
fn compact_tests_keep_failures_and_counts_even_when_full_evidence_overflows() {
    let mut body = json!({"status":"degraded","reason":"Test assertion failed.","diagnostics":[],"truncated":false,
    "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,"queries":[{"dax":"private","resultSets":[]}]},
    "tests":{"source":"edited","injectedDefinitions":2,"comparisons":2,"cases":[
        {"id":"a","kind":"dev model","verdict":"passed","types":[],"message":"Matched."},
        {"id":"b","kind":"dev model","verdict":"failed","types":[],"message":"Wrong type."}
    ]}});
    let full = content(serde_json::from_value(body.clone()).unwrap(), true);
    assert_eq!(full["structuredContent"], body);
    for full in [false, true] {
        if full {
            body["engine"]["queries"][0]["dax"] = json!("private".repeat(MAX_RESULT));
        }
        let reply = content(serde_json::from_value(body.clone()).unwrap(), full);
        let compact = &reply["structuredContent"];
        assert_eq!(compact["status"], "degraded");
        assert_eq!(reply["isError"], false);
        assert_eq!(compact["truncated"], full);
        assert_eq!(
            compact["tests"],
            json!({"source":"edited","injectedDefinitions":2,"ran":2,"passed":1,"failed":1,"notRun":0,
            "details":"Use select and full: true for actual rows. Keep results out of logs.",
            "issues":[{"id":"b","verdict":"failed","message":"Wrong type."}]})
        );
        assert!(!reply.to_string().contains("private"));
        assert!(matches!(
            serde_json::from_value::<McpResult>(compact.clone()).unwrap(),
            McpResult::Tests(_)
        ));
    }
}

#[test]
fn profile_checks_modes_and_budgets_before_connecting() {
    let cache = dax_live::ServiceCache::default();
    let call = |mut args: Value| {
        args["target"] = json!({"desktop":1});
        args["query"] = if args.get("equiv").is_some() {
            json!(r#"EVALUATE ROW("value", [__equiv])"#)
        } else {
            json!("EVALUATE {1}")
        };
        let cancel = Cancellation::default();
        cancel.cancel();
        tools::call(
            None,
            None,
            &cache,
            &dax_test::suite::DuckDb::isolated(),
            json!({"name":"profile","arguments":args}),
            cancel,
        )
    };
    for invalid in [
        json!({"roles":["Reader"]}),
        json!({"asUser":"reader"}),
        json!({"without":"x","compare":"x"}),
        json!({"rank":true,"without":"x"}),
        json!({"rank":true,"compare":"x"}),
        json!({"rank":true,"equiv":{"left":"1","right":"2"}}),
        json!({"equiv":{"left":"1"}}),
        json!({"equiv":{"left":"1","right":"2"},"edits":true}),
        json!({"edits":true}),
        json!({"clearCache":"true"}),
        json!({"details":"true"}),
        json!({"runs":0}),
    ] {
        assert!(call(invalid).is_err());
    }
    assert!(call(json!({"details":true})).unwrap().1);
    for mut args in [
        json!({"compare":"EVALUATE {2}"}),
        json!({"without":"x"}),
        json!({"equiv":{"left":"1","right":"2"}}),
    ] {
        args["maxQueries"] = json!(11);
        let (result, full) = call(args).unwrap();
        let reply = content(result, full);
        let body = &reply["structuredContent"];
        assert_eq!(reply["isError"], true);
        assert!(body["reason"].as_str().unwrap().contains("warm-ups"));
        assert_eq!(body["engine"]["budget"]["timeMs"], 45_000);
    }
    for args in [
        json!({"maxQueries":6}),
        json!({"rank":true,"maxQueries":4}),
        json!({"clearCache":true,"maxQueries":5}),
    ] {
        let (result, _) = call(args).unwrap();
        assert!(
            matches!(result.outcome, Outcome::Refused {reason, ..} if reason.contains("cancelled"))
        );
    }
}

#[test]
fn clean_eof_cancels_only_traced_suites_even_when_selection_finishes_late() {
    let calls = Calls::default();
    let ordinary = calls.start(&json!(1), false).unwrap();
    let early = calls.start(&json!(2), false).unwrap();
    let late = calls.start(&json!(3), false).unwrap();
    early.cancel_on_disconnect();
    calls.stop(false);
    late.cancel_on_disconnect();
    assert!(early.is_cancelled() && late.is_cancelled());
    assert!(!ordinary.is_cancelled());
}

#[test]
fn disconnect_interrupts_profiles_and_io_errors_interrupt_all_work() {
    for (name, failed) in [("profile", false), ("profile", true), ("run", true)] {
        let mut input = vec![
            Ok(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string()),
            Ok(json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string()),
            Ok(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name}}).to_string()),
        ];
        if failed {
            input.push(Err(io::Error::other("Disconnected")));
        }
        let result = serve_with(
            Mode::Live,
            input.into_iter(),
            |reply| {
                assert_eq!(reply["id"], 0);
                Ok(())
            },
            |_, cancel| {
                let start = std::time::Instant::now();
                while !cancel.is_cancelled() {
                    assert!(start.elapsed() < Duration::from_secs(3));
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(command((refused("Cancelled".into()), false)))
            },
        );
        assert_eq!(result.is_err(), failed);
    }
}

#[test]
fn compact_ranking_keeps_partial_evidence_but_not_storage_text() {
    let mut body = json!({"status":"degraded", "reason":"Query budget exhausted.",
    "truncated":true, "diagnostics":[], "engine":{
        "budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,"queries":[],
        "profile":{"cachePolicy":"warm","baseline":{"runs":[]},"ranking":{
            "complete":false,"note":"Not additive.","columns":[
                {"column":"a","measured":1,"savedMs":20,"savingAboveNoise":false,
                 "runs":[{"status":"measured","cache":"warm",
                    "timings":{"totalMs":30,"feMs":10,"seMs":20,"cpuMs":0,
                        "vertipaqCpuMs":0,"scans":1,"callbackScans":0,"cacheHits":0,"directQueryMs":0},
                    "topScans":[{"durationMs":20,"columns":[],"directQuery":false,
                        "moreColumns":false,"callback":false,"query":"private"}],
                    "warnings":[],"sourceQueryMs":[],
                    "plan":{"logicalLines":2,"physicalLines":3,"sourceTreeLines":0,"cacheNodes":1}}]},
                {"column":"b","measured":0,"reason":"Not tried."}
            ]}}}});
    for full in [false, true] {
        if full {
            body["engine"]["profile"]["ranking"]["columns"][0]["runs"][0]["topScans"][0]["query"] =
                json!("private".repeat(MAX_RESULT));
        }
        let reply = content(serde_json::from_value(body.clone()).unwrap(), full);
        assert!(!reply.to_string().contains("private"));
        let profile = &reply["structuredContent"]["engine"]["profile"];
        assert_eq!(profile["ranking"]["complete"], false);
        assert_eq!(profile["ranking"]["columns"][0]["savingAboveNoise"], false);
        assert_eq!(profile["ranking"]["columns"][1]["reason"], "Not tried.");
        assert_eq!(profile["used"], json!(DEFAULT_BUDGET));
    }
}

#[test]
fn compact_profile_preserves_noise_failures_and_slowest_scan_on_fallback() {
    let series = |total, duration| {
        let timings = json!({"totalMs":total,"feMs":10,"seMs":duration,"cpuMs":0,
            "vertipaqCpuMs":0,"scans":1,"callbackScans":1,"cacheHits":0,"directQueryMs":0});
        let run = json!({"status":"measured","cache":"warm","timings":timings,
            "topScans":[{"durationMs":duration,"columns":["'T'[x]"],"directQuery":false,
                         "moreColumns":false,"callback":true,"query":"private storage query"}],
            "warnings":["CallbackDataID"],"sourceQueryMs":[],
            "plan":{"logicalLines":2,"physicalLines":3,"sourceTreeLines":0,"cacheNodes":1}});
        json!({"runs":[run,run,run],"median":timings,"rangeMs":0})
    };
    let mut body = json!({"status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,"queries":[],
            "profile":{"cachePolicy":"Warm","baseline":series(50,40),
                       "candidate":series(20,10),"savedMs":30}}});
    let result: CommandResult = serde_json::from_value(body.clone()).unwrap();
    let full = content(result.clone(), true);
    assert_eq!(full["structuredContent"], json!(result));
    let compact = content(result, false);
    assert!(!compact.to_string().contains("private storage query"));
    let p = &compact["structuredContent"]["engine"]["profile"];
    assert_eq!(p["savingAboveNoise"], true);
    assert!(p.get("hint").is_none());
    assert_eq!(p["baseline"]["warnings"], json!(["CallbackDataID"]));
    assert_eq!(p["candidate"]["median"]["totalMs"], 20.0);
    assert!(p["baseline"].get("runs").is_none());
    body["status"] = json!("degraded");
    body["reason"] = json!("Timeout");
    let runs = &mut body["engine"]["profile"]["candidate"]["runs"];
    runs[1]["topScans"][0]["durationMs"] = json!(12);
    runs[1]["topScans"][0]["columns"] = json!(vec!["x".repeat(1024); 70]);
    runs[2] = json!({"status":"failed","cache":"warm","reason":"Timeout"});
    let reply = content(serde_json::from_value(body).unwrap(), true);
    assert!(!reply.to_string().contains("private storage query"));
    let body = &reply["structuredContent"];
    assert_eq!(
        serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap(),
        *body
    );
    assert_eq!(body["reason"], "Timeout");
    assert_eq!(body["truncated"], true);
    let p = &body["engine"]["profile"];
    assert_eq!(p["savingAboveNoise"], false);
    assert_eq!(p["savedMs"], 30.0);
    assert_eq!(p["candidate"]["measured"], 2);
    assert_eq!(p["candidate"]["failed"], 1);
    assert_eq!(p["candidate"]["slowestScan"]["durationMs"], 12);
    assert_eq!(p["candidate"]["slowestScan"]["moreColumns"], true);
}

#[test]
fn a_slow_call_does_not_block_ping_engine_errors_or_cancellation() {
    let (input, lines) = mpsc::channel::<Value>();
    let (output, replies) = mpsc::channel();
    let (started, running) = mpsc::channel();
    let wait = Duration::from_secs(5);
    std::thread::scope(|s| {
        s.spawn(move || {
            serve_with(
                Mode::Live,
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
                        return Ok(command((refused("Cancelled".into()), false)));
                    }
                    // A synthetic engine rejection, not a transport or parsing error.
                    let mut result = Runner::new(DEFAULT_BUDGET)
                        .finish(Err("The engine rejected the DAX. See diagnostics.".into()));
                    result.diagnostics.push(Diagnostic {
                        code: "engine-error".into(),
                        severity: Severity::Error,
                        message: "Unknown measure".into(),
                        location: None,
                        fix: None,
                        span: SourceSpan {
                            source: Source::Dax,
                            start: 0,
                            end: 1,
                        },
                    });
                    Ok(command((result, false)))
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
fn compact_live_check_keeps_coverage() {
    let counts = json!({"checked":{"queries":1},"skipped":{}});
    let result = serde_json::from_value(json!({
        "status":"ok", "truncated":false, "diagnostics":[], "coverage":counts,
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,"queries":[]}
    }))
    .unwrap();
    let reply = content(result, false);
    assert_eq!(reply["structuredContent"]["coverage"], counts);
}

#[test]
fn compact_answers_keep_typed_rows_and_full_replays_are_opt_in() {
    let result: CommandResult = serde_json::from_value(json!({
        "status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "fingerprints":{"meaning":"Text, not results.","input":dax_live::Dax::Query("EVALUATE {1}").fingerprint()},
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
        body["engine"]["fingerprints"]["input"]["sourceKind"],
        "query"
    );
    assert_eq!(
        body["engine"]["fingerprints"],
        full["structuredContent"]["engine"]["fingerprints"]
    );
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
fn oversized_comparison_cannot_drop_the_last_counterexample() {
    let query = |n| {
        json!({"dax":"...","resultSets":[{"columns":[{"name":"[v]"}],
        "rows":[[{"kind":"string","value":"x".repeat(n)}]]}]})
    };
    let result = serde_json::from_value(json!({
        "status":"degraded","reason":"Different","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "queries":[query(MAX_RESULT),query(1)],
        "comparison":{"verdict":"different","summary":"Different","tolerance":0,"columns":[],"skipped":[],
        "pairs":[{"subject":"expressions","left":0,"right":1,"coverage":[],"differences":1,
            "firstDifferences":[{"kind":"value","resultSet":0,"leftRow":0,"rightRow":0}]}]}}
    })).unwrap();
    assert_eq!(
        content(result, false)["structuredContent"]["status"],
        "refused"
    );
}

#[test]
fn shortening_a_shared_scalar_replay_keeps_only_cited_columns() {
    let node = |column: &str| {
        json!({"expression":"1", "path":[],
        "span":{"source":{"kind":"dax"},"start":0,"end":1},
        "replay":{"query":0,"resultSet":1,"column":column}})
    };
    let result = serde_json::from_value(json!({
        "status":"ok","truncated":false,"diagnostics":[],
        "engine":{"budget":DEFAULT_BUDGET,"used":DEFAULT_BUDGET,
        "nodes":[node("[root]"),node("[other]")],"queries":[{"dax":"...",
        "resultSets":[{"columns":[],"rows":[]},{"columns":[{"name":"[other]"},{"name":"[root]"}],
        "rows":[[{"kind":"string","value":"x".repeat(MAX_RESULT)},{"kind":"integer","value":"1"}]]}]}]}
    })).unwrap();
    let reply = content(result, false);
    let set = &reply["structuredContent"]["engine"]["queries"][0]["resultSets"][1];
    assert_eq!(set["columns"], json!([{"name":"[root]"}]));
    assert_eq!(set["rows"], json!([[{"kind":"integer","value":"1"}]]));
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
