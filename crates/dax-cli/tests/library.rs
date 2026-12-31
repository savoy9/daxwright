use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const V1: &str = "/// Double the input\nfunction 'Lab.Double' = (x) => x * 2\n\tannotation DAXLIB_PackageId = Lab\n\tannotation DAXLIB_PackageVersion = 1.0.0\n";
const LOCAL: &str = "\u{feff}/// Keep me\r\nfunction Local = (x) => x  // local\r\n";

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["a", "b"] {
        write(
            root,
            &format!("{name}/database.tmdl"),
            "database Lab\r\n\tcompatibilityLevel: 1702\r\n",
        );
    }
    write(root, "a/functions.tmdl", LOCAL);
    write(
        root,
        "pkg/manifest.daxlib",
        r#"{"id":"Lab","version":"1.0.0"}"#,
    );
    write(root, "pkg/lib/functions.tmdl", V1);
    dir
}

fn run(root: &Path, args: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(root)
        .arg("library")
        .args(args)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(out.status.code(), Some(code), "{value}");
    value
}

#[test]
fn pbip_lock_survives_definition_refresh_and_standalone_siblings_are_independent() {
    let dir = setup();
    let root = dir.path();
    write(
        root,
        "project/definition/database.tmdl",
        "database Lab\n\tcompatibilityLevel: 1702\n",
    );
    for (folder, lock) in [
        ("project/definition", "project/daxwright.lock.json"),
        ("a", "a/daxwright.lock.json"),
    ] {
        run(root, &["install", folder, "pkg", "--write"], 0);
        assert!(root.join(lock).is_file());
        assert!(!root.join("project/definition/daxwright.lock.json").exists());
        assert!(!root.join("daxwright.lock.json").exists());
        let status = run(root, &["status", folder, "b"], 0);
        assert_eq!(status["models"][0]["lockPresent"], true);
        assert_eq!(status["models"][0]["libraries"]["Lab"]["version"], "1.0.0");
        assert_eq!(status["models"][1]["lockPresent"], false);
        fs::remove_file(root.join(lock)).unwrap();
        let lost = run(root, &["status", folder], 1);
        assert_eq!(lost["models"][0]["lockPresent"], false);
        assert_eq!(lost["models"][0]["untracked"], json!(["Lab.Double"]));
    }
}

#[test]
fn private_dependencies_preserve_metadata_and_track_drift_across_models() {
    let dir = setup();
    let root = dir.path();
    write(
        root,
        "pkg/manifest.daxlib",
        r#"{"id":"Lab","version":"1.0.0","dependencies":{"Core":"2"}}"#,
    );
    write(
        root,
        "pkg/dependencies/Core/manifest.daxlib",
        r#"{"id":"Core","version":"2"}"#,
    );
    write(
        root,
        "pkg/dependencies/Core/lib/functions.tmdl",
        "function 'Core.Add' = (x,y) => x+y\n",
    );
    write(root, "pkg/dependencies/Core/LICENSE", "Synthetic license\n");
    write(
        root,
        "pkg/lib/functions.tmdl",
        &V1.replace("x * 2", "Core.Add(x,x)"),
    );
    let preview = run(root, &["install", "a", "pkg"], 0);
    assert_eq!(preview["changes"].as_array().unwrap().len(), 2);
    let functions = root.join("a/functions.tmdl");
    assert_eq!(fs::read_to_string(&functions).unwrap(), LOCAL);
    assert!(!root.join("a/daxwright.lock.json").exists());
    for model in ["a", "b"] {
        let result = run(root, &["install", model, "pkg", "--write"], 0);
        assert_eq!(result["written"], true);
        assert_eq!(result["proposed"], preview["proposed"]);
    }
    let installed = fs::read_to_string(&functions).unwrap();
    assert!(installed.starts_with(LOCAL));
    assert!(installed.contains("\r\n\tannotation DAXLIB_PackageVersion = 1.0.0\r\n"));
    assert!(!installed.replace("\r\n", "").contains('\n'));
    write(
        root,
        "pkg/manifest.daxlib",
        r#"{"id":"Lab","version":"2.0.0","dependencies":{"Core":"2"}}"#,
    );
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x) => Core.Add(x,x) + 0\n",
    );
    run(root, &["update", "a", "pkg", "--write"], 0);
    let updated = fs::read_to_string(&functions).unwrap();
    assert!(updated.starts_with(LOCAL) && !updated.contains("Double the input"));
    let edited = updated.replace("+ 0", "+ 9");
    fs::write(&functions, &edited).unwrap();
    fs::remove_file(root.join("b/functions.tmdl")).unwrap();
    let status = run(root, &["status", "a", "b"], 0);
    let models = &status["models"];
    assert_eq!(models[0]["libraries"]["Lab"]["version"], "2.0.0");
    assert_eq!(models[0]["libraries"]["Lab"]["license"], "unknown");
    assert_eq!(
        models[0]["libraries"]["Core"]["license"],
        "Synthetic license\n"
    );
    assert_eq!(models[0]["edited"], json!(["Lab.Double"]));
    assert_eq!(models[1]["libraries"]["Lab"]["version"], "1.0.0");
    assert_eq!(models[1]["missing"], json!(["Core.Add", "Lab.Double"]));
    for model in ["a", "b"] {
        run(root, &["update", model, "pkg", "--write"], 2);
    }
    assert_eq!(fs::read_to_string(functions).unwrap(), edited);
}

