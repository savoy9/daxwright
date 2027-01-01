use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

const LAB: &str = "../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition";

fn request(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params})
}

fn session(requests: &[Value]) -> Vec<Value> {
    session_with(&[LAB], requests)
}

fn call(id: u32, name: &str, arguments: Value) -> Value {
    request(id, "tools/call", json!({"name":name,"arguments":arguments}))
}

#[test]
fn deploy_time_names_are_partial_in_both_front_ends() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("definition");
    fs::create_dir(&folder).unwrap();
    let model = folder.to_str().unwrap();
    fs::write(folder.join("T.tmdl"), "table T\n\tmeasure Amount = [Net PM] + [NET pm] + SUM('Stage A'[Cost])\n\tmeasure Total = [Amount]\n").unwrap();
    fs::write(
        dir.path().join("daxwright.external.json"),
        r#"{"tables":["Stage *"],"measures":["* PM"]}"#,
    )
    .unwrap();
    let replies = session_with(
        &["--offline", model],
        &[
            call(1, "check", json!({})),
            call(2, "check", json!({"strict":true})),
            call(3, "check", json!({"lint":true})),
            call(4, "impact", json!({"object":"[Net PM]","full":true})),
            call(5, "impact", json!({"object":"table:Stage A","full":true})),
        ],
    );
    let run = |args: &[&str], code| {
        let output = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args(args)
            .output()
            .unwrap();
        let body = serde_json::from_slice::<Value>(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{body}");
        body
    };
    let check = run(&["check", model], 1);
    assert_eq!(
        check["coverage"],
        json!({"checked":{"measures":1},"skipped":{},"partial":{"measures":1},"externalReferences":3})
    );
    assert_eq!(check["diagnostics"].as_array().unwrap().len(), 3);
    for d in check["diagnostics"].as_array().unwrap() {
        assert_eq!(d["code"], "external-reference");
        assert_eq!(d["location"]["object"]["name"], "Amount");
    }
    assert!(
        check["diagnostics"][2]["message"]
            .as_str()
            .unwrap()
            .contains("'Stage A'[Cost]")
    );
    let strict = run(&["check", model, "--strict"], 2);
    assert_eq!(strict["diagnostics"][0]["code"], "unknown-member");
    let lint = run(&["lint", model], 1);
    let measure = run(&["impact", model, "[Net PM]"], 1);
    let table = run(&["impact", model, "table:Stage A"], 1);
    for (reply, expected) in replies
        .iter()
        .zip([&check, &strict, &lint, &measure, &table])
    {
        assert_eq!(reply["result"]["structuredContent"], *expected, "{reply}");
    }
    for (result, kind, count) in [
        (&measure, "externalMeasure", 2),
        (&table, "externalTable", 1),
    ] {
        assert_eq!(result["selected"]["kind"], kind);
        let now = &result["current"];
        assert_eq!(now["externalReferences"], 3);
        assert_eq!(now["notAnalysed"].as_array().unwrap().len(), 3);
        let uses = now["dependents"].as_array().unwrap();
        assert_eq!(uses.len(), 2);
        assert_eq!(uses[0]["object"]["name"], "Amount");
        assert_eq!(uses[0]["references"].as_array().unwrap().len(), count);
        assert_eq!(uses[0]["references"][0]["via"], "external");
        assert_eq!(uses[1]["direct"], false);
    }
    let refused = run(&["rename", model, "[Total]", "Other", "--write"], 2);
    assert!(
        refused["reason"]
            .as_str()
            .unwrap()
            .contains("daxwright.external.json")
    );
    let refused = run(&["equiv", "--desktop", "1", "[Total]", "--edits", model], 2);
    assert!(
        refused["reason"]
            .as_str()
            .unwrap()
            .contains("generated model"),
        "{refused}"
    );
}

