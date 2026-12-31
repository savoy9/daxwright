use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, Read, Write},
    path::Path,
    process::{Command, Stdio},
};

fn uri(path: &Path) -> String {
    let path = path.canonicalize().unwrap();
    let path = path
        .to_str()
        .unwrap()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let prefix = if cfg!(windows) { "file:///" } else { "file://" };
    format!("{prefix}{}", path.replace(' ', "%20"))
}

fn open(uri: &str, text: &str) -> Value {
    json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}})
}

fn request(id: i32, method: &str, uri: &str, line: usize, character: usize) -> Value {
    json!({"id":id,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},"position":{"line":line,"character":character},
        "context":{"includeDeclaration":false}
    }})
}

fn run(root: &Path, args: &[&str], encoding: &str, messages: Vec<Value>) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(root)
        .arg("lsp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut all = vec![
        json!({"id":0,"method":"initialize","params":{"capabilities":{"general":{"positionEncodings":[encoding]},
            "workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}}}),
        json!({"method":"initialized","params":{}}),
        json!({"id":"watch","result":null}),
    ];
    all.extend(messages);
    all.push(json!({"id":"stop","method":"shutdown"}));
    all.push(json!({"method":"exit"}));
    let writer = std::thread::spawn(move || {
        for mut message in all {
            message["jsonrpc"] = json!("2.0");
            let body = message.to_string();
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(output.status.success());
    let mut wire = output.stdout.as_slice();
    let mut replies = Vec::<Value>::new();
    while !wire.is_empty() {
        let mut header = String::new();
        wire.read_line(&mut header).unwrap();
        let n = header
            .trim()
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(wire.read_line(&mut header).unwrap(), 2);
        let mut bytes = vec![0; n];
        wire.read_exact(&mut bytes).unwrap();
        replies.push(serde_json::from_slice(&bytes).unwrap());
    }
    assert_eq!(
        replies[0]["result"]["capabilities"]["positionEncoding"],
        encoding
    );
    assert_eq!(
        replies.last().unwrap(),
        &json!({"id":"stop","jsonrpc":"2.0","result":null})
    );
    let registration = replies.remove(1);
    assert_eq!(registration["method"], "client/registerCapability");
    let watch = &registration["params"]["registrations"][0];
    assert_eq!(watch["method"], "workspace/didChangeWatchedFiles");
    let patterns = watch["registerOptions"]["watchers"].as_array().unwrap();
    for glob in [
        "**/*.tmdl",
        "**/*.dax",
        "**/measure-families.json",
        "**/daxwright.templates.json",
        "**/daxlint.yaml",
    ] {
        assert!(patterns.contains(&json!({"globPattern":glob})));
    }
    if args == ["--project"] {
        assert!(patterns.contains(&json!({"globPattern":"**/dax-interact.config.json"})));
        assert!(
            patterns
                .iter()
                .any(|p| p["globPattern"].as_str().unwrap().ends_with("/stock.json"))
        );
    }
    replies
}

fn response(replies: &[Value], id: i32) -> &Value {
    let reply = replies.iter().find(|r| r["id"] == id).unwrap();
    reply.get("result").unwrap_or_else(|| panic!("{reply}"))
}

#[test]
fn maps_crlf_and_unicode_through_unsaved_edits_and_clears_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Model file.tmdl");
    fs::write(&file, "table T\n\tmeasure Old = 0\n").unwrap();
    fs::write(dir.path().join("daxlint.yaml"), "rules:\n  iferror:\n    severity: error\n    ignore:\n      - object: {kind: measure, table: T, name: Quiet}\n").unwrap();
    let uri = uri(&file);
    let source = "table T\r\n\tmeasure 'Café' = 42\r\n\tmeasure Quiet = IFERROR([Café], 0)\r\n\tmeasure Use =\r\n\t\t\tIFERROR(1, 0) +\r\n\t\t\tLEN(\"🙂\") + [Typo]\r\n";
    for (encoding, start, width) in [("utf-8", 17, 7), ("utf-16", 15, 6)] {
        let change = json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"range":{"start":{"line":5,"character":start},"end":{"line":5,"character":start+6}},"text":"[Café]"}]}});
        let replies = run(
            dir.path(),
            &["."],
            encoding,
            vec![
                open(&uri, source),
                request(1, "references", &uri, 1, 12),
                change,
                request(2, "hover", &uri, 5, start + 1),
                request(3, "definition", &uri, 5, start + 1),
                request(4, "references", &uri, 1, 12),
                request(5, "hover", &uri, 4, 5),
                json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
            ],
        );
        let published: Vec<_> = replies
            .iter()
            .filter(|r| r["method"] == "textDocument/publishDiagnostics")
            .map(|r| r["params"]["diagnostics"].as_array().unwrap())
            .collect();
        assert_eq!(published[0].len(), 2, "{replies:?}");
        assert_eq!(published[0][0]["code"], "unknown-member");
        assert_eq!(
            published[0][0]["range"]["start"],
            json!({"line":5,"character":start})
        );
        assert_eq!(published[1].len(), 1);
        assert_eq!(published[1][0]["code"], "iferror");
        assert_eq!(published[1][0]["severity"], 1);
        assert_eq!(published[1][0]["range"]["start"]["line"], 4);
        assert!(published[2].is_empty());
        assert_eq!(
            replies
                .iter()
                .filter(|r| r["method"] == "window/showMessage")
                .count(),
            1
        );
        assert_eq!(response(&replies, 1).as_array().unwrap().len(), 1);
        assert_eq!(response(&replies, 2)["contents"]["value"], "[Café] = 42");
        assert_eq!(response(&replies, 3)["range"]["start"]["line"], 1);
        assert_eq!(
            response(&replies, 4)[1]["range"]["end"]["character"],
            start + width
        );
        assert!(
            response(&replies, 5)["contents"]["value"]
                .as_str()
                .unwrap()
                .starts_with("IFERROR(")
        );
    }
}

