use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(root)
        .arg("lint")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
#[ignore = "run python fixtures/fetch.py first"]
fn written_model_keeps_vpax_counts_for_remaining_findings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let vpax = Path::new("../../fixtures/vpax-corpus/Contoso.vpax")
        .canonicalize()
        .unwrap();
    fs::write(
        root.join("daxlint.yaml"),
        "rules: {large-table-iterator: 18868}",
    )
    .unwrap();
    fs::write(
        root.join("model.tmdl"),
        "table Customer\n\tcolumn CustomerKey\n\tmeasure Local = SUMX(Customer, [CustomerKey])\n",
    )
    .unwrap();
    let result = run(
        root,
        &[
            ".",
            "--stats",
            vpax.to_str().unwrap(),
            "--fix",
            "--rule",
            "unqualified-column",
            "--write",
        ],
        0,
    );
    assert_eq!(result["written"], true, "{result}");
    assert_eq!(result["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(result["diagnostics"][0]["code"], "large-table-iterator");
    assert!(
        result["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("18869")
    );
}

#[test]
fn preview_and_write_bind_lookup_search_columns_to_the_result_table() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("model.tmdl");
    let original = "\u{feff}table Access\r\n\tcolumn Region\r\n\tcolumn Code\r\n\
        table Customer\r\n\tcolumn Region\r\n\tcolumn Code\r\n\
        \tcolumn Calc = LOOKUPVALUE(Access[Region], [Code], [Code])\r\n\
        role Reader\r\n\tmodelPermission: read\r\n\
        \ttablePermission Customer = [Region] = LOOKUPVALUE(Access[Region], [Code], [Code])\r\n";
    fs::write(&file, original).unwrap();
    fs::write(
        root.join("daxlint.yaml"),
        "rules: {unqualified-column: error}",
    )
    .unwrap();
    let preview = run(root, &[".", "--fix"], 2);
    assert_eq!(preview["written"], false);
    assert_eq!(preview["edits"].as_array().unwrap().len(), 5);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    let applied = run(root, &[".", "--fix", "--write"], 0);
    assert_eq!(applied["written"], true);
    assert_eq!(applied["edits"], preview["edits"]);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        original
            .replace("[Code], [Code]", "Access[Code], Customer[Code]")
            .replace("= [Region]", "= Customer[Region]")
    );
    assert_eq!(run(root, &[".", "--fix", "--write"], 0)["written"], false);
}

#[test]
fn deleted_variables_subsume_nested_edits_and_later_locals_still_bind() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("model.tmdl");
    let text = "table Sales\n\tcolumn Qty\n\tmeasure Total = SUM(Sales[Qty])\n\
        \tmeasure Other =\n\t\tVAR unused = Sales[Total]\n\t\tVAR kept = Sales[Total]\n\t\tRETURN kept + 1\n";
    fs::write(&file, text).unwrap();
    let result = run(root, &[".", "--fix", "--write"], 0);
    assert_eq!(result["edits"].as_array().unwrap().len(), 2, "{result}");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        text.replace("VAR unused = Sales[Total]", "")
            .replace("Sales[Total]", "[Total]")
    );
}

#[test]
fn query_selection_honors_rules_ignores_and_leaves_guidance_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = "table Sales\n\tmeasure Total = 1\n";
    fs::write(root.join("model.tmdl"), model).unwrap();
    let path = root.join("report.dax");
    let text = "EVALUATE { IFERROR(Sales[Total], 0) + Sales[Total] /* TODO */ }";
    fs::write(&path, text).unwrap();
    fs::write(
        root.join("team.yaml"),
        format!(
            "rules:
  qualified-measure:
    ignore: [{{file: report.dax, start: {}}}]
  comments: all
  local-pattern:
    severity: warning
    message: Review fallback.
    pattern: IFERROR($x, 0)
    bad: IFERROR(1, 0)
    good: IFERROR(1, 1)",
            text.find("Sales").unwrap()
        ),
    )
    .unwrap();
    let mut args = vec![
        ".",
        "--file",
        "report.dax",
        "--config",
        "team.yaml",
        "--fix",
        "--write",
        "--rule",
        "qualified-measure",
    ];
    let result = run(root, &args, 0);
    assert_eq!(result["edits"].as_array().unwrap().len(), 1, "{result}");
    let expected = text.replace("+ Sales[Total]", "+ [Total]");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    args.truncate(7);
    let result = run(root, &args, 0);
    assert_eq!(result["edits"][0]["code"], "comments", "{result}");
    for name in ["iferror", "local-pattern"] {
        assert!(
            result["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == name && d["fix"].is_null())
        );
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        expected.replace("/* TODO */", " ")
    );
    assert_eq!(fs::read_to_string(root.join("model.tmdl")).unwrap(), model);
}

#[test]
fn query_fixes_require_explicit_write_and_preserve_ignore_comments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("page.dax");
    fs::write(
        root.join("daxlint.yaml"),
        "rules: {comments: all, unused-variable: off}",
    )
    .unwrap();
    let text = "EVALUATE { VAR unused = 1 RETURN 2 } // note";
    fs::write(&path, text).unwrap();
    run(root, &["page.dax", "--write"], 2);
    run(root, &["page.dax", "--fix", "--rule", "typo"], 2);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let ignored = format!("// daxlint-ignore comments\n{text}");
    fs::write(root.join("other.dax"), &ignored).unwrap();
    let report = run(root, &["--file", ".", "--fix", "--write"], 0);
    assert_eq!(report["edits"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        text.replace("// note", " ")
    );
    assert_eq!(fs::read_to_string(root.join("other.dax")).unwrap(), ignored);
}