#[test]
fn impact_traces_queries_tests_and_both_model_versions_without_a_live_target() {
    let replies = session_with(
        &["--offline", "tests/impact/model", "--root", "tests/impact"],
        &[
            call(
                1,
                "impact",
                json!({"object":"[Total]","queries":["app"],"suites":["suite.json"]}),
            ),
            call(
                2,
                "impact",
                json!({"against":"model","queries":["new-app"],"againstQueries":["old-app"]}),
            ),
            call(3, "impact", json!({"object":"[Total]","git":"HEAD"})),
            call(4, "impact", json!({"git":"HEAD","target":{"desktop":1}})),
            call(
                5,
                "impact",
                json!({"object":"[Total]","queries":["../impact/app"]}),
            ),
            call(
                6,
                "impact",
                json!({"against":"model","againstQueries":["app"]}),
            ),
        ],
    );
    let report = &replies[0]["result"]["structuredContent"];
    assert_eq!(report["status"], "ok");
    assert_eq!(report["queryFiles"], 2);
    assert_eq!(report["testSuites"], 1);
    assert!(
        report["current"]["dependents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["object"]["name"]
                .as_str()
                .unwrap()
                .ends_with("totals.dax")
                && d["direct"] == false)
    );
    assert!(
        report["current"]["suggestedTests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "file")
    );
    let diff = &replies[1]["result"]["structuredContent"];
    assert_eq!(diff["status"], "degraded");
    assert!(diff["before"].is_object());
    assert!(
        diff["queryOutputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["change"]["status"] == "unknown")
    );
    for reply in &replies[2..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
}

#[test]
fn impact_matches_cli_sizes_and_reports_and_bounds_both_samples() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = root.join("One.Report").join("definition");
    fs::create_dir_all(&folder).unwrap();
    let stats = root.join("current.vpax");
    let mut zip = zip::ZipWriter::new(fs::File::create(&stats).unwrap());
    zip.start_file("DaxModel.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(br#"{"ExtractionDate":"2026-01-01","Tables":[{"TableName":"T","Columns":[{"ColumnName":"K","TotalSize":42}]}]}"#).unwrap();
    zip.finish().unwrap();
    let mut model = String::from("table T\n\tcolumn K\n\tmeasure M = SUM(T[K])\n");
    let mut fields = vec!["K".to_owned()];
    let write = |model: &str, columns: &[String]| {
        fs::write(root.join("model.tmdl"), model).unwrap();
        let fields: Vec<_> = columns
            .iter()
            .map(|name| {
                json!({
                    "Column":{"Expression":{"SourceRef":{"Entity":"T"}},"Property":name}
                })
            })
            .collect();
        fs::write(
            folder.join("report.json"),
            json!({"fields":fields}).to_string(),
        )
        .unwrap();
    };
    write(&model, &fields);
    let options = ["--offline", root.to_str().unwrap()];
    let mut args = json!({"object":"T[K]","stats":"current.vpax","reports":["One.Report"]});
    let reply = session_with(&options, &[call(1, "impact", args.clone())]);
    let cli = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .args(["impact", options[1], "T[K]", "--stats"])
        .arg(&stats)
        .arg("--reports")
        .arg(root.join("One.Report"))
        .output()
        .unwrap();
    assert!(cli.status.success());
    let body = &reply[0]["result"]["structuredContent"];
    assert_eq!(body, &serde_json::from_slice::<Value>(&cli.stdout).unwrap());
    assert_eq!(body["current"]["sizes"]["objects"][0]["bytes"], 42);
    assert_eq!(body["reports"][0]["references"][0]["target"]["name"], "K");

    for i in 0..400 {
        model.push_str(&format!("\tcolumn C{i} = T[K] + {i}\n"));
        fields.push(format!("C{i}"));
    }
    model.push_str("\tmeasure Gap = [Unknown]\n");
    fields.push("Missing".into());
    write(&model, &fields);
    let cases: Vec<_> = (0..3)
        .map(|i| json!({"id":format!("case{i}"),"input":{"query":"EVALUATE {[M]}"}}))
        .collect();
    fs::write(root.join("suite.json"), json!({"cases":cases}).to_string()).unwrap();
    args["suites"] = json!(["suite.json"]);
    let short = call(1, "impact", args.clone());
    args["full"] = json!(true);
    let replies = session_with(&options, &[short, call(2, "impact", args)]);
    for (reply, limit) in replies.iter().zip([8192, 65536]) {
        let body = &reply["result"]["structuredContent"];
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.len() <= limit);
        assert_eq!(body["truncated"], true);
        assert_eq!(body["status"], "degraded");
        assert_eq!(body["totals"]["/reports/0/references"], 401);
        assert_eq!(body["totals"]["/current/sizes/objects"], 402);
        assert_eq!(
            body["current"]["suggestedTests"].as_array().unwrap().len(),
            3
        );
        assert_eq!(body["current"]["notAnalysed"][0]["object"]["name"], "Gap");
        assert!(
            body["reports"][0]["notAnalysed"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("Missing")
        );
    }
}

#[test]
fn impact_preserves_report_gaps_when_sampling_many_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("model.tmdl"), "table T\n\tmeasure M = 1\n").unwrap();
    let mut reports = Vec::new();
    for i in 0..100 {
        let name = format!("R{i}.Report");
        let folder = root.join(&name).join("definition");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("report.json"),
            r#"{"Measure":{"Expression":{"SourceRef":{"Entity":"T"}},"Property":"M"}}"#,
        )
        .unwrap();
        reports.push(name);
    }
    reports.push("Z.Missing".into());
    let reply = session_with(
        &[root.to_str().unwrap()],
        &[call(1, "impact", json!({"object":"[M]","reports":reports}))],
    );
    let body = &reply[0]["result"]["structuredContent"];
    assert_eq!(body["totals"]["/reports"], 101);
    assert_eq!(body["status"], "degraded");
    assert!(
        body["reports"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("Z.Missing")
    );
    assert!(
        !body["reports"][0]["notAnalysed"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn impact_requires_root_relative_report_and_stats_paths_and_leaves_growth_to_cli() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let replies = session_with(
        &["tests/impact/model", "--root", root.to_str().unwrap()],
        &[
            call(
                1,
                "impact",
                json!({"object":"[Total]","stats":"../outside.vpax"}),
            ),
            call(
                2,
                "impact",
                json!({"object":"[Total]","stats":root.join("a.vpax")}),
            ),
            call(
                3,
                "impact",
                json!({"object":"[Total]","reports":["../outside"]}),
            ),
            call(4, "impact", json!({"object":"[Total]","reports":[root]})),
            call(5, "impact", json!({"against":"older","maxGrowthBytes":1})),
        ],
    );
    for reply in replies {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
}

#[cfg(any(unix, windows))]
#[test]
fn impact_does_not_follow_a_link_to_a_report_definition() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    let outside = dir.path().join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("report.json"), "{}").unwrap();
    let link = root.join("definition");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(windows)]
    assert!(
        Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap()
            .status
            .success()
    );
    let replies = session_with(
        &["tests/impact/model", "--root", root.to_str().unwrap()],
        &[
            call(1, "impact", json!({"object":"[Total]","reports":["."]})),
            call(
                2,
                "impact",
                json!({"object":"[Total]","reports":["definition"]}),
            ),
            call(
                3,
                "impact",
                json!({"object":"[Total]","stats":"definition/a.vpax"}),
            ),
        ],
    );
    let body = &replies[0]["result"]["structuredContent"];
    assert_eq!(body["status"], "degraded");
    assert_eq!(body["reports"][0]["files"], 0);
    for reply in &replies[1..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
}

#[test]
fn impact_accepts_git_revision_syntax_but_not_options() {
    let replies = session_with(
        &["--offline", "tests/impact/model"],
        &[
            call(1, "impact", json!({"git":"HEAD^{commit}"})),
            call(2, "impact", json!({"git":"-x"})),
        ],
    );
    assert!(
        replies[0]["result"]["structuredContent"]["before"].is_object(),
        "{replies:?}"
    );
    assert_eq!(replies[1]["error"]["code"], -32602);
}

#[test]
fn impact_refuses_oversized_files_and_combined_scans() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mib = 1024 * 1024;
    std::fs::create_dir(root.join("queries")).unwrap();
    std::fs::File::create(root.join("large.dax"))
        .unwrap()
        .set_len(16 * mib + 1)
        .unwrap();
    std::fs::write(
        root.join("suite.json"),
        r#"{"cases":[{"id":"large","input":{"queryFile":"large.dax"}}]}"#,
    )
    .unwrap();
    for i in 0..4 {
        std::fs::File::create(root.join(format!("queries/{i}.dax")))
            .unwrap()
            .set_len(16 * mib)
            .unwrap();
    }
    let replies = session_with(
        &[
            "--offline",
            "tests/impact/model",
            "--root",
            root.to_str().unwrap(),
        ],
        &[
            call(
                1,
                "impact",
                json!({"object":"[Total]","suites":["suite.json"]}),
            ),
            call(
                2,
                "impact",
                json!({"object":"[Total]","queries":["queries"]}),
            ),
        ],
    );
    for reply in replies {
        let body = &reply["result"]["structuredContent"];
        assert_eq!(body["status"], "refused", "{reply}");
        assert!(body["reason"].as_str().unwrap().contains("64 MiB"));
    }
}

#[test]
fn impact_shortens_large_evidence_without_losing_gaps() {
    let root = tempfile::tempdir().unwrap();
    let mut model = String::from("table T\n\tmeasure M = 1\n\tmeasure Gap = [Missing]\n");
    for i in 0..70 {
        let source = if i < 3 { "M" } else { "N0" };
        model.push_str(&format!("\tmeasure N{i} = [{source}]\n"));
    }
    std::fs::write(root.path().join("t.tmdl"), model).unwrap();
    let cases: Vec<_> = (0..4)
        .map(|i| json!({"id":format!("case{i}"), "input":{"query":"EVALUATE {[M]}"}}))
        .collect();
    std::fs::write(
        root.path().join("suite.json"),
        json!({"cases":cases}).to_string(),
    )
    .unwrap();
    let replies = session_with(
        &[root.path().to_str().unwrap()],
        &[
            call(1, "impact", json!({"object":"[M]","suites":["suite.json"]})),
            call(
                2,
                "impact",
                json!({"object":"[M]","suites":["suite.json"],"full":true}),
            ),
        ],
    );
    for (i, reply) in replies.iter().enumerate() {
        let body = &reply["result"]["structuredContent"];
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *body);
        assert!(text.len() <= [8192, 65536][i]);
        assert_eq!(body["status"], "degraded");
        assert_eq!(body["truncated"], i == 0);
        assert_eq!(body["current"]["notAnalysed"][0]["object"]["name"], "Gap");
        let count = body["current"]["dependents"].as_array().unwrap().len();
        assert!(count > 0);
        assert_eq!(count == 70, i == 1);
        assert_eq!(
            body["current"]["suggestedTests"].as_array().unwrap().len(),
            4
        );
        if i == 0 {
            assert_eq!(body["totals"]["/current/dependents"], 70);
            assert!(
                body["current"]["dependents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .take(3)
                    .all(|d| d["direct"] == true)
            );
        }
    }
}

#[test]
fn query_files_work_with_saved_names_and_are_not_implicit_targets() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("query.dax");
    std::fs::write(&file, "EVALUATE TOPN(@n, Dispatch, Dispatch[Units])").unwrap();
    let check = call(
        1,
        "check",
        json!({"queryFile":"query.dax","parameters":{"n":{"kind":"integer","value":"2"}}}),
    );
    let schema = "../../fixtures/app/schema.json";
    let replies = session_with(
        &["--offline", schema, "--root", root.path().to_str().unwrap()],
        &[
            check.clone(),
            call(
                2,
                "check",
                json!({"queryFile":"query.dax","query":"EVALUATE {1}"}),
            ),
            call(
                3,
                "check",
                json!({"queryFile":"query.dax","target":{"rayfin":"demo"}}),
            ),
            call(4, "check", json!({"queryFile":file})),
        ],
    );
    assert_eq!(
        replies[0]["result"]["structuredContent"]["status"],
        "degraded"
    );
    assert_eq!(
        replies[0]["result"]["structuredContent"]["diagnostics"],
        json!([])
    );
    for reply in &replies[1..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(
        session_with(&["--offline", schema], &[check])[0]["error"]["code"],
        -32602
    );
}

#[test]
fn saved_suite_references_cannot_leave_the_impact_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(root.join("inside.dax"), "EVALUATE {[Total]}").unwrap();
    std::fs::write(dir.path().join("outside.dax"), "EVALUATE {[Total]}").unwrap();
    std::fs::write(
        root.join("tests/cases.json"),
        r#"{"cases":[{"id":"outside","input":{"queryFile":"../../outside.dax"}},{"id":"inside","input":{"queryFile":"../inside.dax"}}]}"#,
    )
    .unwrap();
    let replies = session_with(
        &["tests/impact/model", "--root", root.to_str().unwrap()],
        &[call(
            1,
            "impact",
            json!({"object":"[Total]","suites":["tests/cases.json"]}),
        )],
    );
    let body = &replies[0]["result"]["structuredContent"];
    assert_eq!(body["status"], "degraded");
    let cases = body["current"]["suggestedTests"].as_array().unwrap();
    let case = cases.iter().find(|c| c["id"] == "outside").unwrap();
    assert!(
        cases
            .iter()
            .any(|c| c["id"] == "inside" && c["notAnalysed"].is_null())
    );
    assert!(
        case["notAnalysed"]
            .as_str()
            .unwrap()
            .contains("relative path")
    );
    assert_eq!(case["references"], json!([]));
}

