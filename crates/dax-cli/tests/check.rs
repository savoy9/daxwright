use dax_contract::{CommandResult, Severity, Source};
use std::process::Command;

const LAB: &str = "../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition";

#[test]
#[ignore = "run python fixtures/fetch.py first"]
fn lint_uses_public_vpax_counts_without_replacing_the_tmdl_definition() {
    let root = tempfile::tempdir().unwrap();
    let model = root.path().to_str().unwrap();
    let vpax = "../../fixtures/vpax-corpus/Contoso.vpax";
    let config = root.path().join("daxlint.yaml");
    let source = "table Customer\n\tcolumn CustomerKey\n\tmeasure Local = SUMX(Customer, Customer[CustomerKey]) + SUMX(VALUES(Customer[CustomerKey]), 2)\n";
    std::fs::write(root.path().join("model.tmdl"), source).unwrap();
    let defaults = command("lint", &[model, "--stats", vpax]);
    assert_eq!(defaults.outcome.exit_code(), 0);
    assert!(defaults.diagnostics.is_empty());
    std::fs::write(
        &config,
        "rules: {large-table-iterator: 18868, high-cardinality-iterator: 18868}",
    )
    .unwrap();
    let result = command("lint", &[model, "--stats", vpax]);
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert_eq!(result.diagnostics.len(), 2);
    for d in result.diagnostics {
        assert_eq!(d.location.unwrap().object.name, "Local");
        assert!(d.message.contains("18869") && d.message.contains("2023-03-28"));
        assert!(matches!(d.span.source, Source::Tmdl { .. }));
    }
    let direct = command(
        "lint",
        &[
            vpax,
            "--config",
            config.to_str().unwrap(),
            "--expression",
            "SUMX(Customer, 1)",
        ],
    );
    assert_eq!(direct.diagnostics.len(), 1, "{direct:?}");
    assert!(direct.diagnostics[0].message.contains("18869 rows"));
}

#[test]
fn external_declarations_do_not_hide_errors_or_override_real_objects() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = root.to_str().unwrap();
    let file = root.join("daxwright.external.json");
    fs::write(
        root.join("T.tmdl"),
        "table T\n\tmeasure Revenue = 1\n\tmeasure Caller = [Revenue]\n",
    )
    .unwrap();
    fs::write(&file, r#"{"tables":["t"],"measures":["revenue","* PM"]}"#).unwrap();
    let result = command("check", &[folder]);
    assert_eq!(result.outcome.exit_code(), 0);
    assert_eq!(result.diagnostics.len(), 2);
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.code == "stale-external" && d.severity == Severity::Warning)
    );
    let bad = command(
        "check",
        &[
            folder,
            "--expression",
            "[Tax PM] + [Tax MP] + SUM(T[Missing])",
        ],
    );
    assert_eq!(bad.outcome.exit_code(), 2);
    assert_eq!(bad.coverage.unwrap().external_references, 1);
    assert_eq!(
        bad.diagnostics
            .iter()
            .filter(|d| d.code == "unknown-member")
            .count(),
        2
    );
    for name in ["a.dax", "b.dax"] {
        fs::write(root.join(name), "EVALUATE { [Tax PM] }").unwrap();
    }
    let batch = command("check", &[folder, "--file", folder]);
    assert_eq!(batch.outcome.exit_code(), 1);
    let counts = batch.coverage.unwrap();
    assert_eq!(counts.partial["queries"], 2);
    assert_eq!(counts.external_references, 2);
    assert_eq!(batch.diagnostics.len(), 4);
    for invalid in [
        r#"{"measures":["*"]}"#,
        r#"{"tables":["* * *"]}"#,
        r#"{"measurs":["Tax"]}"#,
        "[]",
        "{",
    ] {
        fs::write(&file, invalid).unwrap();
        assert_eq!(command("check", &[folder]).outcome.exit_code(), 2);
        assert_eq!(
            command("check", &[folder, "--strict"]).outcome.exit_code(),
            0
        );
    }
}

#[test]
fn single_file_models_use_expression_offsets_and_remain_read_only() {
    use std::{fs, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let root = tempfile::tempdir().unwrap();
    let bim = r#"{"model":{"tables":[{"name":"Sale","measures":[
        {"name":"Revenue","expression":["VAR label = \"a\\b\"","RETURN [Gone]"]}
    ]}]}}"#;
    let metadata = r#"{"Tables":{"$values":[{"TableName":"Sale","Measures":[
        {"MeasureName":"Revenue","MeasureExpression":"1"}]}]}}"#;
    fs::write(root.path().join("one.BIM"), bim).unwrap();
    for name in ["one.vpax", "partial.vpax"] {
        let mut zip = ZipWriter::new(fs::File::create(root.path().join(name)).unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("DaxModel.json", options).unwrap();
        write!(zip, "\u{feff}{metadata}").unwrap();
        if name == "one.vpax" {
            zip.start_file("Model.bim", options).unwrap();
            write!(zip, "\u{feff}{bim}").unwrap();
        }
        zip.finish().unwrap();
    }
    let run = |args: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    for path in ["one.BIM", "one.vpax"] {
        let check = run(&["check", path], 2);
        let d = &check["diagnostics"][0];
        assert_eq!(d["code"], "unknown-member", "{check}");
        assert!(d.get("location").is_none());
        let sarif = run(&["check", path, "--format", "sarif"], 2);
        let finding = &sarif["runs"][0]["results"][0];
        assert_eq!(finding["ruleId"], "unknown-member");
        assert!(
            finding["message"]["text"]
                .as_str()
                .unwrap()
                .contains("Sale[Revenue]")
        );
        assert!(finding.get("locations").is_none());
        let span = &d["span"];
        assert_eq!(
            span["source"],
            serde_json::json!({"kind":"model","table":"Sale","object":"Revenue","property":"measure.expression"})
        );
        let lookup = run(&["lookup", path, "--kind", "measure"], 0);
        let text = lookup["objects"][0]["expression"].as_str().unwrap();
        assert_eq!(
            &text[span["start"].as_u64().unwrap() as usize..span["end"].as_u64().unwrap() as usize],
            "[Gone]"
        );
        run(&["check", path, "--query", "EVALUATE { [Revenue] }"], 0);
        run(&["lint", path], 0);
        for args in [
            &["rename", path, "[Revenue]", "New", "--write"][..],
            &["lint", path, "--fix"],
            &["lint", path, "--fix", "--write"],
            &["generate", path, "--output", "stage", "--write"],
            &["library", "status", path],
        ] {
            let result = run(args, 2);
            assert!(
                result["reason"].as_str().unwrap().contains("read-only"),
                "{result}"
            );
        }
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root.path())
            .args(["format", path])
            .output()
            .unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("read-only")
        );
    }
    for command in ["check", "lookup", "lint"] {
        let result = run(&[command, "partial.vpax"], 1);
        assert!(result["reason"].as_str().unwrap().contains("Model.bim"));
    }
    run(
        &[
            "check",
            "partial.vpax",
            "--expression",
            "[Absent]",
            "--strict",
        ],
        1,
    );
    run(&["impact", "partial.vpax", "[Revenue]"], 2);
    for args in [
        &["lint", "one.vpax", "--stats", "partial.vpax"][..],
        &["lint", ".", "--init", "--stats", "one.vpax"],
        &["lint", ".", "--stats", "one.vpax"],
    ] {
        run(args, 2);
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
    assert_eq!(
        fs::read_to_string(root.path().join("one.BIM")).unwrap(),
        bim
    );
    fs::write(
        root.path().join("model.tmdl"),
        "table Sale\n\tmeasure Local = SUMX(Sale, 1)\n",
    )
    .unwrap();
    fs::write(
        root.path().join("daxlint.yaml"),
        "rules: {large-table-iterator: 1}",
    )
    .unwrap();
    run(&["lint", ".", "--stats", "one.BIM"], 2);
    run(&["lint", ".", "--stats", "absent.vpax"], 2);
    for args in [
        &["lint", "."][..],
        &["lint", ".", "--stats", "partial.vpax"],
    ] {
        let result = run(args, 0);
        let notice = &result["diagnostics"][0];
        assert_eq!(notice["severity"], "info");
        assert!(
            notice["message"]
                .as_str()
                .unwrap()
                .contains("large-table-iterator was not evaluated")
        );
        assert!(notice["message"].as_str().unwrap().contains("first: Sale"));
    }
}