#[test]
fn unrelated_errors_do_not_prevent_safe_fixes_in_the_same_model_or_query_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = "table T\n\tmeasure M = VAR unused = 1 RETURN 2\n\tmeasure Broken = [Missing]\n";
    let path = root.join("m.tmdl");
    fs::write(&path, model).unwrap();
    let report = run(root, &[".", "--fix", "--write"], 0);
    assert_eq!(report["written"], true, "{report}");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        model.replace("VAR unused = 1 RETURN ", "")
    );

    let bad = root.join("bad.dax");
    let good = root.join("good.dax");
    fs::write(&bad, "EVALUATE {1 + }").unwrap();
    fs::write(&good, "EVALUATE {T[M]}").unwrap();
    let result = run(root, &[".", "--file", ".", "--fix", "--write"], 1);
    assert_eq!(result["written"], true, "{result}");
    assert_eq!(fs::read_to_string(&bad).unwrap(), "EVALUATE {1 + }");
    assert_eq!(fs::read_to_string(&good).unwrap(), "EVALUATE {[M]}");
}

#[test]
fn reload_keeps_nonfatal_tmdl_warnings_without_blocking_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("model.tmdl");
    let text = "table T\n\tmeasure M = VAR unused = 1 RETURN 2\n\tmeasure Empty =\n";
    fs::write(&path, text).unwrap();
    let preview = run(root, &[".", "--fix"], 1);
    let report = run(root, &[".", "--fix", "--write"], 1);
    assert_eq!(report["edits"], preview["edits"]);
    assert_eq!(report["status"], "degraded");
    assert_eq!(report["written"], true);
    assert_eq!(
        report["diagnostics"][0]["code"], "empty-expression-at-end",
        "{report}"
    );
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        text.replace("VAR unused = 1 RETURN ", "")
    );
}

#[test]
fn edit_protection_keeps_error_level_findings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("daxlint.yaml"),
        "rules: {qualified-measure: error}",
    )
    .unwrap();
    fs::write(
        root.join("model.tmdl"),
        "table Sales\n\tmeasure Total = 1\n",
    )
    .unwrap();
    let text = "// daxlint-ignore comments\nEVALUATE {Sales[Total]}";
    fs::write(root.join("q.dax"), text).unwrap();
    for args in [
        &[".", "--file", "q.dax"][..],
        &[".", "--file", "q.dax", "--fix", "--write"],
    ] {
        let report = run(root, args, 2);
        assert_eq!(
            report["diagnostics"][0]["code"], "qualified-measure",
            "{report}"
        );
        assert!(report["diagnostics"][0]["fix"].is_null());
    }
    assert_eq!(fs::read_to_string(root.join("q.dax")).unwrap(), text);
}

#[test]
fn keep_one_unused_declaration_until_return_can_be_removed_safely() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let first = root.join("a.tmdl");
    let last = root.join("z.tmdl");
    let good = "table T\n\tmeasure M = VAR unused = 1 RETURN 2\n";
    let invalid_batch = "table U\n\tmeasure N = VAR a = 1 VAR b = 2 RETURN 3\n";
    fs::write(&first, good).unwrap();
    fs::write(&last, invalid_batch).unwrap();
    let args = [".", "--fix", "--write"];
    let preview = run(root, &[".", "--fix"], 0);
    assert_eq!(fs::read_to_string(&first).unwrap(), good);
    assert_eq!(fs::read_to_string(&last).unwrap(), invalid_batch);
    let result = run(root, &args, 0);
    assert_eq!(preview["edits"], result["edits"]);
    assert_eq!(preview["skipped"], result["skipped"]);
    assert_eq!(result["edits"].as_array().unwrap().len(), 2, "{result}");
    assert!(
        result["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("VAR")
    );
    assert_eq!(
        fs::read_to_string(&first).unwrap(),
        "table T\n\tmeasure M = 2\n"
    );
    assert_eq!(
        fs::read_to_string(&last).unwrap(),
        invalid_batch.replace("VAR a = 1", "")
    );
    run(root, &args, 0);
    assert_eq!(
        fs::read_to_string(&last).unwrap(),
        "table U\n\tmeasure N =  3\n"
    );
}

#[test]
fn keep_the_last_definition_and_nested_var_without_suggesting_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("query.dax");
    for text in [
        "DEFINE VAR a = 1 VAR b = 2 EVALUATE {3}",
        "EVALUATE {2 * (VAR a = 1 VAR b = 2 RETURN 3)}",
    ] {
        fs::write(&path, text).unwrap();
        let args = ["query.dax", "--fix", "--write"];
        let report = run(root, &args, 0);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            text.replace("VAR a = 1", ""),
            "{report}"
        );
        let reason = report["skipped"][0]["reason"].as_str().unwrap();
        assert!(!reason.contains("--fix"), "{reason}");
        assert_eq!(run(root, &args, 0)["written"], false);
    }
}

#[test]
fn late_write_failures_leave_all_files_intact() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let first = root.join("a.tmdl");
    let last = root.join("z.tmdl");
    let args = [".", "--fix", "--write"];
    let good = "table T\n\tmeasure M = VAR unused = 1 RETURN 2\n";
    fs::write(&first, good).unwrap();
    let other = "table U\n\tmeasure N = VAR unused = 3 RETURN 4\n";
    fs::write(&last, other).unwrap();
    let permissions = fs::metadata(&last).unwrap().permissions();
    let mut locked = permissions.clone();
    locked.set_readonly(true);
    fs::set_permissions(&last, locked).unwrap();
    let result = run(root, &args, 2);
    fs::set_permissions(&last, permissions).unwrap();
    assert!(
        result["reason"].as_str().unwrap().contains("read-only"),
        "{result}"
    );
    assert_eq!(fs::read_to_string(&first).unwrap(), good);
    assert_eq!(fs::read_to_string(&last).unwrap(), other);
}