fn session_with(options: &[&str], requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .arg("mcp")
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
    assert!(out.stderr.is_empty());
    let lines = String::from_utf8(out.stdout).unwrap();
    let mut replies: Vec<Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.len() + 1);
    assert_eq!(replies.remove(0)["result"]["protocolVersion"], "2025-06-18");
    replies.sort_by_key(|reply| reply["id"].as_u64().unwrap());
    for (req, reply) in requests.iter().zip(&replies) {
        assert_eq!(reply["id"], req["id"]);
        assert_eq!(reply["jsonrpc"], "2.0");
    }
    replies
}

#[test]
fn offline_bim_checks_and_looks_up_the_startup_model() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("model.bim");
    std::fs::write(&path, r#"{"model":{"tables":[{"name":"Sale","measures":[{"name":"Revenue","expression":"1"}]}]}}"#).unwrap();
    let replies = session_with(
        &["--offline", path.to_str().unwrap()],
        &[
            request(
                1,
                "tools/call",
                json!({"name":"check","arguments":{"expression":"[Revenue]"}}),
            ),
            request(
                2,
                "tools/call",
                json!({"name":"lookup","arguments":{"name":"Revenue"}}),
            ),
        ],
    );
    assert_eq!(replies[0]["result"]["structuredContent"]["status"], "ok");
    assert_eq!(
        replies[1]["result"]["structuredContent"]["objects"][0]["expression"],
        "1"
    );
}