#[test]
fn library_measure_navigates_to_its_variant_and_follows_open_buffers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("definition")).unwrap();
    fs::write(
        root.join("definition/T.tmdl"),
        "table T\n\tmeasure Sales = 1\n",
    )
    .unwrap();
    fs::write(
        root.join("measure-families.json"),
        r#"{"families":[{"template":"annual","bases":["Sales"]}]}"#,
    )
    .unwrap();
    let templates = root.join("daxwright.templates.json");
    let body = r#"{"templates":[{"name":"annual","variants":[
{"suffix":"PY","expression":"${base} + 1"}]}]}"#;
    fs::write(&templates, body).unwrap();
    let query = root.join("test.dax");
    fs::write(&query, "EVALUATE { 0 }").unwrap();
    let q = uri(&query);
    let replies = run(
        root,
        &["definition"],
        "utf-16",
        vec![
            open(&q, "EVALUATE { [Sales PY] }"),
            request(1, "definition", &q, 0, 14),
            open(&uri(&templates), &body.replace("+ 1", "+ 2")),
            request(2, "hover", &q, 0, 14),
        ],
    );
    assert_eq!(response(&replies, 1)["uri"], uri(&templates));
    assert_eq!(response(&replies, 1)["range"]["start"]["line"], 1);
    assert_eq!(
        response(&replies, 2)["contents"]["value"],
        "[Sales PY] = [Sales] + 2"
    );
}

