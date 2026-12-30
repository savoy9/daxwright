use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::tempdir;

fn run(dir: &Path, args: &[&str], stdin: &str, code: i32) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(dir)
        .arg("format")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    out
}

#[test]
fn streams_keep_comments_parameters_and_encoding_without_status_text() {
    let dir = tempdir().unwrap();
    let input = "\u{feff}// input\r\nevaluate row(\"Value\",sum(T[C])+@n)\r\n";
    let output = run(dir.path(), &["-"], input, 0);
    let expected = "\u{feff}// input\r\nEVALUATE ROW ( \"Value\", SUM ( T[C] ) + @n )\r\n";
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty());
    assert!(
        run(dir.path(), &["--check", "-"], input, 1)
            .stdout
            .is_empty()
    );
    assert!(
        run(dir.path(), &["--check", "-"], expected, 0)
            .stdout
            .is_empty()
    );
    let out = run(dir.path(), &["--expression", "-"], "sum(T[C])+myFn(1)", 0);
    assert_eq!(out.stdout, b"SUM ( T[C] ) + myFn ( 1 )");
    let invalid = run(dir.path(), &["--expression", "-"], "sum(", 2);
    assert!(invalid.stdout.is_empty());
    assert!(
        String::from_utf8(invalid.stderr)
            .unwrap()
            .contains("stdin:1:")
    );
}

#[test]
fn folder_checks_then_replaces_only_changed_valid_queries() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("nested")).unwrap();
    let good = root.join("nested/q.DAX");
    let bad = root.join("bad.dax");
    let model = root.join("model.tmdl");
    let original = "\u{feff}evaluate\r\n{1+2}\r\nevaluate {3}";
    fs::write(&good, original).unwrap();
    fs::write(&bad, "EVALUATE\nROW(").unwrap();
    fs::write(&model, "table T").unwrap();
    let out = run(root, &[".", "--check"], "", 2);
    let messages = String::from_utf8(out.stderr).unwrap();
    assert!(
        messages.contains("bad.dax:2:") && messages.contains("q.DAX: needs formatting"),
        "{messages}"
    );
    assert_eq!(fs::read_to_string(&good).unwrap(), original);
    run(root, &["."], "", 2);
    assert_eq!(fs::read_to_string(&bad).unwrap(), "EVALUATE\nROW(");
    assert_eq!(fs::read_to_string(&model).unwrap(), "table T");
    let formatted = fs::read_to_string(&good).unwrap();
    assert_eq!(formatted, "\u{feff}EVALUATE { 1 + 2 }\r\nEVALUATE { 3 }");
    let link = root.join("unchanged");
    fs::hard_link(&good, &link).unwrap();
    run(root, &["nested"], "", 0);
    fs::write(&link, "still linked").unwrap();
    assert_eq!(fs::read_to_string(&good).unwrap(), "still linked");
}

#[test]
fn read_only_files_are_checkable_but_never_replaced() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("q.dax");
    fs::write(&path, "evaluate {1}").unwrap();
    let permissions = path.metadata().unwrap().permissions();
    let mut readonly = permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    run(dir.path(), &["q.dax", "--check"], "", 1);
    let error = run(dir.path(), &["q.dax"], "", 2);
    fs::set_permissions(&path, permissions).unwrap();
    assert!(String::from_utf8(error.stderr).unwrap().contains("q.dax"));
    assert_eq!(fs::read_to_string(path).unwrap(), "evaluate {1}");
}

#[test]
fn lint_and_format_share_discovery_but_validate_only_their_section() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let sub = root.join("queries");
    fs::create_dir(root.join(".git")).unwrap();
    fs::create_dir(&sub).unwrap();
    let config = root.join("daxlint.yaml");
    fs::write(&config, "rules: {unknown-rule: on}\nformat:\n  line_width: 8\n  compact_parentheses: true\n  leading_commas: true\n").unwrap();
    let out = run(&sub, &["--expression", "divide(1,2)"], "", 0);
    assert_eq!(out.stdout, b"DIVIDE(\n    1\n    , 2\n)");
    fs::write(&config, "rules: {}\n").unwrap();
    let out = run(&sub, &["--expression", "sum(T[C])"], "", 0);
    assert_eq!(out.stdout, b"SUM ( T[C] )");
    fs::write(&config, "format: {typo: true}\n").unwrap();
    let query = sub.join("q.dax");
    fs::write(&query, "evaluate {1}").unwrap();
    run(&sub, &["q.dax"], "", 2);
    assert_eq!(fs::read_to_string(&query).unwrap(), "evaluate {1}");
    let lint = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .arg("lint")
        .arg(query)
        .output()
        .unwrap();
    assert!(lint.status.success(), "{lint:?}");
}