#[test]
fn offline_schema_only_advertises_and_accepts_query_checks() {
    let replies = session_with(
        &["--offline", "../../fixtures/app/schema.json"],
        &[
            request(1, "tools/list", json!({})),
            request(
                2,
                "tools/call",
                json!({"name":"check","arguments":{
                    "query":"EVALUATE TOPN(@n, Dispatch, Dispatch[Units])",
                    "parameters":{"n":{"kind":"integer","value":"2"}}
                }}),
            ),
            request(3, "tools/call", json!({"name":"lookup","arguments":{}})),
            request(
                4,
                "tools/call",
                json!({"name":"check","arguments":{"query":"EVALUATE Parts","target":{"desktop":1}}}),
            ),
            request(5, "tools/call", json!({"name":"check","arguments":{}})),
        ],
    );
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["queryFile"]["type"],
        "string"
    );
    assert_eq!(
        tools[0]["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .len(),
        3
    );
    let result = &replies[1]["result"]["structuredContent"];
    assert_eq!(result["status"], "degraded");
    assert_eq!(result["diagnostics"], json!([]));
    assert!(result.get("engine").is_none());
    for reply in &replies[2..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
}

#[test]
fn offline_mode_limits_both_discovery_and_invocation() {
    let replies = session_with(
        &["--offline", LAB],
        &[
            request(1, "tools/list", json!({})),
            request(
                2,
                "tools/call",
                json!({"name":"check","arguments":{"expression":"[Billed]"}}),
            ),
            request(
                3,
                "tools/call",
                json!({"name":"check","arguments":{"target":{"desktop":1}}}),
            ),
            request(
                4,
                "tools/call",
                json!({"name":"run","arguments":{"target":{"desktop":1},"expression":"1"}}),
            ),
            request(
                5,
                "tools/call",
                json!({"name":"test","arguments":{"target":{"duckdb":{"tables":[]}},"suite":"cases.json"}}),
            ),
        ],
    );
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["openWorldHint"] == false
                && t["inputSchema"]["properties"].get("target").is_none())
    );
    assert_eq!(replies[1]["result"]["structuredContent"]["status"], "ok");
    for reply in &replies[2..] {
        assert_eq!(reply["error"]["code"], -32602);
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Offline")
        );
    }
}