#[test]
fn resolves_a_recipe_and_model_function_and_invalidates_dependents_on_rename() {
    let dir = tempfile::tempdir().unwrap();
    let table = dir.path().join("T.tmdl");
    let functions = dir.path().join("functions.tmdl");
    let recipe = dir.path().join("measure-families.json");
    fs::write(&table, "table T\n\tmeasure Sales = 1\n").unwrap();
    fs::write(&functions, "function 'Local.Add' = (x : SCALAR) => x + 1\n").unwrap();
    fs::write(&recipe,"{\"families\":[{\"name\":\"annual\",\"bases\":[\"Sales\"],\"variants\":[\n{\"suffix\":\"PY\",\"expression\":\"${base} + 1\"}]}]}").unwrap();
    let query = dir.path().join("test.dax");
    fs::write(&query, "EVALUATE { 0 }").unwrap();
    let q = uri(&query);
    let f = uri(&functions);
    let replies = run(
        dir.path(),
        &["."],
        "utf-16",
        vec![
            open(&q, "EVALUATE { Local.Add([Sales PY]) }"),
            request(1, "definition", &q, 0, 24),
            request(2, "hover", &q, 0, 24),
            request(3, "definition", &q, 0, 15),
            request(4, "hover", &q, 0, 15),
            open(&f, "function 'Local.Plus' = (x : SCALAR) => x + 1\n"),
            request(5, "definition", &q, 0, 15),
            json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":f}}}),
            request(6, "definition", &q, 0, 15),
        ],
    );
    assert_eq!(response(&replies, 1)["uri"], uri(&recipe), "{replies:?}");
    assert_eq!(response(&replies, 1)["range"]["start"]["line"], 1);
    assert_eq!(
        response(&replies, 2)["contents"]["value"],
        "[Sales PY] = [Sales] + 1"
    );
    assert_eq!(response(&replies, 3)["uri"], f);
    assert_eq!(
        response(&replies, 4)["contents"]["value"],
        "Local.Add(x : SCALAR)"
    );
    assert!(response(&replies, 5).is_null());
    assert!(
        replies.iter().any(|r| r["params"]["uri"] == q
            && r["params"]["diagnostics"][0]["code"] == "unknown-function")
    );
    assert_eq!(response(&replies, 6), response(&replies, 3));
}

#[test]
fn project_uses_named_schema_defaults_and_visible_names_only() {
    let dir = Path::new("../../fixtures/project/src/queries/stock");
    let file = uri(&dir.join("top.dax"));
    let outside = uri(Path::new("tests/impact/app")) + "/outside.dax";
    let replies = run(
        dir,
        &["--project"],
        "utf-16",
        vec![
            open(
                &file,
                "EVALUATE TOPN(@n, VALUES('Item'[RowId]), 'Item'[Typo], ASC)",
            ),
            request(1, "definition", &file, 0, 34),
            open(&outside, "EVALUATE { 1 }"),
            request(2, "references", &file, 0, 34),
        ],
    );
    let findings = replies[1]["params"]["diagnostics"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|d| d["code"] == "unknown-member" && d["severity"] == 2),
        "{replies:?}"
    );
    assert!(!findings.iter().any(|d| d["code"] == "missing-parameter"));
    assert!(response(&replies, 1).is_null());
    assert_eq!(response(&replies, 2).as_array().unwrap().len(), 1);
    assert!(replies.iter().any(|r| r["method"] == "window/showMessage"));
    assert_only_outside_warned(&replies, &outside);
}

fn assert_only_outside_warned(replies: &[Value], outside: &str) {
    let warned: Vec<_> = replies
        .iter()
        .filter(|r| r["params"]["diagnostics"][0]["code"] == "workspace")
        .map(|r| r["params"]["uri"].as_str().unwrap())
        .collect();
    assert_eq!(warned, [outside]);
}

#[test]
fn project_overlay_uses_visible_directory_link_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("app");
    let shared = temp.path().join("shared");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&shared).unwrap();
    fs::write(shared.join("q.dax"), "EVALUATE { 1 }").unwrap();
    fs::copy("../../fixtures/project/stock.json", root.join("stock.json")).unwrap();
    fs::write(
        root.join("dax-interact.config.json"),
        r#"{"version":1,"schema":"stock.json","include":["queries/*.dax"]}"#,
    )
    .unwrap();
    let link = root.join("queries");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&shared, &link).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(&shared, &link) {
        if e.raw_os_error() == Some(1314) {
            return;
        }
        panic!("{e}");
    }
    let file = uri(&root) + "/queries/q.dax";
    let replies = run(
        &root,
        &["--project"],
        "utf-16",
        vec![
            open(&file, "EVALUATE VALUES('Item'[RowId])"),
            request(1, "references", &file, 0, 24),
        ],
    );
    assert_eq!(response(&replies, 1)[0]["uri"], file, "{replies:?}");
}