#[test]
fn lint_matches_model_owners_and_keeps_partial_and_parse_warnings() {
    use std::{fs, io::Write};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("partial.vpax");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    zip.start_file("DaxModel.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(
        br#"{"Tables":[{"TableName":"T","Measures":[
        {"MeasureName":"Ratio","MeasureExpression":"1/0"}]}]}"#,
    )
    .unwrap();
    drop(zip.finish().unwrap());
    let lint = |config: &str, args: &[&str]| {
        fs::write(root.path().join("daxlint.yaml"), config).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root.path())
            .args(["lint", "partial.vpax"])
            .args(args)
            .output()
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            result["reason"].as_str().unwrap().contains("Model.bim"),
            "{result}"
        );
        result
    };
    let ignored = lint(
        "rules: {divide: {ignore: [{object: {kind: measure, table: T, name: Ratio}}]}}",
        &[],
    );
    assert_eq!(ignored["diagnostics"], serde_json::json!([]));
    let errors = lint("rules: {divide: {severity: error}}", &[]);
    assert_eq!(errors["status"], "refused");
    let skipped = lint("rules: {}", &["--expression", "1 +"]);
    assert!(skipped["reason"].as_str().unwrap().contains("parsed"));
}

#[test]
fn model_readers_share_variants_without_editing_sources_or_suggesting_template_fixes() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let source = "table T\n\tmeasure Sales = 10\n\tmeasure Gap = [Sales] - [Sales PY]\n";
    let recipe = r#"{"families":[{"name":"annual","bases":["Sales"],"variants":[
    {"suffix":"PY","expression":"IFERROR(${base}, 0)"}
]}]}"#;
    let definition = root.path().join("definition");
    fs::create_dir(&definition).unwrap();
    let dir = definition.as_path();
    let tmdl = dir.join("T.tmdl");
    let path = root.path().join("measure-families.json");
    fs::write(&tmdl, source).unwrap();
    fs::write(&path, recipe).unwrap();
    let run = |args: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(code), "{json}");
        json
    };
    let first = run(&["check", "."], 0);
    assert_eq!(first, run(&["check", "."], 0));
    run(&["check", ".", "--expression", "[Sales PY]"], 0);
    let lint = run(&["lint", "."], 0);
    let finding = &lint["diagnostics"][0];
    assert_eq!(finding["code"], "iferror");
    assert_eq!(finding["location"]["line"], 2);
    assert!(finding["message"].as_str().unwrap().contains("[Sales]"));
    assert!(finding["fix"].is_null());
    let impact = run(&["impact", ".", "[Sales]"], 0);
    let callers = impact["current"]["dependents"].as_array().unwrap();
    assert!(callers.iter().any(|c| c["object"]["name"] == "Sales PY"));
    assert!(callers.iter().any(|c| {
        c["object"]["name"] == "Gap"
            && c["references"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["target"]["name"] == "Sales PY")
    }));
    let refusal = run(&["rename", ".", "[Sales PY]", "Prior", "--write"], 2);
    assert!(
        refusal["reason"]
            .as_str()
            .unwrap()
            .contains("measure-families.json")
    );
    assert_eq!(fs::read_to_string(&tmdl).unwrap(), source);
    assert_eq!(fs::read_to_string(&path).unwrap(), recipe);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    fs::write(&path, recipe.replace("\"Sales\"", "")).unwrap();
    assert!(
        run(&["check", "."], 2)["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Sales PY")
    );
}

#[test]
fn comparison_expressions_may_begin_with_line_comments() {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .args([
            "equiv",
            "--desktop",
            "1",
            "-- left\n1",
            "-- right\n1",
            "--timeout-ms",
            "1",
        ])
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["status"], "refused");
    assert!(!result["reason"].as_str().unwrap().contains("Usage:"));
}

#[cfg(unix)]
#[test]
fn non_utf8_arguments_are_json_input_errors() {
    use std::os::unix::ffi::OsStrExt;
    let output = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .arg("check")
        .arg(std::ffi::OsStr::from_bytes(b"bad\xff"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "refused");
    assert!(result["reason"].as_str().unwrap().contains("UTF-8"));
}

#[test]
fn help_is_scoped_to_the_command_before_parsing_required_arguments() {
    for name in [
        "check",
        "schema",
        "lint",
        "format",
        "lookup",
        "impact",
        "rename",
        "generate",
        "library",
        "match",
        "run",
        "test",
        "equiv",
        "probe",
        "explain",
        "diverge",
        "why_blank",
        "profile",
        "cleanup",
        "fixture",
        "mcp",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args([name, "--help"])
            .output()
            .unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{name}");
        let help = String::from_utf8(out.stdout).unwrap();
        assert!(help.starts_with(&format!("Usage: daxwright {name} ")));
        for line in help.lines().filter(|line| line.contains("daxwright ")) {
            assert!(line.contains(&format!("daxwright {name} ")), "{line}");
        }
    }
}

#[test]
fn check_and_lint_formats_point_to_the_same_original_bytes() {
    let root = tempfile::tempdir().unwrap();
    let file = "Café ##1;]%.tmdl";
    let model = "\u{feff}table T\r\n\tmeasure M =\r\n\t\t\t/* 🚲é */ IFERROR([Missing], 0)\r\n";
    std::fs::write(root.path().join(file), model).unwrap();
    let run = |cmd: &str, format: &str, status| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root.path())
            .args([cmd, ".", "--format", format])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(status), "{text}");
        text
    };
    for (cmd, code, level, status, token, column) in [
        ("check", "unknown-member", "error", 2, "[Missing]", 22),
        ("lint", "iferror", "warning", 0, "IFERROR", 14),
    ] {
        let result: CommandResult = serde_json::from_str(&run(cmd, "json", status)).unwrap();
        let d = &result.diagnostics[0];
        assert_eq!(d.code, code);
        assert_eq!(d.span.start as usize, model.find(token).unwrap());
        let location = d.location.as_ref().unwrap();
        assert_eq!((location.line, location.column), (3, column));
        let summary = run(cmd, "summary", status);
        assert_eq!(summary.lines().count(), 1);
        assert!(
            summary.contains(&format!(
                "Café #\\#1;]%.tmdl:3:{column}: {level} [{code}] measure T[M]:"
            )),
            "{summary}"
        );
        let azure = run(cmd, "azure", status);
        assert!(azure.starts_with(&format!("##vso[task.logissue type={level};code={code};")));
        assert!(azure.contains(&format!(
            "Café ##1%3B%5D%AZP25.tmdl;linenumber=3;columnnumber={column};"
        )));
        let sarif: serde_json::Value = serde_json::from_str(&run(cmd, "sarif", status)).unwrap();
        let report = &sarif["runs"][0];
        assert_eq!(report["columnKind"], "utf16CodeUnits");
        assert_eq!(report["invocations"][0]["executionSuccessful"], true);
        let finding = &report["results"][0];
        assert_eq!(finding["level"], level);
        assert_eq!(finding["ruleId"], code);
        let at = &finding["locations"][0]["physicalLocation"];
        assert_eq!(
            at["region"],
            serde_json::json!({"startLine":3,"startColumn":column})
        );
        assert!(
            at["artifactLocation"]["uri"]
                .as_str()
                .unwrap()
                .ends_with("Caf%C3%A9%20%23%231%3B%5D%25.tmdl")
        );
    }
}