#[test]
fn required_argument_and_removal_block_the_write_but_a_default_is_safe() {
    let dir = setup();
    let root = dir.path();
    run(root, &["install", "a", "pkg", "--write"], 0);
    write(
        root,
        "a/tables/T.tmdl",
        "table T\n\tmeasure Base = Lab.Double(1)\n\tmeasure Total = [Base]\n",
    );
    write(root, "app/use.dax", "EVALUATE { Lab.Double(2) }");
    write(
        root,
        "app/shadow.dax",
        "DEFINE FUNCTION Lab.Double = (x) => x\nEVALUATE { Lab.Double(1) }",
    );
    let args = ["update", "a", "pkg", "--queries", "app", "--write"];
    let functions = root.join("a/functions.tmdl");
    let before = fs::read(&functions).unwrap();
    for (new, code) in [
        ("function 'Lab.Double' = (x,y) => x*y\n", "argument-count"),
        ("function 'Lab.New' = (x) => x\n", "unknown-function"),
    ] {
        write(root, "pkg/lib/functions.tmdl", new);
        let result = run(root, &args, 2);
        assert_eq!(result["written"], false);
        let diagnostics = result["diagnostics"].as_array().unwrap();
        assert_eq!(
            diagnostics.iter().filter(|d| d["code"] == code).count(),
            2,
            "{result}"
        );
        let callers = result["impact"]["dependents"].as_array().unwrap();
        assert!(
            callers
                .iter()
                .any(|d| d["object"]["name"] == "Base" && d["direct"] == true)
        );
        assert!(
            callers
                .iter()
                .any(|d| d["object"]["name"] == "Total" && d["direct"] == false)
        );
        assert_eq!(
            callers
                .iter()
                .filter(|d| d["object"]["kind"] == "query")
                .count(),
            1
        );
        assert_eq!(fs::read(&functions).unwrap(), before);
    }
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x,y=2) => x*y\n",
    );
    assert_eq!(run(root, &args, 0)["written"], true);
    assert_eq!(run(root, &args, 0)["written"], false);
}

#[test]
fn refuse_low_levels_conflicts_and_unsafe_sources_without_writes() {
    let dir = setup();
    let root = dir.path();
    write(
        root,
        "b/database.tmdl",
        "database Lab\n\tcompatibilityLevel: 1701\n",
    );
    assert_eq!(
        run(root, &["status", "a", "b"], 1)["models"][1]["compatibilityLevel"],
        1701
    );
    let low = run(root, &["install", "b", "pkg", "--write"], 2);
    assert!(low["reason"].as_str().unwrap().contains("1702"));
    assert!(!root.join("b/functions.tmdl").exists());
    run(root, &["install", ".", "pkg", "--write"], 2);
    assert!(!root.join("functions.tmdl").exists());
    let install = ["install", "a", "pkg", "--write"];
    run(root, &install, 0);
    let original = fs::read(root.join("a/functions.tmdl")).unwrap();
    write(
        root,
        "pkg/manifest.daxlib",
        r#"{"id":"Other","version":"1"}"#,
    );
    for body in [
        "function 'lab.double' = (x) => x\n",
        "function LOCAL = (x) => x\n",
        "table Other\n",
    ] {
        write(root, "pkg/lib/functions.tmdl", body);
        run(root, &install, 2);
    }
    write(
        root,
        "pkg/manifest.daxlib",
        r#"{"id":"Other","version":"1","dependencies":{"../pkg":"1"}}"#,
    );
    run(root, &install, 2);
    let refused = run(
        root,
        &["update", "a", "https://user@example.invalid/pkg", "--write"],
        2,
    );
    assert!(!refused.to_string().contains("user@"));
    assert_eq!(fs::read(root.join("a/functions.tmdl")).unwrap(), original);
}