#[test]
fn changes_are_relative_to_the_input_and_include_new_files() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    git(&["init", "-q"]);
    for folder in ["before", "after"] {
        let folder = root.join(folder);
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(folder.join("same.dax"), "evaluate {1}").unwrap();
        fs::write(folder.join("nested/q.dax"), "evaluate {2}").unwrap();
        fs::write(folder.join("T.tmdl"), "table T\n\tmeasure Same = 1+1\n\tmeasure Edited = 1+2\n\t\tformatStringDefinition = if(true(),\"0\",\"#\")\n").unwrap();
    }
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "queries",
    ]);
    let after = root.join("after");
    run(root, &[".", "--against", "before"], "", 2);
    fs::write(after.join("nested/q.dax"), "evaluate {3}").unwrap();
    fs::write(after.join("new.dax"), "evaluate {4}").unwrap();
    fs::remove_file(after.join("T.tmdl")).unwrap();
    let moved = after.join("nested/renamed.tmdl");
    let current = "table T\r\n\tmeasure Edited = 1+3\r\n\t\tformatStringDefinition = if(true(),\"0\",\"#\")\r\n\t/// New description\r\n\tmeasure Same = 1+1\r\n\tmeasure New = 2+2";
    fs::write(&moved, current).unwrap();
    for args in [
        ["after", "--against", "before", "--check"],
        ["after", "--git", "HEAD", "--check"],
    ] {
        let messages = String::from_utf8(run(root, &args, "", 1).stderr).unwrap();
        assert!(
            messages.contains("new.dax")
                && messages.contains("q.dax")
                && !messages.contains("same.dax")
                && messages.contains("T[Edited]")
                && messages.contains("T[New]")
                && !messages.contains("T[Same]")
                && !messages.contains("formatStringDefinition"),
            "{messages}"
        );
    }
    run(&after, &["same.dax", "--git", "HEAD"], "", 0);
    run(root, &["after", "--git", "HEAD"], "", 0);
    assert_eq!(
        fs::read_to_string(moved).unwrap(),
        current.replace("1+3", "1 + 3").replace("2+2", "2 + 2")
    );
    assert_eq!(
        fs::read_to_string(after.join("same.dax")).unwrap(),
        "evaluate {1}"
    );
    run(root, &["after", "--against", "before", "--check"], "", 0);
}

#[test]
fn preserves_bytes_around_inline_indented_and_fenced_dax() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let path = root.join("T.TMDL");
    let input = concat!(
        "\u{feff}table T\r\n",
        "    /// sum(T[C])  \r\n",
        "    measure 'Total sales'  =   sum(T[C])+1  \r\n",
        "        formatString: 0.00\r\n",
        "        annotation Hint = sum(T[C])\n",
        "    measure Block =\r\n",
        "            sum(T[C])  \r\n",
        "        displayFolder: Folder\r\n",
        "    measure Fenced = ```\r\n",
        "            1+2 /* keep  \r\n",
        "            spaces */\r\n",
        "            ```\r\n",
        "    column C\n",
        "        dataType: int64\n",
        "    partition T = m\r\n",
        "        source =\r\n",
        "                let x = \"sum(T[C])\" in x",
    );
    fs::write(&path, input).unwrap();
    let result = run(root, &["T.TMDL", "--check"], "", 1);
    let report = String::from_utf8(result.stderr).unwrap();
    assert!(
        report.contains("T[Total sales]")
            && report.contains("T[Block]")
            && report.contains("T[Fenced]"),
        "{report}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), input);
    run(root, &["T.TMDL"], "", 0);
    let expected = input
        .replace("sum(T[C])+1", "SUM ( T[C] ) + 1")
        .replace("            sum(T[C])", "            SUM ( T[C] )")
        .replace("1+2 /* keep", "1 + 2 /* keep");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    run(root, &[".", "--check"], "", 0);
}

#[test]
fn inline_to_block_uses_model_indentation_and_preserves_properties_and_eof() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("daxlint.yaml"),
        "format: {line_width: 8, compact_parentheses: true, leading_commas: true}",
    )
    .unwrap();
    let file = root.join("T.tmdl");
    let text =
        "table T\r\n  measure A = divide(1,2)\r\n    formatString: 0\r\n  measure B = divide(1,2)";
    fs::write(&file, text).unwrap();
    run(root, &["."], "", 0);
    let block = "```\r\n      DIVIDE(\r\n          1\r\n          , 2\r\n      )\r\n      ```";
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        text.replace("divide(1,2)", block)
    );
    run(root, &[".", "--check"], "", 0);
}