#[cfg(windows)]
#[test]
fn project_root_spelling_does_not_hide_the_open_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    fs::create_dir(&root).unwrap();
    fs::copy("../../fixtures/project/stock.json", root.join("stock.json")).unwrap();
    fs::write(
        root.join("dax-interact.config.json"),
        r#"{"version":1,"schema":"stock.json"}"#,
    )
    .unwrap();
    fs::write(root.join("q.dax"), "EVALUATE { 1 }").unwrap();
    let file = uri(&root.join("q.dax"));
    let replies = run(
        &dir.path().join("APP"),
        &["--project"],
        "utf-16",
        vec![
            open(&file, "EVALUATE VALUES('Item'[RowId])"),
            request(1, "references", &file, 0, 24),
        ],
    );
    assert_eq!(response(&replies, 1)[0]["uri"], file, "{replies:?}");
}

#[test]
fn outside_model_does_not_clear_navigation_or_diagnostics() {
    let root = Path::new("tests/impact");
    let file = uri(&root.join("model/Orders.tmdl"));
    let outside = uri(root) + "/other.tmdl";
    let replies = run(
        root,
        &["model"],
        "utf-16",
        vec![
            open(
                &file,
                &fs::read_to_string(root.join("model/Orders.tmdl")).unwrap(),
            ),
            open(&outside, "table Other\n"),
            request(1, "definition", &file, 34, 14),
            request(2, "definition", &file, 34, 20),
        ],
    );
    assert_only_outside_warned(&replies, &outside);
    assert_eq!(response(&replies, 1)["range"]["start"]["line"], 0);
    assert_eq!(response(&replies, 2)["range"]["start"]["line"], 1);
}

#[test]
fn unused_declarations_and_qualified_query_overrides_keep_their_own_targets() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("T.tmdl");
    fs::write(&model, "table T\n\tmeasure M = 1\n").unwrap();
    let file = uri(dir.path()) + "/q.dax";
    let mut refs = request(2, "references", &file, 0, 18);
    refs["params"]["context"]["includeDeclaration"] = json!(true);
    let replies = run(
        dir.path(),
        &["."],
        "utf-16",
        vec![
            open(&file, "DEFINE MEASURE T[M] = 2\nEVALUATE { @x }"),
            request(1, "hover", &file, 0, 18),
            refs,
            json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":file,"version":2},
            "contentChanges":[{"text":"DEFINE MEASURE T[M] = 2\nEVALUATE { T[M] }"}]}}),
            request(3, "definition", &file, 1, 11),
            request(4, "definition", &file, 1, 13),
            request(5, "references", &file, 1, 11),
        ],
    );
    assert!(
        !replies[1]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "missing-parameter")
    );
    assert_eq!(response(&replies, 1)["contents"]["value"], "[M] = 2");
    assert_eq!(response(&replies, 2).as_array().unwrap().len(), 1);
    assert_eq!(response(&replies, 3)["uri"], uri(&model));
    assert_eq!(response(&replies, 4)["uri"], file);
    assert_eq!(response(&replies, 5).as_array().unwrap().len(), 2);
}

#[test]
fn invalid_edits_require_resync_and_past_end_lines_append() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("T.tmdl"), "table T\n\tmeasure M = 1\n").unwrap();
    let file = uri(dir.path()) + "/q.dax";
    let change = |version, edit: Value| {
        json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":file,"version":version},"contentChanges":[edit]}})
    };
    let insert = |line, character, text| {
        let p = json!({"line":line,"character":character});
        json!({"range":{"start":p,"end":p},"text":text})
    };
    let replies = run(
        dir.path(),
        &["."],
        "utf-16",
        vec![
            open(&file, "EVALUATE { [M], \"🙂\" }"),
            change(2, insert(0, 18, "x")),
            request(1, "hover", &file, 0, 12),
            change(3, insert(0, 0, " ")),
            request(2, "hover", &file, 0, 13),
            change(4, json!({"text":"EVALUATE { "})),
            change(5, insert(99, 0, "[M] }")),
            request(3, "hover", &file, 0, 12),
        ],
    );
    for version in [2, 3] {
        assert!(
            replies.iter().any(|r| r["params"]["version"] == version
                && r["params"]["diagnostics"][0]["code"] == "workspace"),
            "{replies:?}"
        );
    }
    assert!(response(&replies, 1).is_null());
    assert!(response(&replies, 2).is_null());
    assert_eq!(response(&replies, 3)["contents"]["value"], "[M] = 1");
}