#[test]
fn offline_check_reports_broken_calls_and_strict_catalog_gaps() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("functions.tmdl"),
        "function 'Local.Two' = (a,b) => a+b\n",
    )
    .unwrap();
    let replies = session_with(
        &["--offline", root.path().to_str().unwrap()],
        &[
            request(
                1,
                "tools/call",
                json!({"name":"check","arguments":{"expression":"Local.Two(1)"}}),
            ),
            request(
                2,
                "tools/call",
                json!({"name":"check","arguments":{"expression":"Local.Gone(1)"}}),
            ),
            request(
                3,
                "tools/call",
                json!({"name":"check","arguments":{"expression":"FutureFunction()", "strict":true}}),
            ),
        ],
    );
    for (reply, code) in
        replies
            .iter()
            .zip(["argument-count", "unknown-function", "unknown-function"])
    {
        assert_eq!(reply["result"]["isError"], true);
        let body = &reply["result"]["structuredContent"];
        assert_eq!(body["diagnostics"][0]["code"], code);
        assert_eq!(
            body["coverage"],
            json!({"checked":{"expressions":1},"skipped":{}})
        );
    }
}

#[test]
fn lint_is_explicit_and_folder_only() {
    let expression = "EVALUATEANDLOG([Billed])";
    let requests = [
        request(
            1,
            "tools/call",
            json!({"name":"check","arguments":{"expression":expression}}),
        ),
        request(
            2,
            "tools/call",
            json!({"name":"check","arguments":{"expression":expression,"lint":true}}),
        ),
        request(
            3,
            "tools/call",
            json!({"name":"check","arguments":{"target":{"desktop":1},"lint":true}}),
        ),
    ];
    for options in [&[LAB][..], &["--offline", LAB]] {
        let results = session_with(options, &requests);
        assert_eq!(
            results[0]["result"]["structuredContent"]["diagnostics"],
            json!([])
        );
        assert_eq!(
            results[1]["result"]["structuredContent"]["diagnostics"][0]["code"],
            "evaluateandlog"
        );
        assert_eq!(results[2]["error"]["code"], -32602);
    }
}