#[test]
fn sarif_separates_inline_findings_and_coverage_notes_from_load_failures() {
    let report = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .args(["check", "--format", "sarif"])
            .args(args)
            .output()
            .unwrap();
        let sarif: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(2), "{sarif}");
        sarif["runs"][0].clone()
    };
    let inline = report(&[SCHEMA, "--query", "EVALUATE {1 + }"]);
    assert_eq!(inline["results"], serde_json::json!([]));
    let invocation = &inline["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], true);
    let notes = invocation["toolExecutionNotifications"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n["level"] == "error" && n["descriptor"]["id"].is_string())
    );
    assert!(notes.iter().any(|n| {
        n["message"]["text"]
            .as_str()
            .unwrap()
            .contains("Saved schema:")
    }));

    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("bad.tmdl"),
        "table T\n\tcolumn C\n\tcolumn D\n\t\tsortByColumn: 'C\n",
    )
    .unwrap();
    let failed = report(&[root.path().to_str().unwrap()]);
    assert_eq!(failed["invocations"][0]["executionSuccessful"], false);
    assert!(
        failed["invocations"][0]["toolExecutionNotifications"]
            .to_string()
            .contains("incomplete model")
    );
}

#[test]
fn query_owners_and_untrusted_messages_survive_ci_formatting() {
    let root = tempfile::tempdir().unwrap();
    let query = "\u{feff}DEFINE MEASURE T[Ratio] = IFERROR(1/0, 0)\r\nEVALUATE { [Ratio] }";
    std::fs::write(root.path().join("a.dax"), query).unwrap();
    std::fs::write(
        root.path().join("daxlint.yaml"),
        "rules:\n  iferror:\n    message: \"bad%0A;]\\r\\n##vso[task.complete]oops ##[error]\"\n",
    )
    .unwrap();
    let run = |format| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root.path())
            .args(["lint", "--format", format, "a.dax"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let json = run("json");
    assert!(!json.contains("##"));
    let result: CommandResult = serde_json::from_str(&json).unwrap();
    for d in &result.diagnostics {
        let loc = d.location.as_ref().unwrap();
        assert_eq!(loc.object.to_string(), "measure T[Ratio]");
        assert_eq!(loc.column, d.span.start as usize - 3 + 1);
    }
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.message.contains("\r\n##vso["))
    );
    let azure = run("azure");
    assert_eq!(azure.matches("##").count(), 1, "{azure}");
    assert_eq!(azure.lines().count(), 2);
    assert!(azure.contains("bad%AZP250A%3B%5D%0D%0A"));
    assert!(!run("summary").contains("##"));
    assert!(!run("sarif").contains("##"));
    std::fs::write(
        root.path().join("daxlint.yaml"),
        "rules: {divide: {ignore: [{object: {kind: measure, table: T, name: Ratio}}]}}",
    )
    .unwrap();
    let result: CommandResult = serde_json::from_str(&run("json")).unwrap();
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].code, "iferror");
}

#[test]
fn lint_discovers_sparse_rules_without_altering_check() {
    let root = std::env::temp_dir().join(format!("daxwright-lint-{}", std::process::id()));
    let folder = root.join("definition");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("model.tmdl"),
        "table T\n\tmeasure M = IFERROR(1, 0)\n",
    )
    .unwrap();
    let path = folder.to_str().unwrap();
    assert_eq!(command("lint", &[path]).diagnostics[0].code, "iferror");
    std::fs::write(root.join("daxlint.yaml"), "rules:\n  iferror: error\n").unwrap();
    assert_eq!(command("lint", &[path]).outcome.exit_code(), 2);
    assert_eq!(command("lint", &[path, "--init"]).outcome.exit_code(), 0);
    assert_eq!(command("lint", &[path]).outcome.exit_code(), 0);
    let config = folder.join("daxlint.yaml");
    std::fs::write(&config, "rules:\n  iferrors: error\n").unwrap();
    assert_eq!(command("lint", &[path, "--init"]).outcome.exit_code(), 2);
    assert!(
        matches!(command("lint", &[path]).outcome, dax_contract::Outcome::Refused {reason,..} if reason.contains("iferrors"))
    );
    assert!(check(&[path]).diagnostics.is_empty());
    let explicit = root.join("daxlint.yaml");
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .args(["lint", path, "--rule", "iferror", "--config"])
        .arg(explicit)
        .output()
        .unwrap();
    assert!(out.status.success());
    let yaml = String::from_utf8(out.stdout).unwrap();
    assert!(yaml.contains("severity: error") && yaml.contains("pattern: IFERROR"));
    std::fs::remove_dir_all(root).unwrap();
}

fn check(args: &[&str]) -> CommandResult {
    command("check", args)
}

#[test]
fn broken_model_calls_fail_the_folder_and_each_input_mode() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    std::fs::write(
        root.path().join("functions.tmdl"),
        "function 'Local.Two' = (a, b) => a + b\nfunction 'Local.Caller' = () => Local.Two(1)\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("T.tmdl"),
        "table T\n\tmeasure U = Local.Gone(1)\n\tmeasure Three = local.two(1,2,3)\n",
    )
    .unwrap();
    let result = check(&[path]);
    assert_eq!(result.outcome.exit_code(), 2, "{result:?}");
    assert_eq!(result.diagnostics.len(), 3, "{result:?}");
    let coverage = result.coverage.as_ref().unwrap();
    assert_eq!(coverage.checked["functions"], 2);
    assert_eq!(coverage.checked["measures"], 2);
    assert!(coverage.skipped.is_empty());
    for (code, part) in [
        ("unknown-function", "Local.Gone"),
        ("argument-count", "Local.Two expects 2 arguments; got 1"),
        ("argument-count", "Local.Two expects 2 arguments; got 3"),
    ] {
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error
                    && d.code == code
                    && d.message.contains(part)),
            "{result:?}"
        );
    }
    for (flag, text) in [
        ("--expression", "Local.Two(1)"),
        ("--query", "EVALUATE {Local.Two(1,2,3)}"),
    ] {
        let result = check(&[path, flag, text]);
        assert_eq!(result.outcome.exit_code(), 2);
        assert_eq!(result.diagnostics[0].code, "argument-count");
    }
    std::fs::write(root.path().join("one.dax"), "EVALUATE { Local.Two() }").unwrap();
    std::fs::write(root.path().join("two.dax"), "EVALUATE { Gone.Last() }").unwrap();
    let files = check(&[path, "--file", path]);
    assert_eq!(files.outcome.exit_code(), 2);
    assert_eq!(files.diagnostics.len(), 2);
    assert_eq!(files.coverage.unwrap().checked["queries"], 2);
    assert!(
        files
            .diagnostics
            .iter()
            .all(|d| matches!(d.span.source, Source::DaxFile { .. })
                && d.severity == Severity::Error)
    );
}

