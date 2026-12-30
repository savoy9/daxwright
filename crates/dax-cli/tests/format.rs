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
    for args in [
        ["after", "--against", "before", "--check"],
        ["after", "--git", "HEAD", "--check"],
    ] {
        let messages = String::from_utf8(run(root, &args, "", 1).stderr).unwrap();
        assert!(
            messages.contains("new.dax")
                && messages.contains("q.dax")
                && !messages.contains("same.dax"),
            "{messages}"
        );
    }
    run(&after, &["same.dax", "--git", "HEAD"], "", 0);
    run(root, &["after", "--git", "HEAD"], "", 0);
    assert_eq!(
        fs::read_to_string(after.join("same.dax")).unwrap(),
        "evaluate {1}"
    );
    run(root, &["after", "--against", "before", "--check"], "", 0);
}