#[test]
fn check_reports_limited_assistance_in_both_mcp_encodings() {
    let query = "EVALUATE {1 + }\n".repeat(40);
    let replies = session(&[request(
        1,
        "tools/call",
        json!({"name":"check","arguments":{"query":query}}),
    )]);
    let result = &replies[0]["result"];
    let check = &result["structuredContent"];
    assert_eq!(check["truncated"], true);
    assert_eq!(check["diagnostics"].as_array().unwrap().len(), 40);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), check);
}

#[test]
fn parameter_errors_are_reported_before_live_execution() {
    let values = json!({"p":{"kind":"integer","value":"42"}});
    let replies = session(&[
        request(
            1,
            "tools/call",
            json!({"name":"check","arguments":{"query":"EVALUATE { @P }","parameters":values}}),
        ),
        request(
            2,
            "tools/call",
            json!({"name":"run","arguments":{"target":{"desktop":1},"query":"EVALUATE { @q }","parameters":values}}),
        ),
        request(
            3,
            "tools/call",
            json!({"name":"check","arguments":{"query":"EVALUATE { @p }","parameters":{"p":[1,2]}}}),
        ),
    ]);
    assert_eq!(replies[0]["result"]["structuredContent"]["status"], "ok");
    let result = &replies[1]["result"]["structuredContent"];
    assert_eq!(result["status"], "refused");
    assert_eq!(result["diagnostics"][0]["code"], "missing-parameter");
    assert_eq!(result["diagnostics"][1]["code"], "unused-parameter");
    assert_eq!(replies[2]["error"]["code"], -32602);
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
            json!({"expression":"VAR x=1 ABS(x)"}),
            vec!["--expression", "VAR x=1 ABS(x)"],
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
    let names = [
        "check",
        "lookup",
        "impact",
        "run",
        "test",
        "equiv",
        "probe",
        "explain",
        "diverge",
        "why_blank",
        "profile",
    ];
    assert_eq!(tools.len(), names.len());
    // Before compact discovery, descriptions + inputs cost 23,918 characters.
    let mut size = 0;
    for (tool, name) in tools.iter().zip(names) {
        assert_eq!(tool["name"], name);
        assert!(tool.get("outputSchema").is_none());
        let schema = &tool["inputSchema"];
        size += tool["description"].as_str().unwrap().chars().count()
            + schema.to_string().chars().count();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert!(!schema.to_string().contains("\"$ref\""));
        let live = !matches!(name, "lookup" | "impact");
        assert_eq!(
            tool["annotations"],
            json!({"readOnlyHint":!matches!(name,"profile"|"test"),"openWorldHint":live})
        );
        if live {
            assert_eq!(
                schema["required"]
                    .as_array()
                    .is_some_and(|fields| fields.contains(&json!("target"))),
                name != "check"
            );
            for field in ["target", "timeoutMs", "full"] {
                assert!(schema["properties"].get(field).is_some(), "{name}: {field}");
            }
            for field in ["maxRows", "edits"] {
                assert_eq!(schema["properties"].get(field).is_some(), name != "check");
            }
            assert_eq!(
                schema["properties"].get("parameters").is_some(),
                !matches!(name, "test" | "equiv" | "diverge")
            );
            for field in ["roles", "asUser"] {
                assert_eq!(
                    schema["properties"].get(field).is_some(),
                    !matches!(name, "profile" | "check")
                );
            }
            let target = schema["properties"]["target"]["description"]
                .as_str()
                .unwrap();
            assert!(target.contains("desktop") && target.contains("powerbi://"));
            assert_eq!(target.contains("duckdb"), name == "test");
            if matches!(name, "equiv" | "diverge" | "profile") {
                assert!(schema.to_string().contains("[__equiv]"));
            }
            if let Some(cell) = schema["properties"].get("cell") {
                let example = cell["description"].as_str().unwrap();
                for key in ["resultSet", "row", "column", "kind", "value"] {
                    assert!(example.contains(key), "{name}: {key}");
                }
            }
            if name == "profile" {
                assert_eq!(schema["properties"]["rank"]["type"], "boolean");
                assert!(tool["description"].as_str().unwrap().contains("rank:true"));
                let clear = &schema["properties"]["clearCache"];
                assert_eq!(clear["default"], false);
                assert!(clear["description"].as_str().unwrap().contains("EVERYONE"));
            }
        }
    }
    assert!(
        size <= 9_000,
        "MCP descriptions + inputs: {size} characters"
    );
    for (reply, (_, args, status)) in replies[1..].iter().zip(cases) {
        let cli = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args(["check", LAB])
            .args(&args)
            .output()
            .unwrap();
        let result = &reply["result"];
        assert_eq!(result["structuredContent"]["status"], status);
        if args == ["--expression", "VAR x=1 ABS(x)"] {
            let diagnostics = result["structuredContent"]["diagnostics"]
                .as_array()
                .unwrap();
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0]["fix"]["replacement"], "RETURN ");
        }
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
fn comparison_errors_explain_the_correction_without_repeating_arguments() {
    let cases = [
        (
            "equiv",
            json!({"left":"[private]","right":"private","edits":true}),
            vec!["right", "edits:true", "[Measure]"],
        ),
        (
            "equiv",
            json!({"left":"[private]","right":"private","edits":true,"rowLimit":5}),
            vec!["right", "edits:true", "rowLimit", "maxRows"],
        ),
        (
            "equiv",
            json!({"left":"[private]"}),
            vec!["right", "edits:true"],
        ),
        (
            "equiv",
            json!({"left":"1","right":"2","columns":["private",5]}),
            vec!["columns", "Table[Column]"],
        ),
        (
            "diverge",
            json!({"left":"[private]","right":"private","edits":true}),
            vec!["right", "edits:true"],
        ),
        (
            "diverge",
            json!({"left":"1","right":"2","cell":{"resultSet":0,"row":{"private":5},"column":"private"}}),
            vec!["cell", "resultSet", "row", "kind", "column"],
        ),
        (
            "probe",
            json!({"query":"private","cell":{"resultSet":0,"row":{},"column":"private"},"node":"private"}),
            vec!["node", "list", "engine.nodes"],
        ),
        (
            "equiv",
            json!({"left":"1","right":"2","private":"private"}),
            vec!["Use only", "left", "right"],
        ),
    ];
    let calls = cases
        .iter()
        .enumerate()
        .map(|(i, (name, args, _))| {
            let mut args = args.clone();
            args["target"] = json!({"desktop":1});
            request(
                i as u32 + 1,
                "tools/call",
                json!({"name":name,"arguments":args}),
            )
        })
        .collect::<Vec<_>>();
    for (reply, (_, _, expected)) in session(&calls).iter().zip(cases) {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(!message.contains("private"), "{message}");
        for hint in expected {
            assert!(message.contains(hint), "{message}");
        }
    }
}