#[test]
fn strict_model_check_closes_catalog_gaps_without_rejecting_builtins_by_default() {
    for expr in [
        "FutureFunction()",
        "info /* family */ . view.Future()",
        "STDEV.Future(1)",
    ] {
        let normal = check(&[LAB, "--expression", expr]);
        assert_eq!(normal.outcome.exit_code(), 0, "{normal:?}");
        assert_eq!(normal.diagnostics[0].severity, Severity::Warning);
        let strict = check(&[LAB, "--strict", "--expression", expr]);
        assert_eq!(strict.outcome.exit_code(), 2);
        assert_eq!(strict.diagnostics[0].code, "unknown-function");
        assert_eq!(strict.diagnostics[0].severity, Severity::Error);
    }
    for expr in ["VAR.P(Dispatch[Units])", "INFO.VIEW.MEASURES()"] {
        let result = check(&[LAB, "--expression", expr, "--strict"]);
        assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    }
    let missing = check(&[LAB, "--expression", "Gone.Last()"]);
    assert_eq!(missing.outcome.exit_code(), 2, "{missing:?}");
}

const SCHEMA: &str = "../../fixtures/app/schema.json";

fn in_project(root: &std::path::Path, args: &[&str]) -> CommandResult {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    let result: CommandResult = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(result.outcome.exit_code().into()));
    result
}

#[test]
fn project_gate_is_opt_in_and_resolves_the_whole_app_from_a_subfolder() {
    let dir = std::path::Path::new("../../fixtures/project/src/queries");
    let result = in_project(dir, &["check", "--project", "--strict"]);
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    let paths: Vec<_> = result
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.code, "schema-coverage");
            let Source::DaxFile { path } = &d.span.source else {
                panic!()
            };
            std::path::Path::new(path)
        })
        .collect();
    assert_eq!(paths.len(), 2);
    assert!(paths[0].ends_with("queries/parts.dax"));
    assert!(paths[1].ends_with("queries/stock/top.dax"));
    assert_eq!(
        in_project(dir, &["check", "--project"]).outcome.exit_code(),
        1
    );
    let plain = in_project(
        dir,
        &[
            "check",
            "../../stock.json",
            "--file",
            "stock/top.dax",
            "--strict",
        ],
    );
    assert_eq!(plain.diagnostics[0].code, "missing-parameter");
}

#[test]
fn project_checks_report_unsupported_defaults_only_at_their_uses_and_keep_other_findings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::copy(SCHEMA, root.join("schema.json")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    write(
        "dax-interact.config.json",
        r#"{
        "schema":"schema.json", "strict":true,
        "parameters":{"filters":{"kind":"filterSlot"},"n":{"kind":"scalar","default":1.25}},
        "queries":{"*.dax":{"parameters":{"N":{"kind":"scalar","default":2.5}}},
                   "ok.dax":{"parameters":{"n":{"kind":"scalar","default":9007199254740993}}}}
    }"#,
    );
    write("ok.dax", "EVALUATE { @N, Lab.Twice(1) }");
    write("calendar.dax", "EVALUATE DATESWTD(Seasons)");
    let check = || in_project(root, &["check", "--project"]);
    let passed = check();
    assert_eq!(passed.outcome.exit_code(), 0, "{passed:?}");
    assert_eq!(
        passed
            .diagnostics
            .iter()
            .filter(|d| d.message.contains("Not checked"))
            .count(),
        2
    );
    write("typo.dax", "EVALUATE VALUES(Parts[Typo])");
    assert_eq!(check().outcome.exit_code(), 1);
    write("bad.dax", "EVALUATE { @n, @filters }");
    let bad = check();
    assert_eq!(bad.outcome.exit_code(), 2);
    assert!(bad.diagnostics.iter().any(|d| d.code == "unknown-member"));
    let invalid: Vec<_> = bad
        .diagnostics
        .iter()
        .filter(|d| d.code == "invalid-parameter")
        .collect();
    assert_eq!(invalid.len(), 2, "{bad:?}");
    for d in invalid {
        let Source::DaxFile { path } = &d.span.source else {
            panic!()
        };
        assert!(path.ends_with("bad.dax"));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            d.message
                .contains(&text[d.span.start as usize..d.span.end as usize])
        );
        assert!(d.message.contains("dax-interact"));
    }
    write("bad.dax", &"EVALUATE { 1 + }\n".repeat(33));
    let truncated = check();
    assert!(truncated.truncated && truncated.outcome.exit_code() == 2);
}

