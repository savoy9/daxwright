use dax_contract::impact::{HeaderChange, RenameReport};
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str], code: i32) -> Vec<u8> {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(root)
        .arg("rename")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    out.stdout
}

#[test]
fn preview_and_write_match_on_overlapping_folders_and_report_breaking_headers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("app").join("pages")).unwrap();
    let model =
        "\u{feff}table T\r\n\tcolumn C\r\n\t\tsourceColumn: C\r\n\tmeasure M = SUM(T[C])\r\n";
    let file = root.join("app").join("pages").join("one.dax");
    let query = "\u{feff}// T[C]\r\nEVALUATE VALUES(T[C])";
    let suite = r#"{"cases":[{"id":"page","input":{"queryFile":"app/pages/one.dax"}}]}"#;
    fs::write(&file, query).unwrap();
    fs::write(root.join("table.tmdl"), model).unwrap();
    fs::write(root.join("cases.json"), suite).unwrap();
    let mut args = vec![
        ".",
        "T[C]",
        "New C",
        "--queries",
        "app",
        "--queries",
        "app/pages",
        "--suite",
        "cases.json",
    ];
    let preview: RenameReport = serde_json::from_slice(&run(root, &args, 0)).unwrap();
    assert!(!preview.written);
    assert_eq!(preview.query_files, 1);
    assert_eq!(preview.edits.len(), 3);
    assert_eq!(
        preview.suggested_tests[0].changed_file.as_deref(),
        Some("app/pages/one.dax")
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), query);
    assert_eq!(fs::read_to_string(root.join("table.tmdl")).unwrap(), model);
    args.push("--write");
    let result: RenameReport = serde_json::from_slice(&run(root, &args, 0)).unwrap();
    assert!(result.written);
    assert_eq!(
        serde_json::to_value(result.edits).unwrap(),
        serde_json::to_value(preview.edits).unwrap()
    );
    let HeaderChange::Changed { removed, added } = &result.query_outputs[0].change else {
        panic!()
    };
    assert_eq!(removed, &["T[C]"]);
    assert_eq!(added, &["T[New C]"]);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        query.replace("VALUES(T[C])", "VALUES(T[New C])")
    );
    assert_eq!(
        fs::read_to_string(root.join("table.tmdl")).unwrap(),
        model
            .replace("column C", "column 'New C'")
            .replace("T[C]", "T[New C]")
    );
    assert_eq!(fs::read_to_string(root.join("cases.json")).unwrap(), suite);
}

#[test]
fn previews_model_bodies_and_reports_cases_without_editing_suites() {
    let json = run(
        Path::new("."),
        &[
            "tests/impact/model",
            "[Total]",
            "Net",
            "--suite",
            "tests/impact/suite.json",
        ],
        0,
    );
    let report: RenameReport = serde_json::from_slice(&json).unwrap();
    assert!(report.scope.contains("No app queries"));
    assert!(
        report
            .suggested_tests
            .iter()
            .any(|t| t.direct && t.id == "direct")
    );
    for file in ["Orders.tmdl", "Extras.tmdl"] {
        let text = fs::read_to_string(Path::new("tests/impact/model").join(file)).unwrap();
        let mut edited = text.clone();
        for e in report.edits.iter().rev().filter(|e| e.path.ends_with(file)) {
            assert_eq!(&text[e.start..e.end], e.original);
            edited.replace_range(e.start..e.end, &e.replacement);
        }
        let expected = text
            .replace("measure Total =", "measure 'Net' =")
            .replace("[Total]", "[Net]")
            .replace("[total]", "[Net]")
            .replace("LEN(\"[Net]\") // [Net]", "LEN(\"[Total]\") // [Total]");
        assert_eq!(edited, expected);
    }
}

#[test]
fn bad_query_prevents_writes_and_late_write_failure_restores_earlier_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = "table T\n\tmeasure M = 1\n";
    let path = root.join("m.tmdl");
    let query = root.join("q.dax");
    fs::write(&path, model).unwrap();
    let args = [".", "[M]", "New", "--queries", ".", "--write"];
    fs::write(&query, "EVALUATE { [M] + }").unwrap();
    let error: serde_json::Value = serde_json::from_slice(&run(root, &args, 2)).unwrap();
    assert!(error["reason"].as_str().unwrap().contains("q.dax"));
    assert_eq!(fs::read_to_string(&path).unwrap(), model);
    let original = "EVALUATE {[M]}";
    fs::write(&query, original).unwrap();
    let permissions = fs::metadata(&query).unwrap().permissions();
    let mut locked = permissions.clone();
    locked.set_readonly(true);
    fs::set_permissions(&query, locked).unwrap();
    let error: serde_json::Value = serde_json::from_slice(&run(root, &args, 2)).unwrap();
    fs::set_permissions(&query, permissions).unwrap();
    assert!(
        error["reason"]
            .as_str()
            .unwrap()
            .contains("No edits remain")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), model);
    assert_eq!(fs::read_to_string(&query).unwrap(), original);
}