#[test]
fn every_live_tool_reaches_the_shared_runner_with_limits_and_identity() {
    let visual = json!({"query":"EVALUATE ROW(\"v\",1)","cell":{"row":{"[key]":{"kind":"integer","value":"1"},"[total]":{"kind":"boolean","value":false}},"resultSet":0,"column":"[v]"}});
    let mut probe = visual.clone();
    probe["node"] = json!("list");
    let pair = json!({"left":"1","right":"2","columns":[],"filters":[]});
    let mut calls = Vec::new();
    for (name, mut args) in [
        ("run", json!({"expression":"1"})),
        (
            "test",
            json!({"suite":{"cases":[{"id":"one","kind":"dev model","input":{"query":"EVALUATE {1}"},"expect":{"value":{"kind":"integer","value":"1"}}}]}}),
        ),
        (
            "equiv",
            json!({"left":"[Billed]","right":null,"edits":true,"columns":["Dispatch[Depot]"],"filters":["Dispatch[Units] > 0"],"query":"EVALUATE ROW(\"value\", [__equiv])","tolerance":0}),
        ),
        ("probe", probe),
        ("explain", {
            let mut args = visual.clone();
            args["node"] = json!(["path"]);
            args
        }),
        ("diverge", pair),
        ("why_blank", visual),
    ] {
        // The real driver rejects this identity before token acquisition or I/O.
        args["target"] = json!({"workspace":"invalid","model":"lab"});
        args["roles"] = json!(["One,Two", "Reader"]);
        args["asUser"] = json!("test@example.invalid");
        args["maxRows"] = json!(17);
        args["timeoutMs"] = json!(4281);
        if name != "run" {
            args["maxQueries"] = json!(3);
        }
        if !matches!(name, "run" | "test" | "equiv") {
            args["rowLimit"] = json!(2);
        }
        calls.push(request(
            calls.len() as u32 + 1,
            "tools/call",
            json!({"name":name,"arguments":args}),
        ));
    }
    for (i, reply) in session(&calls).iter().enumerate() {
        let result = &reply["result"];
        let body = &result["structuredContent"];
        assert_eq!(body["status"], "refused", "{reply}");
        assert_eq!(result["isError"], true);
        assert!(
            body["reason"].as_str().unwrap().contains("role names"),
            "{body}"
        );
        assert_eq!(
            body["engine"]["budget"],
            json!({"queries":if i == 0 {1} else {3},"rows":17,"timeMs":4281})
        );
        assert_eq!(body["engine"]["used"]["queries"], 0);
        assert!(body["engine"].get("identity").is_none());
        assert_eq!(
            serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
            *body
        );
    }
}