#[test]
fn compare_existing_problems_by_owner_and_multiplicity_not_line_number() {
    let dir = setup();
    let root = dir.path();
    write(
        root,
        "a/table.tmdl",
        "table T\n\tmeasure Pending = [NotDeployed]\n",
    );
    write(root, "q.dax", "EVALUATE { [NotDeployed] }");
    let installed = run(
        root,
        &["install", "a", "pkg", "--queries", "q.dax", "--write"],
        1,
    );
    assert_eq!(installed["written"], true);
    assert_eq!(
        installed["existingDiagnostics"].as_array().unwrap().len(),
        2
    );
    write(
        root,
        "a/table.tmdl",
        "table T\n\tmeasure Pending = [NotDeployed]\n\tmeasure Used = Lab.Double(3)\n",
    );
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x,y) => x*y\n",
    );
    let update = ["update", "a", "pkg", "--write"];
    let blocked = run(root, &update, 2);
    assert_eq!(blocked["diagnostics"][0]["code"], "argument-count");
    assert_eq!(blocked["written"], false);
    let path = root.join("a/functions.tmdl");
    let mut current = fs::read_to_string(&path).unwrap();
    current.push_str("\nfunction 'Local.F' = (x) => [NotDeployed]\n");
    fs::write(&path, current).unwrap();
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x) => x+x\n",
    );
    let shifted = run(root, &update, 1);
    assert_eq!(shifted["existingDiagnostics"].as_array().unwrap().len(), 2);
    assert_eq!(shifted["written"], true);
    write(
        root,
        "a/table.tmdl",
        "table T\n\tmeasure Pending = [NotDeployed]\n\tmeasure Used = Lab.Double(3) + Lab.Double(4,5)\n",
    );
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x,y,z) => x*y*z\n",
    );
    assert_eq!(run(root, &update, 2)["written"], false);
}

#[test]
fn bundled_roots_can_move_and_upgrade_a_shared_dependency_together() {
    let dir = setup();
    let root = dir.path();
    for (folder, id, version) in [
        ("first", "Lab", "1"),
        ("other", "Peer", "1"),
        ("next", "Lab", "2"),
        ("next/dependencies/Peer", "Peer", "2"),
    ] {
        write(
            root,
            &format!("{folder}/manifest.daxlib"),
            &json!({"id":id,"version":version,"dependencies":{"Core":version}}).to_string(),
        );
        write(
            root,
            &format!("{folder}/lib/functions.tmdl"),
            &format!("function '{id}.F' = () => Core.F()\n"),
        );
        if !folder.contains('/') {
            write(
                root,
                &format!("{folder}/dependencies/Core/manifest.daxlib"),
                &json!({"id":"Core","version":version}).to_string(),
            );
            write(
                root,
                &format!("{folder}/dependencies/Core/lib/functions.tmdl"),
                &format!("function 'Core.F' = () => {version}\n"),
            );
        }
    }
    for model in ["a", "b"] {
        run(root, &["install", model, "first", "--write"], 0);
    }
    run(root, &["update", "b", "next", "--write"], 0);
    run(root, &["install", "a", "other", "--write"], 0);
    let blocked = run(root, &["update", "a", "next", "--write"], 2);
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("Peer requires Core")
    );
    run(
        root,
        &["update", "a", "next", "--with", "Peer", "--write"],
        0,
    );
    let status = run(root, &["status", "a", "b"], 0);
    for id in ["Lab", "Core", "Peer"] {
        assert_eq!(status["models"][0]["libraries"][id]["version"], "2");
    }
    assert_eq!(
        status["models"][1]["libraries"]["Core"]["source"],
        "next/dependencies/Core"
    );
}

#[test]
fn child_expression_is_valid_and_partial_declarations_are_local_edits() {
    let dir = setup();
    let root = dir.path();
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double'\n\texpression = (x) => x * 2\n",
    );
    run(root, &["install", "a", "pkg", "--write"], 0);
    write(
        root,
        "a/partial.tmdl",
        "function 'lab.double'\n\tisHidden\n",
    );
    assert_eq!(
        run(root, &["status", "a"], 0)["models"][0]["edited"],
        json!(["Lab.Double"])
    );
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.New' = () => 1\n",
    );
    assert!(
        run(root, &["update", "a", "pkg", "--write"], 2)["reason"]
            .as_str()
            .unwrap()
            .contains("Local edits")
    );
}