#[test]
fn nearest_project_must_be_valid_and_select_queries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir(&root).unwrap();
    let config = "dax-interact.config.json";
    std::fs::write(tmp.path().join(config), "not JSON").unwrap();
    std::fs::copy(SCHEMA, root.join("schema.json")).unwrap();
    std::fs::write(root.join("q.dax"), "EVALUATE Parts").unwrap();
    for (settings, reason) in [
        (r#""include":["*.dax","none/*.dax"]"#, "none/*.dax"),
        (r#""exclude":["*.dax"]"#, "no .dax"),
        (r#""queries":{"other.dax":{}}"#, "other.dax"),
        (r#""queries":{"q.dax":{"model":"other"}}"#, "unknown model"),
        (r#""queries":{"q.dax":{"typo":true}}"#, "typo"),
        (r#""strict":true,"strict":false"#, "duplicate"),
        (
            r#""queries":{"*.dax":{"strict":false},"q*.dax":{"strict":true}}"#,
            "conflicting",
        ),
    ] {
        std::fs::write(
            root.join(config),
            format!(r#"{{"schema":"schema.json",{settings}}}"#),
        )
        .unwrap();
        let result = in_project(&root, &["check", "--project", "--strict"]);
        let dax_contract::Outcome::Refused {
            reason: message, ..
        } = result.outcome
        else {
            panic!()
        };
        assert!(message.to_lowercase().contains(reason), "{message}");
    }
    std::fs::write(
        root.join(config),
        r#"{"schema":"schema.json","strict":true}"#,
    )
    .unwrap();
    assert_eq!(
        in_project(&root, &["check", "--project"])
            .outcome
            .exit_code(),
        0
    );
}

#[test]
fn project_suite_resolves_relative_files_and_keeps_explicit_case_values() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("tests");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        root.join("model.tmdl"),
        "table T\n\tcolumn K\n\t\tdataType: int64\n",
    )
    .unwrap();
    std::fs::write(root.join("q.dax"), "EVALUATE ROW(\"out\", @n + @extra)").unwrap();
    std::fs::write(root.join("dax-interact.config.json"), r#"{
        "parameters":{"extra":{"kind":"scalar","default":1}},
        "queries":{"q.dax":{"parameters":{"n":{"kind":"scalar","default":1.25}},
          "expectedOutputs":[{"ordinal":0,"name":"out","role":"expression","lineage":{"kind":"unknown"}}]}}
    }"#).unwrap();
    std::fs::write(dir.join("suite.json"), r#"{"cases":[
        {"id":"bad","kind":"dev model","input":{"queryFile":"../q.dax"},"expect":{"structure":{}}},
        {"id":"ok","kind":"dev model","input":{"queryFile":"../q.dax"},"parameters":{"N":{"kind":"integer","value":"7"}},"expect":{"structure":{}}}
    ]}"#).unwrap();
    let args = [
        "test",
        "suite.json",
        "--model",
        "..",
        "--check",
        "--project",
    ];
    let result = in_project(&dir, &args);
    assert_eq!(result.outcome.exit_code(), 2, "{result:?}");
    let cases = result.tests.unwrap().cases;
    assert_eq!(cases[0].verdict, dax_contract::TestVerdict::NotRun);
    assert!(cases[0].message.contains("@n"));
    assert_eq!(cases[1].verdict, dax_contract::TestVerdict::Checked);
    let selected = in_project(&dir, &[&args[..], &["--case", "ok"]].concat());
    assert_eq!(selected.outcome.exit_code(), 0, "{selected:?}");
}

#[test]
fn app_queries_use_one_saved_schema_without_sign_in() {
    let top = "../../fixtures/app/top.dax";
    let params = r#"{"n":{"kind":"integer","value":"2"}}"#;
    let result = check(&[SCHEMA, "--file", top, "--parameters", params]);
    assert!(
        matches!(result.outcome, dax_contract::Outcome::Degraded { engine: None, reason }
        if reason.contains("measure expressions") && reason.contains("calendars"))
    );
    assert!(result.diagnostics.is_empty() && !result.truncated);

    let path = "../../fixtures/app/typo.dax";
    let result = check(&[
        SCHEMA,
        "--file",
        "../../fixtures/app",
        "--parameters",
        params,
    ]);
    let [typo] = result.diagnostics.as_slice() else {
        panic!("{result:?}")
    };
    assert_eq!(typo.code, "unknown-member");
    assert_eq!(typo.severity, Severity::Warning);
    let Source::DaxFile { path: found } = &typo.span.source else {
        panic!()
    };
    assert_eq!(std::path::Path::new(found), std::path::Path::new(path));
    assert_eq!((typo.span.start, typo.span.end), (24, 31));
    assert_eq!(&std::fs::read_to_string(found).unwrap()[24..31], "[Unist]");

    let missing = check(&[SCHEMA, "--file", top]);
    assert_eq!(missing.outcome.exit_code(), 2);
    assert_eq!(missing.diagnostics[0].code, "missing-parameter");
    let unused = check(&[SCHEMA, "--query", "EVALUATE Parts", "--parameters", params]);
    assert_eq!(unused.outcome.exit_code(), 2);
    assert_eq!(unused.diagnostics[0].code, "unused-parameter");
    let scalar = check(&[SCHEMA, "--query", "EVALUATE [Total Units]"]);
    assert_eq!(scalar.outcome.exit_code(), 2);
    assert_eq!(scalar.diagnostics[0].code, "evaluate-table");
    let function = check(&[SCHEMA, "--query", "EVALUATE { Lab.Twice(2) }"]);
    assert_eq!(function.diagnostics[0].severity, Severity::Warning);
    assert_eq!(function.diagnostics[0].code, "unknown-function");
    assert_eq!(check(&[SCHEMA]).outcome.exit_code(), 2);
    assert_eq!(check(&[SCHEMA, "--expression", "1"]).outcome.exit_code(), 2);
}

#[test]
fn strict_saved_schema_gates_the_query_folder_on_representable_names() {
    let result = check(&[SCHEMA, "--file", "../../fixtures/app/queries", "--strict"]);
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert!(!result.truncated);
    let [note] = result.diagnostics.as_slice() else {
        panic!("{result:?}")
    };
    assert_eq!(note.severity, Severity::Info);
    assert!(
        note.message.contains("visible names only") && note.message.contains("measure expressions")
    );

    let result = check(&[
        SCHEMA,
        "--strict",
        "--file",
        "../../fixtures/app",
        "--parameters",
        r#"{"n":{"kind":"integer","value":"2"}}"#,
    ]);
    assert_eq!(result.outcome.exit_code(), 1, "{result:?}");
    let typo = &result.diagnostics[0];
    assert_eq!(typo.code, "unknown-member");
    assert_eq!(typo.severity, Severity::Warning);
    let Source::DaxFile { path } = &typo.span.source else {
        panic!()
    };
    assert_eq!(
        std::path::Path::new(path),
        std::path::Path::new("../../fixtures/app/typo.dax")
    );
    assert_eq!((typo.span.start, typo.span.end), (24, 31));
    for query in [
        "EVALUATE Missing",
        "EVALUATE { [Missing] }",
        "EVALUATE DATESYTD(Parts[Missing])",
        "EVALUATE { Lab.Twice([Missing]) }",
        "EVALUATE { Parts[_Total Units Goal] }",
    ] {
        let result = check(&[SCHEMA, "--query", query, "--strict"]);
        assert_eq!(result.outcome.exit_code(), 1, "{query}: {result:?}");
    }
}

#[test]
fn strict_saved_schema_discloses_uncheckable_names_without_failing() {
    for (query, kind) in [
        ("EVALUATE { Lab.Twice(2) }", "model function"),
        ("EVALUATE DATESWTD(Seasons)", "calendar"),
        ("EVALUATE DATESYTD('Fiscal')", "calendar"),
        ("EVALUATE { [_Total Units Goal] }", "KPI"),
    ] {
        let result = check(&[SCHEMA, "--query", query, "--strict"]);
        assert_eq!(result.outcome.exit_code(), 0, "{query}: {result:?}");
        let skipped = &result.diagnostics[0];
        assert_eq!(skipped.severity, Severity::Info);
        assert!(skipped.message.contains("Not checked") && skipped.message.contains(kind));
        assert!(skipped.span.end > skipped.span.start);
    }
}

#[test]
fn strict_saved_schema_never_passes_truncation_or_invalid_input() {
    let query = "EVALUATE {1 + }\n".repeat(33);
    let result = check(&[SCHEMA, "--query", &query, "--strict"]);
    assert!(result.truncated);
    assert_eq!(result.outcome.exit_code(), 2);
    assert_eq!(
        check(&[SCHEMA, "--query", "EVALUATE { @n }", "--strict"])
            .outcome
            .exit_code(),
        2
    );
    assert_eq!(
        check(&[LAB, "--query", "EVALUATE Dispatch", "--strict"])
            .outcome
            .exit_code(),
        0
    );
}

#[test]
fn invalid_saved_schemas_refuse_before_binding_or_connecting() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("schema.json");
    let path = file.to_str().unwrap();
    let text = std::fs::read_to_string(SCHEMA).unwrap();
    let mut positional: serde_json::Value = serde_json::from_str(&text).unwrap();
    positional["tables"][0] = serde_json::json!(["Dispatch", false, false]);
    for invalid in [
        positional.to_string(),
        text.replace("\"caseSensitive\": false", "\"truncated\": true"),
        text.replace(
            "\"caseSensitive\": false",
            "\"caseSensitive\": false, \"caseSensitive\": true",
        ),
        text.replace(
            "\"caseSensitive\": false",
            "\"caseSensitive\": false, \"collation\":\"Latin1_General_CS_AS\"",
        ),
        text.replace("\"measures\":", "\"definitions\":"),
        text.replace("\"Units\"", "\"SKU\""),
        text.replace("\"Total Units\"", "\"total fee\""),
        text.replace("\"Total Fee\"", "\"Fee\""),
        text.replace("\"sortByColumn\": \"Sku\"", "\"sortByColumn\": \"Missing\""),
        text.replace(
            "\"isKey\": true",
            "\"sortByColumn\": \"Part\", \"isKey\": true",
        ),
        text.replace("\"toColumn\": \"Sku\"", "\"toColumn\": \"Missing\""),
        text.replace("\"OneDirection\"", "\"sideways\""),
        text.replace("\"int64\"", "\"made-up\""),
    ] {
        std::fs::write(&file, invalid).unwrap();
        let result = check(&[path, "--query", "EVALUATE [Total Units]"]);
        assert!(
            matches!(result.outcome, dax_contract::Outcome::Refused { engine: None, ref reason }
            if reason.contains("Invalid schema")),
            "{result:?}"
        );
        assert!(result.diagnostics.is_empty());
    }
    let args = ["--desktop", "1", "--output", path];
    let result = command("schema", &args);
    assert!(
        matches!(result.outcome, dax_contract::Outcome::Refused { engine: None, reason }
        if reason.contains("--case-sensitive"))
    );
    let before = std::fs::read(&file).unwrap();
    let result = command(
        "schema",
        &[&args[..], &["--case-sensitive", "false", "--check"]].concat(),
    );
    assert!(matches!(
        result.outcome,
        dax_contract::Outcome::Refused { engine: None, .. }
    ));
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn lint_accepts_app_files_with_or_without_model_and_parameter_values() {
    let root = std::env::temp_dir().join(format!("daxwright-lint-files-{}", std::process::id()));
    let page = root.join("page");
    std::fs::create_dir_all(&page).unwrap();
    let file = page.join("orders.DAX");
    let text = "\u{feff}// café\r\nDEFINE MEASURE Dispatch[Billed] = 1 EVALUATE TOPN(@n, Dispatch, Dispatch[Units])";
    std::fs::write(&file, text).unwrap();
    std::fs::write(root.join("other.dax"), "EVALUATE Dispatch").unwrap();
    std::fs::write(root.join("ignored.txt"), "EVALUATE Dispatch").unwrap();
    let folder = root.to_str().unwrap();
    let path = file.to_str().unwrap();
    let result = command("lint", &["--file", folder]);
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert_eq!(result.diagnostics.len(), 2, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "unbounded-table");
    let d = &result.diagnostics[1];
    assert_eq!(d.code, "topn-order-by");
    assert_eq!(d.span.source, Source::DaxFile { path: path.into() });
    assert!(text[d.span.start as usize..].starts_with("TOPN"));
    assert_eq!(command("lint", &[folder]).diagnostics, result.diagnostics);
    assert_eq!(
        command("lint", &[path]).diagnostics,
        std::slice::from_ref(d)
    );
    assert_eq!(command("lint", &[path, "--init"]).outcome.exit_code(), 0);
    let local = page.join("daxlint.yaml");
    assert!(local.is_file());
    std::fs::write(local, "rules: {topn-order-by: error}").unwrap();
    let rule = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .args(["lint", path, "--rule", "topn-order-by"])
        .output()
        .unwrap();
    assert!(rule.status.success());
    assert!(
        String::from_utf8(rule.stdout)
            .unwrap()
            .contains("severity: error")
    );
    assert_eq!(
        command("lint", &[path, "--query", "EVALUATE {1}"])
            .outcome
            .exit_code(),
        2
    );
    let values = r#"{"n":{"kind":"currency","value":"10000"}}"#;
    let bound = command("lint", &[LAB, "--file", path, "--parameters", values]);
    assert_eq!(bound.outcome.exit_code(), 0, "{bound:?}");
    assert_eq!(bound.diagnostics[0].code, "shadowed-measure");
    assert_eq!(bound.diagnostics[1], *d);
    assert_eq!(
        command("lint", &[path, "--parameters", "no"])
            .outcome
            .exit_code(),
        2
    );
    std::fs::write(root.join("daxlint.yaml"), "rules: {topn-order-by: error}").unwrap();
    assert_eq!(command("lint", &[folder]).outcome.exit_code(), 2);
    std::fs::write(root.join("other.dax"), "EVALUATE (").unwrap();
    assert_eq!(
        command("lint", &[LAB, "--file", folder])
            .outcome
            .exit_code(),
        1
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn query_files_keep_their_own_spans_and_share_only_the_supplied_values() {
    let root = std::env::temp_dir().join(format!("daxwright-files-{}", std::process::id()));
    let page = root.join("page");
    std::fs::create_dir_all(&page).unwrap();
    let file = page.join("sales.DAX");
    let query = "\u{feff}// café\r\nEVALUATE ROW(\"amount\", @Amount)";
    std::fs::write(&file, query).unwrap();
    std::fs::write(root.join("other.dax"), "EVALUATE { [Missing] }").unwrap();
    std::fs::write(root.join("ignored.txt"), "not a query").unwrap();
    let folder = root.to_str().unwrap();
    let path = file.to_str().unwrap();
    let bad = check(&[LAB, "--file", folder]);
    assert_eq!(bad.diagnostics.len(), 2, "{:?}", bad.diagnostics);
    let missing = bad
        .diagnostics
        .iter()
        .find(|d| d.code == "missing-parameter")
        .unwrap();
    assert_eq!(missing.span.source, Source::DaxFile { path: path.into() });
    let location = missing.location.as_ref().unwrap();
    assert_eq!((location.line, location.column), (2, 24));
    assert_eq!(location.object.kind, "query");
    assert_eq!(
        &query[missing.span.start as usize..missing.span.end as usize],
        "@Amount"
    );
    let values = r#"{"amount":{"kind":"currency","value":"10000"}}"#;
    let refused = command(
        "equiv",
        &[
            "--desktop",
            "1",
            "--file",
            path,
            "--compare-file",
            path,
            "--parameters",
            values,
            "--parameters",
            "{}",
            "--filter",
            "Dispatch[Units] > 0",
        ],
    );
    assert_eq!(refused.diagnostics[0].code, "missing-parameter");
    assert!(
        matches!(refused.outcome, dax_contract::Outcome::Refused {reason,..} if reason.contains("set 2"))
    );
    let limited = command(
        "equiv",
        &[
            "--desktop",
            "1",
            "--file",
            path,
            "--compare",
            "EVALUATE {@Amount}",
            "--parameters",
            values,
            "--parameters",
            values,
            "--filter",
            "Dispatch[Units] > 0",
            "--filter",
            "Dispatch[Units] = 0",
            "--max-queries",
            "11",
        ],
    );
    assert!(
        matches!(limited.outcome, dax_contract::Outcome::Refused {reason,..} if reason.contains("12 executions"))
    );
    assert_eq!(
        check(&[LAB, "--file", path, "--parameters", values])
            .outcome
            .exit_code(),
        0
    );
    std::fs::write(root.join("other.dax"), "EVALUATE { [Billed] }").unwrap();
    assert_eq!(
        check(&[LAB, "--file", folder, "--parameters", values])
            .outcome
            .exit_code(),
        0
    );
    let cell = r#"{"resultSet":0,"column":"[amount]","row":{}}"#;
    for name in ["run", "probe", "explain", "why_blank", "profile"] {
        let mut args = vec!["--desktop", "1", "--file", path];
        if !matches!(name, "run" | "profile") {
            args.extend(["--cell", cell]);
        }
        if name == "probe" {
            args.extend(["--node", "list"]);
        }
        let result = command(name, &args);
        assert_eq!(result.diagnostics[0].code, "missing-parameter", "{name}");
    }
    let compared = command(
        "profile",
        &[
            "--desktop",
            "1",
            "--file",
            path,
            "--parameters",
            values,
            "--compare",
            "EVALUATE { @other }",
        ],
    );
    assert_eq!(compared.diagnostics[0].code, "missing-parameter");
    std::fs::remove_dir_all(root).unwrap();
}

fn command(name: &str, args: &[&str]) -> CommandResult {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .arg(name)
        .args(args)
        .output()
        .unwrap();
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    let result: CommandResult = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(result.outcome.exit_code().into()));
    assert_eq!(
        out.stdout,
        format!("{}\n", serde_json::to_string(&result).unwrap()).as_bytes()
    );
    result
}

#[test]
#[cfg(feature = "live-tests")]
#[ignore = "requires a synthetic service model and trace permissions"]
fn rank_skips_only_the_bound_omission_rejected_by_the_engine() {
    use dax_contract::Outcome;
    let workspace = std::env::var("DAX_WORKSPACE").unwrap();
    let model = std::env::var("DAX_MODEL").unwrap();
    let profile = |query| {
        command(
            "profile",
            &[
                "--service",
                &workspace,
                &model,
                "--query",
                query,
                "--rank",
                "--parameters",
                r#"{"p":{"kind":"integer","value":"4"}}"#,
            ],
        )
    };
    // The natural join uses the shared name without an explicit column
    // reference. Only the engine detects the missing key after omission.
    let result = profile(
        r#"DEFINE VAR t = ROW("JoinKey",@p,"Other",@p+1,"Last",@p+2)
        EVALUATE FILTER(t, COUNTROWS(NATURALINNERJOIN(t, ROW("JoinKey",@p))) > 0)"#,
    );
    let Outcome::Degraded {
        engine: Some(engine),
        ..
    } = result.outcome
    else {
        panic!("expected a partial ranking");
    };
    assert_eq!(engine.used.queries, 4 + 3 * 3);
    let report = engine.profile.unwrap();
    assert!(result.truncated && report.hint.is_none());
    let ranking = report.ranking.unwrap();
    assert!(!ranking.complete);
    assert_eq!(ranking.columns.len(), 3);
    let column = |name: &str| ranking.columns.iter().find(|c| c.column == name).unwrap();
    let rejected = column("JoinKey");
    assert!(
        rejected
            .reason
            .as_deref()
            .unwrap()
            .contains("Engine rejected")
    );
    assert!(rejected.runs.is_empty() && rejected.saved_ms.is_none());
    assert_ne!(rejected.saving_above_noise, Some(true));
    for valid in [column("Other"), column("Last")] {
        assert!(valid.reason.is_none() && valid.saved_ms.is_some());
        assert_eq!(valid.measured, 3);
    }
    let baseline = profile(
        r#"DEFINE VAR t = ROW("Other",@p+1,"Last",@p+2)
        EVALUATE FILTER(t, COUNTROWS(NATURALINNERJOIN(t, ROW("JoinKey",@p))) > 0)"#,
    );
    assert!(
        matches!(baseline.outcome, Outcome::Refused {engine: Some(usage), ..}
        if usage.used.queries == 1 && usage.profile.is_none())
    );
}

#[test]
fn profile_checks_parameters_in_both_expanded_equiv_queries_before_connecting() {
    let profile = |left, right| {
        command(
            "profile",
            &[
                "--desktop",
                "1",
                "--query",
                r#"EVALUATE ROW("value", [__equiv])"#,
                "--equiv",
                left,
                right,
                "--parameters",
                r#"{"p":{"kind":"integer","value":"4"}}"#,
                "--max-queries",
                "1",
            ],
        )
    };
    let valid = profile("@p", "@P + 0");
    assert!(valid.diagnostics.is_empty());
    assert!(
        matches!(valid.outcome, dax_contract::Outcome::Refused { reason, .. }
        if reason.contains("budget"))
    );
    for (left, right) in [("@p + @q", "@p"), ("@p", "@p + @q")] {
        let missing = profile(left, right);
        assert_eq!(missing.diagnostics[0].code, "missing-parameter");
        assert!(missing.diagnostics[0].message.contains("@q"));
    }
    assert_eq!(profile("@p", "1").diagnostics[0].code, "unused-parameter");
}

#[test]
fn trace_commands_reject_view_as_and_underfunded_warmups_before_connecting() {
    for name in ["profile", "cleanup"] {
        for flag in ["--role", "--as-user"] {
            let result = command(name, &["--desktop", "1", flag, "hidden"]);
            assert!(
                matches!(result.outcome, dax_contract::Outcome::Refused { engine: None, reason }
                if reason.contains("View As") && !reason.contains("hidden"))
            );
        }
    }
    let result = command(
        "profile",
        &[
            "--desktop",
            "1",
            "--query",
            "EVALUATE {1}",
            "--runs",
            "2",
            "--compare",
            "EVALUATE {2}",
            "--max-queries",
            "5",
        ],
    );
    let json = serde_json::to_value(&result).unwrap();
    let ids = &json["engine"]["fingerprints"];
    assert_eq!(ids["input"]["version"], 1);
    assert_ne!(ids["input"]["exact"], ids["compare"]["exact"]);
    assert_eq!(ids["input"]["shape"], ids["compare"]["shape"]);
    assert!(
        matches!(result.outcome, dax_contract::Outcome::Refused { engine: Some(usage), reason }
        if reason.contains("warm-ups") && usage.used.queries == 0)
    );
}

#[test]
fn run_fingerprints_the_supplied_kind_and_never_recovers_a_partial_query() {
    let input = |flag, text| {
        let reply = command("run", &["--desktop", "1", flag, text, "--role", "a,b"]);
        serde_json::to_value(reply).unwrap()["engine"]["fingerprints"]["input"].clone()
    };
    assert_eq!(input("--expression", "1")["sourceKind"], "expression");
    let query = input("--query", "EVALUATE FILTER('Sales', sales[Amount] > (100))");
    assert_eq!(query["sourceKind"], "query");
    assert_eq!(query["exact"], "1c8f7c5475ba36ab6d77686ae84a8fc6");
    assert_eq!(query["shape"], "4f60a79306cadebacbca38584533fb0f");
    let invalid = input("--query", "EVALUATE {1} EVALUATE (");
    assert!(invalid["unavailable"].is_string() && invalid.get("shape").is_none());
}

#[test]
fn live_commands_pass_the_whole_identity_to_the_driver_before_any_query() {
    let cell = r#"{"row":{},"column":"[v]","resultSet":0}"#;
    for (name, inputs) in [
        ("run", &["--expression", "1"][..]),
        ("equiv", &["1", "2"]),
        (
            "probe",
            &["--query", "EVALUATE {1}", "--cell", cell, "--node", "list"],
        ),
        ("explain", &["--query", "EVALUATE {1}", "--cell", cell]),
        ("diverge", &["1", "2"]),
        (
            "why_blank",
            &["--query", "EVALUATE {BLANK()}", "--cell", cell],
        ),
    ] {
        for (options, expected) in [
            (&["--role", "One,Two", "--role", "Reader"][..], "role names"),
            (&["--role", "Reader", "--as-user", ""], "effective user"),
        ] {
            let args = [&["--service", "invalid", "lab"][..], options, inputs].concat();
            let result = command(name, &args);
            assert!(
                matches!(result.outcome, dax_contract::Outcome::Refused { engine: Some(usage), reason }
                if reason.contains(expected) && usage.used.queries == 0 && usage.identity.is_none())
            );
        }
    }
}

#[test]
fn check_does_not_impersonate_and_a_second_user_cannot_replace_the_first() {
    for args in [
        ["--role", "Reader"],
        ["--as-user", "viewer@example.invalid"],
    ] {
        assert!(matches!(
            check(&[LAB, args[0], args[1]]).outcome,
            dax_contract::Outcome::Refused { engine: None, .. }
        ));
    }
    assert!(matches!(
        command(
            "equiv",
            &[
                "--desktop",
                "1",
                "1",
                "2",
                "--as-user",
                "a",
                "--as-user",
                "b"
            ]
        )
        .outcome,
        dax_contract::Outcome::Refused { engine: None, .. }
    ));
}

#[test]
fn probe_passes_service_target_to_xmla_address_validation() {
    let result = command(
        "probe",
        &[
            "--service",
            "unreachable",
            "sample",
            "--query",
            "EVALUATE {1}",
            "--cell",
            r#"{"row":{},"column":"[v]","resultSet":0}"#,
            "--node",
            "list",
        ],
    );
    assert_eq!(result.diagnostics[0].code, "probe-metadata");
    assert!(
        matches!(result.outcome,dax_contract::Outcome::Refused{engine:Some(usage),reason} if usage.used.queries==0 && reason.starts_with("XMLA connection:"))
    );
}

#[test]
fn explain_accepts_a_whole_tree_or_path_and_uses_its_own_budget() {
    let args = [
        "--service",
        "unreachable",
        "sample",
        "--query",
        "EVALUATE {1}",
        "--cell",
        r#"{"row":{},"column":"[v]","resultSet":0}"#,
    ];
    for extra in [
        &[][..],
        &[
            "--node",
            r#"["id"]"#,
            "--edits",
            LAB,
            "--max-queries",
            "4",
            "--row-limit",
            "2",
        ],
    ] {
        let result = command("explain", &[&args[..], extra].concat());
        let dax_contract::Outcome::Refused {
            engine: Some(usage),
            reason,
        } = result.outcome
        else {
            panic!()
        };
        assert!(reason.starts_with("XMLA connection:"));
        assert_eq!(usage.budget.queries, if extra.is_empty() { 32 } else { 4 });
        assert_eq!(usage.used.queries, 0);
    }
    for extra in [
        ["--node", "list"],
        ["--node", "[]"],
        ["--row-limit", "0"],
        ["--row-limit", "1001"],
        ["--max-queries", "0"],
        ["--cell", "{}"],
    ] {
        let result = command("explain", &[&args[..], &extra].concat());
        assert_eq!(result.diagnostics[0].code, "explain-input");
    }
}

#[test]
fn equiv_rejects_ambiguous_modes_and_invalid_budgets_before_connecting() {
    for args in [
        &[LAB, "1", "2"][..],
        &["--desktop", "1", "1"],
        &["--desktop", "1", "1", "2", "--edits", LAB],
        &["--desktop", "1", "1", "2", "--max-queries", "0"],
        &[
            "--service",
            "example",
            "lab",
            "1",
            "2",
            "--tolerance",
            "NaN",
        ],
        &["--desktop", "1", "1", "2", "--tolerance", "-1"],
        &["--desktop", "1", "1", "2", "--query", "EVALUATE {1}"],
        &["--desktop", "1", "1", "2) EVALUATE {1}"],
    ] {
        match command("equiv", args).outcome {
            dax_contract::Outcome::Refused { reason, engine } => {
                assert!(!reason.contains("connection"), "{reason}");
                assert!(engine.is_none_or(|e| e.used.queries == 0));
            }
            _ => panic!("expected a refusal for {args:?}"),
        }
    }
}

#[test]
fn run_requires_one_live_target_one_dax_and_positive_budgets() {
    for args in [
        &[LAB, "--query", "EVALUATE {1}"][..],
        &["--desktop", "1"],
        &[
            "--desktop",
            "1",
            "--expression",
            "1",
            "--query",
            "EVALUATE {1}",
        ],
        &["--desktop", "1", "--expression", "1", "--max-rows", "0"],
        &[
            "--service",
            "workspace",
            "model",
            "--timeout-ms",
            "-1",
            "--expression",
            "1",
        ],
    ] {
        assert!(matches!(
            command("run", args).outcome,
            dax_contract::Outcome::Refused { engine: None, .. }
        ));
    }
    for args in [
        &["--desktop", "1", "--query", "CREATE TABLE T"][..],
        &["--desktop", "1", "--expression", "1) EVALUATE {2}"],
        &[
            "--desktop",
            "1",
            "--edits",
            "../../fixtures/hand/i01-unterminated-fence",
            "--query",
            "EVALUATE {1}",
        ],
    ] {
        let result = command("run", args);
        assert!(!result.diagnostics.is_empty());
        assert!(
            matches!(result.outcome, dax_contract::Outcome::Refused { engine: Some(e), .. } if e.used.queries == 0)
        );
    }
}

#[test]
fn live_check_reports_the_deadline_and_zero_dax_usage_even_on_connection_failure() {
    let target = ["--service", "unreachable", "sample"];
    for (options, timeout) in [
        (&[][..], 30_000),
        (&["--expression", "1", "--timeout-ms", "4281"], 4281),
    ] {
        let result = check(&[&target[..], options].concat());
        let dax_contract::Outcome::Refused {
            engine: Some(usage),
            reason,
        } = result.outcome
        else {
            panic!("expected a refusal with live usage")
        };
        assert!(reason.starts_with("XMLA connection:"), "{reason}");
        assert_eq!(usage.budget.time_ms, timeout);
        assert_eq!((usage.used.queries, usage.used.rows), (0, 0));
        assert!(result.diagnostics.is_empty());
    }
}

#[test]
fn check_only_accepts_a_single_positive_timeout_for_live_targets() {
    for args in [
        &[LAB, "--timeout-ms", "100"][..],
        &["--desktop", "1", "--timeout-ms", "0"],
        &["--desktop", "1", "--timeout-ms", "5", "--timeout-ms", "7"],
        &["--desktop", "1", "--max-rows", "1"],
        &["--desktop", "1", "--max-queries", "1"],
    ] {
        assert!(matches!(
            check(args).outcome,
            dax_contract::Outcome::Refused { engine: None, .. }
        ));
    }
}

#[test]
fn live_source_errors_are_json_and_precede_connection() {
    for args in [
        &["--desktop", "0"][..],
        &["--desktop", "65536"],
        &["--service", "workspace"],
        &["--desktop", "1", "--query", "1", "--expression", "2"],
        &["--service", "workspace", "model", "--desktop", "1"],
    ] {
        let result = check(args);
        assert!(
            matches!(result.outcome, dax_contract::Outcome::Refused { reason, .. }
            if reason.starts_with("Usage:") || reason.starts_with("Expected a Desktop port"))
        );
        assert!(result.diagnostics.is_empty());
    }
}

#[test]
fn check_modes_and_failures() {
    for args in [
        &[LAB][..],
        &[LAB, "--query", "EVALUATE { [Billed] }"],
        &[LAB, "--expression", "1 + VAR x=4 RETURN x"],
    ] {
        assert_eq!(check(args).outcome.exit_code(), 0);
    }
    let bad = check(&[LAB, "--expression", "SUM(Dispatch[Unit])"]);
    assert_eq!(bad.outcome.exit_code(), 2);
    assert_eq!(bad.diagnostics[0].code, "unknown-member");
    assert_eq!(bad.diagnostics[0].span.source, Source::Dax);
    assert_eq!(
        check(&[LAB, "--expression", &format!("{}1", "+".repeat(300))])
            .outcome
            .exit_code(),
        1
    );
    let broken = check(&[
        "../../fixtures/hand/i01-unterminated-fence",
        "--expression",
        "[Absent]",
    ]);
    assert_eq!(broken.outcome.exit_code(), 2);
    assert!(
        broken
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    );
    assert!(
        broken
            .diagnostics
            .iter()
            .all(|d| matches!(d.span.source, Source::Tmdl { .. }))
    );
    for args in [&["missing-folder"][..], &[LAB, "--query"], &["src"]] {
        assert_eq!(check(args).outcome.exit_code(), 2);
    }
}

#[test]
#[ignore = "run python fixtures/fetch.py first"]
fn public_models() {
    let mut count = 0;
    let mut inventory = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir("../../fixtures/corpus").unwrap() {
        let path = entry.unwrap().path();
        let id = path.file_name().unwrap().to_str().unwrap();
        let result = check(&[path.to_str().unwrap()]);
        count += 1;
        assert!(
            result.outcome.exit_code() == 0 || !result.diagnostics.is_empty(),
            "{result:?}"
        );
        for d in result.diagnostics {
            *inventory
                .entry(format!("{id}: {:?} {}", d.severity, d.code))
                .or_insert(0) += 1;
        }
    }
    assert_eq!(count, 48);
    assert_eq!(
        inventory,
        std::collections::BTreeMap::from([
            ("bi-edge: Error invalid-name".into(), 1),
            ("bi-tom: Error compatibility-level".into(), 1),
            ("bi-tom-props: Error unknown-name".into(), 3),
            ("fuam-core: Error unknown-table".into(), 2),
            ("pbir-store: Warning unknown-function".into(), 1),
            ("query-capacity: Error empty-expression".into(), 2),
            ("query-capacity: Error unreadable-line".into(), 2),
            ("smv-contoso: Error unquoted-name".into(), 2),
        ])
    );
}