#[test]
fn query_override_has_its_own_definition_and_full_text_changes_restore_model_binding() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("T.tmdl");
    fs::write(&model, "table T\n\tmeasure M = 1\n").unwrap();
    let file = dir.path().join("new.dax");
    let query = uri(dir.path()) + "/new.dax";
    let mut refs = request(2, "references", &query, 0, 18);
    refs["params"]["context"]["includeDeclaration"] = json!(true);
    let replies = run(
        dir.path(),
        &["."],
        "utf-16",
        vec![
            open(&query, "DEFINE MEASURE T[M] = 2\nEVALUATE { [M] }"),
            request(1, "definition", &query, 1, 12),
            refs,
            request(3, "hover", &query, 1, 12),
            json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":query,"version":2},
            "contentChanges":[{"text":"EVALUATE { [M] }"}]}}),
            request(4, "definition", &query, 0, 12),
        ],
    );
    assert_eq!(response(&replies, 1)["uri"], query);
    assert_eq!(response(&replies, 2).as_array().unwrap().len(), 2);
    assert_eq!(response(&replies, 3)["contents"]["value"], "[M] = 2");
    assert_eq!(response(&replies, 4)["uri"], uri(&model));
    assert!(!file.exists());
}

#[test]
fn incomplete_model_clears_navigation_without_duplicating_tmdl_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("T.tmdl");
    fs::write(&file, "table T\n\tmeasure M = 1\n").unwrap();
    let uri = uri(&file);
    let replies = run(
        dir.path(),
        &["."],
        "utf-8",
        vec![
            open(&uri, "table T\n\tmeasure M = 1\n\tmeasure M = 2\n"),
            request(1, "hover", &uri, 1, 9),
        ],
    );
    let findings = replies[1]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{replies:?}");
    assert_eq!(findings[0]["code"], "workspace");
    assert!(response(&replies, 1).is_null());
}

#[test]
fn every_direct_use_matches_impact_and_goes_to_the_lookup_declaration() {
    let root = Path::new("tests/impact");
    let cli = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stdout);
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    // This fixture is ASCII. Count columns independently from the server.
    let location = |span: &Value| {
        let path = root.join(span["source"]["path"].as_str().unwrap());
        let text = fs::read_to_string(&path).unwrap();
        let pos = |offset: &Value| {
            let prefix = &text[..offset.as_u64().unwrap() as usize];
            json!({"line":prefix.matches('\n').count(),"character":prefix.rsplit('\n').next().unwrap().len()})
        };
        json!({"uri":uri(&path),"range":{"start":pos(&span["start"]),"end":pos(&span["end"])}})
    };
    let file = root.join("model").join("Orders.tmdl");
    let at = |id, method, site: &Value| {
        let start = &site["range"]["start"];
        request(
            id,
            method,
            site["uri"].as_str().unwrap(),
            start["line"].as_u64().unwrap() as usize,
            site["range"]["end"]["character"].as_u64().unwrap() as usize - 1,
        )
    };
    for (name, count) in [("[Total]", 10), ("[Twice]", 1), ("Orders[Amount]", 2)] {
        let lookup = cli(&["lookup", "model", "--name", name]);
        let declaration = location(&lookup["objects"][0]["declaration"]);
        let impact = cli(&["impact", "model", name, "--queries", "app"]);
        let expected: Vec<_> = impact["current"]["dependents"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|d| d["references"].as_array().unwrap())
            .filter(|r| r["target"] == impact["selected"] && r["via"] == "binding")
            .map(|r| location(&r["span"]))
            .collect();
        assert_eq!(expected.len(), count);
        let mut messages = vec![
            open(&uri(&file), &fs::read_to_string(&file).unwrap()),
            at(1, "references", &declaration),
        ];
        for (i, site) in expected.iter().enumerate() {
            messages.push(at(i as i32 + 2, "definition", site));
        }
        let replies = run(root, &["model", "--queries", "app"], "utf-16", messages);
        let found = response(&replies, 1).as_array().unwrap();
        assert_eq!(found.len(), count, "{name}: {found:?}");
        for (i, site) in expected.iter().enumerate() {
            assert!(found.contains(site), "{name}: {site} not in {found:?}");
            assert_eq!(
                response(&replies, i as i32 + 2),
                &declaration,
                "{name}: {site}"
            );
        }
    }
}
