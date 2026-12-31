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
        json!({"id":0,"method":"initialize","params":{"capabilities":{"general":{"positionEncodings":[encoding]}}}}),
        json!({"method":"initialized","params":{}}),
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