#[test]
fn changed_parameter_types_and_newly_unchecked_columns_block_updates() {
    let dir = setup();
    let root = dir.path();
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x : NUMERIC) => x * 2\nfunction 'Lab.Rows' = () => ROW(\"Value\",1)\n",
    );
    run(root, &["install", "a", "pkg", "--write"], 0);
    write(
        root,
        "a/table.tmdl",
        "table T\n\tmeasure Used = Lab.Double(3)\n\tmeasure Total = SUMX(Lab.Rows(),[Value])\n",
    );
    write(root, "q.dax", "EVALUATE { Lab.Double(3) }");
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x : TABLE) => COUNTROWS(x)\nfunction 'Lab.Pass' = (t : TABLE) => t\nfunction 'Lab.Rows' = () => Lab.Pass(ROW(\"Other\",1))\n",
    );
    let result = run(
        root,
        &["update", "a", "pkg", "--queries", "q.dax", "--write"],
        2,
    );
    let diagnostics = result["diagnostics"].as_array().unwrap();
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| d["code"] == "unchecked-argument-type")
            .count(),
        2,
        "{result}"
    );
    assert!(
        diagnostics.iter().any(|d| d["code"] == "unchecked-column"),
        "{result}"
    );
    assert_eq!(result["written"], false);
}

#[test]
fn duplicate_existing_problem_counts_as_new_and_unproven_calls_are_refused() {
    let dir = setup();
    let root = dir.path();
    write(root, "a/table.tmdl", "table T\n\tmeasure Later = 1\n");
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x) => x + [Later]\n",
    );
    run(root, &["install", "a", "pkg", "--write"], 0);
    write(root, "a/table.tmdl", "table T\n");
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.Double' = (x) => x + [Later] + [Later]\n",
    );
    let result = run(root, &["update", "a", "pkg", "--write"], 2);
    assert_eq!(result["existingDiagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(result["diagnostics"].as_array().unwrap().len(), 1);
    write(
        root,
        "a/table.tmdl",
        "table T\n\tmeasure Used = Lab.Double([Later])\n",
    );
    write(root, "pkg/lib/functions.tmdl", V1);
    let result = run(root, &["update", "a", "pkg", "--write"], 2);
    assert!(
        result["reason"]
            .as_str()
            .unwrap()
            .contains("not proven safe"),
        "{result}"
    );
}

#[test]
fn a_failed_lock_write_restores_the_original_declarations() {
    let dir = setup();
    let root = dir.path();
    run(root, &["install", "a", "pkg", "--write"], 0);
    let path = root.join("a/functions.tmdl");
    let lock = root.join("a/daxwright.lock.json");
    let original = fs::read(&path).unwrap();
    let permissions = fs::metadata(&lock).unwrap().permissions();
    let mut locked = permissions.clone();
    locked.set_readonly(true);
    fs::set_permissions(&lock, locked).unwrap();
    write(root, "pkg/lib/functions.tmdl", &V1.replace("* 2", "* 3"));
    let result = run(root, &["update", "a", "pkg", "--write"], 2);
    fs::set_permissions(&lock, permissions).unwrap();
    assert!(
        result["reason"]
            .as_str()
            .unwrap()
            .contains("daxwright.lock.json")
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(
        run(root, &["status", "a"], 0)["models"][0]["edited"],
        json!([])
    );
}

#[test]
fn git_uses_committed_inputs_including_fixture_suites() {
    let dir = setup();
    let root = dir.path();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(root.join("pkg"))
            .args(["--git-dir", ".git", "--work-tree", "."])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_PREFIX")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=disabled",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    assert!(root.join("pkg/.git/HEAD").is_file());
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    let sha = git(&["rev-parse", "HEAD"]);
    write(root, "pkg/tests/suite.json", "{}");
    write(
        root,
        "pkg/lib/functions.tmdl",
        "function 'Lab.New' = (x) => x\n",
    );
    let result = run(
        root,
        &["install", "a", "pkg", "--git", "HEAD", "--write"],
        0,
    );
    assert_eq!(result["proposed"]["Lab"]["commit"], sha);
    assert_eq!(result["changes"][0]["name"], "Lab.Double");
    git(&["add", "."]);
    git(&["commit", "-qm", "second"]);
    fs::remove_file(root.join("pkg/tests/suite.json")).unwrap();
    write(root, "a/tests/suite.json", "{}");
    let refused = run(root, &["update", "a", "pkg", "--git", "HEAD", "--write"], 2);
    for suite in ["model", "library:Lab"] {
        assert_eq!(
            refused["tests"][suite]["error"],
            "Missing tests/fixtures.json."
        );
    }
    assert_eq!(
        run(root, &["status", "a"], 0)["models"][0]["libraries"]["Lab"]["commit"],
        sha
    );
}