#[test]
fn explicit_expression_property_promotes_only_when_it_wraps() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("daxlint.yaml"), "format: {line_width: 8}").unwrap();
    let file = root.join("T.tmdl");
    let text = "table T\n\tmeasure A\n\t\texpression: \"divide(1,2)\"  \n\t\tformatString: 0\n\tmeasure B\n\t\texpression: \"1+2\"";
    fs::write(&file, text).unwrap();
    let report = String::from_utf8(run(root, &[".", "--check"], "", 1).stderr).unwrap();
    assert!(
        report.contains("T[A]") && report.contains("T[B]"),
        "{report}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    run(root, &["."], "", 0);
    let expected = text
        .replace(
            ": \"divide(1,2)\"",
            " = ```\n\t\t\t\tDIVIDE (\n\t\t\t\t    1,\n\t\t\t\t    2\n\t\t\t\t)\n\t\t\t\t```",
        )
        .replace("\"1+2\"", "\"1 + 2\"");
    assert_eq!(fs::read_to_string(file).unwrap(), expected);
    run(root, &[".", "--check"], "", 0);
}

#[test]
fn invalid_dax_is_isolated_from_valid_siblings_and_queries() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let file = root.join("T.tmdl");
    let text = "table T\n\tmeasure Bad = sum(\n\tmeasure Good = 1+1\n";
    fs::write(&file, text).unwrap();
    fs::write(root.join("q.dax"), "evaluate {1}").unwrap();
    let messages = String::from_utf8(run(root, &[".", "--check"], "", 2).stderr).unwrap();
    assert!(
        messages.contains("T[Bad]") && messages.contains("T[Good]") && messages.contains("q.dax"),
        "{messages}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    run(root, &["."], "", 2);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        text.replace("1+1", "1 + 1")
    );
    assert_eq!(
        fs::read_to_string(root.join("q.dax")).unwrap(),
        "EVALUATE { 1 }"
    );
    let broken = "table T\n\tmeasure Broken = ```\n\t\t\t1+2";
    fs::write(&file, broken).unwrap();
    run(root, &["."], "", 2);
    assert_eq!(fs::read_to_string(&file).unwrap(), broken);
}

#[test]
fn formats_all_model_source_kinds_without_changing_offline_check() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let text = "\
table T
    column C
        dataType: int64
    column D = [C]+1
    measure M = sum(T[C])
        detailRowsDefinition = filter(T,T[C]>0)
        formatStringDefinition = if([M]>0,\"0\",\"#\")
        kpi
            targetExpression = [M]+1
    defaultDetailRowsDefinition = filter(T,T[C]>1)
    partition P = m
        source = 1+2
        dataCoverageDefinition = [C]>0
table Calc
    partition Result = calculated
        source = {1,2}
table Choices
    calculationGroup
        calculationItem Twice = selectedmeasure()*2
            formatStringDefinition = if(true(),\"0\",\"#\")
        noSelectionExpression = selectedmeasure()+1
        multipleOrEmptySelectionExpression = selectedmeasure()+2
role Reader
    tablePermission T = [C]>0
function Inc = (x)=>x+1
";
    let file = root.join("model.tmdl");
    fs::write(&file, text).unwrap();
    let check = || {
        let result = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(root)
            .args(["check", "."])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        result.stdout
    };
    let before = check();
    let report = String::from_utf8(run(root, &[".", "--check"], "", 1).stderr).unwrap();
    for property in [
        "column.expression",
        "measure.expression",
        "measure.detailRows",
        "measure.formatStringDefinition",
        "measure.kpiTarget",
        "table.defaultDetailRows",
        "partition.coverage",
        "partition.expression",
        "calculationItem.expression",
        "calculationItem.formatStringDefinition",
        "calculationGroup.noSelection",
        "calculationGroup.multipleOrEmpty",
        "role.filter",
        "function.expression",
    ] {
        assert!(report.contains(property), "{property}: {report}");
    }
    run(root, &["."], "", 0);
    assert_eq!(check(), before);
    assert!(fs::read_to_string(file).unwrap().contains("source = 1+2"));
    run(root, &[".", "--check"], "", 0);
}