#[test]
fn no_paths_flags_stdin_or_credential_arguments_and_useful_target_errors() {
    let calls = [
        json!({"expression":"1"}),
        json!({"target":{"desktop":1,"workspace":"other","model":"other"},"expression":"1"}),
        json!({"target":{"desktop":1},"expression":"1","edits":".."}),
        json!({"target":{"desktop":1},"expression":"1","path":"other"}),
        json!({"target":{"desktop":1},"expression":"1","maxRows":0}),
        json!({"target":{"desktop":1},"expression":"1","token":"secret-example"}),
        json!({"target":{"desktop":1},"query":"-"}),
        json!({"target":{"desktop":1},"query":"CREATE TABLE T","edits":true}),
    ];
    let requests = calls
        .iter()
        .enumerate()
        .map(|(i, args)| {
            request(
                i as u32 + 1,
                "tools/call",
                json!({"name":"run","arguments":args}),
            )
        })
        .collect::<Vec<_>>();
    let replies = session(&requests);
    for reply in &replies[..2] {
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("powerbi://")
        );
    }
    for reply in &replies[..6] {
        assert_eq!(reply["error"]["code"], -32602);
        assert!(!reply.to_string().contains("secret-example"));
    }
    for reply in &replies[6..] {
        let body = &reply["result"]["structuredContent"];
        assert_eq!(body["status"], "refused");
        assert_eq!(body["engine"]["used"]["queries"], 0);
        assert!(body["reason"].as_str().unwrap().contains("read-only"));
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
        request(
            5,
            "tools/call",
            json!({"name":"lookup","arguments":{"kind":"measure","table":"dispatch","name":"i","offset":1}}),
        ),
        request(
            6,
            "tools/call",
            json!({"name":"lookup","arguments":{"name":"[Billed]"}}),
        ),
        request(
            7,
            "tools/call",
            json!({"name":"lookup","arguments":{"name":"'Dispatch'[Rate]"}}),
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
    for (reply, expected) in replies[5..].iter().zip(["Billed", "Rate"]) {
        assert_eq!(
            reply["result"]["structuredContent"]["objects"][0]["name"],
            expected
        );
    }
    for (reply, flags) in replies[2..].iter().zip([
        vec!["--table", "dispatch", "--name", "UNI"],
        vec!["--kind", "table"],
        vec![
            "--kind", "measure", "--table", "dispatch", "--name", "i", "--offset", "1",
        ],
        vec!["--name", "[Billed]"],
        vec!["--name", "'Dispatch'[Rate]"],
    ]) {
        let cli = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args(["lookup", LAB])
            .args(flags)
            .output()
            .unwrap();
        assert!(cli.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&cli.stdout).unwrap(),
            reply["result"]["structuredContent"]
        );
    }
    for flags in [
        vec!["--offset", "-1"],
        vec!["--kind", "function"],
        vec!["--table", "A", "--table", "B"],
    ] {
        let cli = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args(["lookup", LAB])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(cli.status.code(), Some(2));
    }
}
