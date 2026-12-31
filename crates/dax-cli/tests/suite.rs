use dax_contract::{CommandResult, Outcome, TestSource, TestVerdict};
use std::{fs, process::Command};

#[test]
fn performance_requires_a_live_target_and_explicit_cache_permission() {
    let root = std::env::temp_dir().join(format!("daxwright-performance-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("model.tmdl"),
        "table T\n\tcolumn K\n\t\tdataType: int64\n",
    )
    .unwrap();
    fs::write(root.join("partial.json"), r#"{"partial":true,"tables":[]}"#).unwrap();
    let case = serde_json::json!({"id":"total","kind":"dev model","input":{"query":"EVALUATE {SUM(T[K])}"},
        "expect":{"value":{"kind":"integer","value":"42"}},"performance":{"cache":"cold","maxScans":1}});
    let run = |case: &serde_json::Value, args: &[&str], code| {
        fs::write(
            root.join("suite.json"),
            serde_json::json!({"cases":[case]}).to_string(),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(&root)
            .args(["test", "suite.json", "--model", "."])
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{text}");
        text
    };
    run(&case, &["--check"], 0);
    assert!(run(&case, &["--desktop", "1"], 2).contains("--clear-cache"));
    assert!(run(&case, &["--check", "--target", "duckdb"], 2).contains("DuckDB"));
    let mut fixture = case.clone();
    fixture["kind"] = "fixture".into();
    for args in [
        vec!["--check"],
        vec!["--check", "--fixtures", "partial.json"],
    ] {
        assert!(run(&fixture, &args, 2).contains("temporary or partial fixture"));
    }
    let mut timed = case.clone();
    for invalid in [
        serde_json::json!({"cache":"warm","maxMs":200}),
        serde_json::json!({"cache":"warm"}),
        serde_json::json!({"cache":"warm","noSlowerThan":{"query":"EVALUATE {@missing}"}}),
        serde_json::json!(null),
    ] {
        timed["performance"] = invalid;
        run(&timed, &["--check"], 2);
    }
    timed["performance"] = serde_json::json!({"cache":"warm","noSlowerThan":"deployed"});
    assert!(run(&timed, &["--desktop", "1"], 2).contains("--edits"));
    timed["performance"]["noSlowerThan"] = serde_json::json!({"query":"EVALUATE {COUNTROWS(T)}"});
    run(&timed, &["--check"], 0);
    assert!(run(&timed, &["--desktop", "1", "--role", "R"], 2).contains("View As"));
    timed["input"]["query"] = "EVALUATE { @n }".into();
    timed["parameters"] = serde_json::json!({"n":{"kind":"integer","value":"42"}});
    timed["performance"]["noSlowerThan"]["query"] = "EVALUATE { [DeployedOnly] }".into();
    run(&timed, &["--check"], 0);
    timed["performance"]["noSlowerThan"]["query"] = "EVALUATE {1} EVALUATE {2}".into();
    run(&timed, &["--check"], 2);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn partial_fixtures_highlight_selected_transitive_reads_even_when_checking_offline() {
    let root = std::env::temp_dir().join(format!("daxwright-partial-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut model = "table Sales\n\tcolumn Qty\n\t\tdataType: int64\n\tmeasure Total = [CountItems] + SUM(Sales[Qty])\n".to_string();
    for i in 0..10 {
        model.push_str(&format!(
            "table Items{i}\n\tcolumn K\n\t\tdataType: int64\n"
        ));
    }
    model.push_str("\tmeasure CountItems = COUNTROWS(Items8)\n");
    fs::write(root.join("model.tmdl"), model).unwrap();
    fs::write(root.join("cases.json"), r#"{"cases":[
        {"id":"A & B","kind":"fixture","input":{"measure":{"name":"[Total]"}},"expect":{"value":{"kind":"blank"}}},
        {"id":"other","kind":"fixture","input":{"query":"EVALUATE Items0"},"expect":{"structure":{"maxRows":0}}}
    ]}"#).unwrap();
    fs::write(
        root.join("data.json"),
        r#"{"partial":true,"tables":[{"name":"Sales","columns":[],"rows":[[]]}]}"#,
    )
    .unwrap();
    let run = |format| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(&root)
            .args([
                "test",
                "cases.json",
                "--model",
                ".",
                "--fixtures",
                "data.json",
                "--check",
                "--case",
                "A & B",
                "--format",
                format,
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success(), "{text}");
        text
    };
    let report: CommandResult = serde_json::from_str(&run("json")).unwrap();
    let defaults = report.tests.unwrap().fixture_defaults.unwrap();
    assert_eq!(defaults.empty_tables.len(), 10);
    assert_eq!(defaults.blank_columns["Sales"], ["Qty"]);
    assert_eq!(defaults.referenced_by.len(), 1);
    let summary = run("summary");
    assert!(
        summary.contains("Empty tables (10)") && !summary.contains("Items6"),
        "{summary}"
    );
    let warning = summary
        .lines()
        .find(|s| s.contains("Warning: A & B"))
        .unwrap();
    assert!(
        warning.contains("Items8") && warning.contains("[Qty]") && !warning.contains("Items9"),
        "{warning}"
    );
    assert!(run("junit").contains("Warning: A &amp; B"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn suites_read_relative_queries_and_never_fake_duckdb_parameters() {
    let root = std::env::temp_dir().join(format!("daxwright-query-suite-{}", std::process::id()));
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("model.tmdl"),
        "table T\n\tcolumn K\n\t\tdataType: int64\n",
    )
    .unwrap();
    fs::write(root.join("data.json"), r#"{"tables":[{"name":"T","columns":[{"name":"K","type":"integer"}],"rows":[[{"kind":"integer","value":"1"}]]}]}"#).unwrap();
    fs::write(root.join("tests").join("cases.json"), r#"{"cases":[{"id":"typed","kind":"fixture","input":{"queryFile":"../app.dax"},"parameters":{"p":{"kind":"integer","value":"42"}},"expect":{"value":{"kind":"integer","value":"42"}}}]}"#).unwrap();
    let file = root.join("app.dax");
    fs::write(&file, "EVALUATE ROW(\"value\", @P)").unwrap();
    let run = |options: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(&root)
            .args([
                "test",
                "tests/cases.json",
                "--model",
                ".",
                "--fixtures",
                "data.json",
            ])
            .args(options)
            .output()
            .unwrap();
        serde_json::from_slice::<CommandResult>(&out.stdout).unwrap()
    };
    assert_eq!(run(&["--check"]).outcome.exit_code(), 0);
    let result = run(&["--target", "duckdb", "--semantics", "import"]);
    let case = &result.tests.unwrap().cases[0];
    assert_eq!(case.verdict, TestVerdict::NotRun);
    assert!(case.message.contains("parameters"));
    fs::write(&file, "EVALUATE { @newName }").unwrap();
    assert!(
        matches!(run(&["--check"]).outcome, Outcome::Refused {reason,..} if reason.contains("@newname") && reason.contains("11..19"))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn offline_fixture_checks_never_execute_against_the_supplied_dev_target() {
    let root = std::env::temp_dir().join(format!("daxwright-suite-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("model.tmdl"),
        "table T\n\tcolumn K\n\t\tdataType: int64\n\tmeasure N = COUNTROWS(T)\n",
    )
    .unwrap();
    fs::write(root.join("cases.json"), r#"{"cases":[{"id":"A & B","kind":"fixture","input":{"measure":{"name":"[N]"}},"expect":{"value":{"kind":"integer","value":"1"}}}]}"#).unwrap();
    fs::write(root.join("data.json"), r#"{"tables":[{"name":"T","columns":[{"name":"K","type":"integer"}],"rows":[[{"kind":"integer","value":"9007199254740993"}]]}]}"#).unwrap();
    let live = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(&root)
        .args(["test", "cases.json", "--service", "invalid", "lab"])
        .output()
        .unwrap();
    let refused: CommandResult = serde_json::from_slice(&live.stdout).unwrap();
    assert!(
        matches!(refused.outcome, Outcome::Refused { engine: Some(e), .. } if e.used.queries == 0)
    );
    assert_eq!(refused.tests.unwrap().cases[0].verdict, TestVerdict::NotRun);
    let run = |options: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(&root)
            .args([
                "test",
                "cases.json",
                "--model",
                ".",
                "--fixtures",
                "data.json",
                "--service",
                "invalid",
                "lab",
            ])
            .args(options)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(code), "{text}");
        assert!(!text.contains("9007199254740993"));
        text
    };
    let checked: CommandResult = serde_json::from_str(&run(&["--check"], 0)).unwrap();
    let tests = checked.tests.unwrap();
    assert_eq!(tests.cases[0].verdict, TestVerdict::Checked);
    assert_eq!(
        (tests.source, tests.injected_definitions),
        (TestSource::Offline, 0)
    );
    assert!(
        run(&["--check", "--format", "summary"], 0).starts_with("offline, 0 definitions injected")
    );
    assert!(run(&["--case", "absent", "--format", "summary"], 2).contains("Unknown case: absent."));
    let result: CommandResult = serde_json::from_str(&run(&[], 2)).unwrap();
    assert!(
        matches!(result.outcome,Outcome::Refused {engine:Some(ref e),..} if e.used.queries == 0)
    );
    let tests = result.tests.unwrap();
    assert_eq!(tests.comparisons, 0);
    assert_eq!(tests.cases[0].verdict, TestVerdict::NotRun);
    let xml = run(&["--format", "junit"], 2);
    assert!(xml.contains("A &amp; B") && xml.contains("<skipped") && xml.contains("<error"));
    assert!(run(&["--format", "summary"], 2).contains("0 comparisons"));
    fs::write(
        root.join("target.json"),
        r#"{"target":"hosted","localPort":1,"reuseDesktop":true}"#,
    )
    .unwrap();
    let local = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(&root)
        .env("DAXWRIGHT_HELPER", root.join("missing.dll"))
        .args([
            "test",
            "cases.json",
            "--model",
            ".",
            "--fixtures",
            "data.json",
            "--config",
            "target.json",
            "--target",
            "local",
        ])
        .output()
        .unwrap();
    assert_eq!(local.status.code(), Some(2));
    let result: CommandResult = serde_json::from_slice(&local.stdout).unwrap();
    assert!(
        matches!(result.outcome, Outcome::Refused {reason, engine: Some(e)}
        if e.used.queries == 0 && reason.contains(if cfg!(windows) { "DAXWRIGHT_HELPER" } else { "Windows" }))
    );
    assert_eq!(result.tests.unwrap().cases[0].verdict, TestVerdict::NotRun);
    fs::create_dir(root.join(".git")).unwrap();
    assert!(run(&["--record", "private.json"], 2).contains("outside Git"));
    assert!(!root.join("private.json").exists());
    fs::write(root.join("cases.json"), r#"{"cases":[{"id":"bad","kind":"fixture","input":{"measure":{"name":"[N]"}},"expect":{"error":"private-pattern("}}]}"#).unwrap();
    assert!(run(&["--check"], 2).contains("private-pattern"));
    for format in ["summary", "junit"] {
        assert!(!run(&["--check", "--format", format], 2).contains("private-pattern"));
    }
    fs::remove_dir_all(root).unwrap();
}
