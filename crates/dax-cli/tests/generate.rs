use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = "\u{feff}table 'Order''s'\r\n\t/// Gross sales\r\n\tmeasure 'Sam''s Sales' = 21\r\n\t\tlineageTag: sales-id\r\n\t\tformatString: #,0\r\n\t\tisHidden\r\n\tmeasure Budget = 10";
const GENERATED: &str = "stage/definition/daxwright.measures.tmdl";

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("definition/tables")).unwrap();
    fs::write(root.join("definition/tables/T.tmdl"), SOURCE).unwrap();
    fs::write(
        root.join("definition/database.tmdl"),
        "database\n\tcompatibilityLevel: 1702\n",
    )
    .unwrap();
    fs::write(root.join("definition/p.tmdl"), "perspective Finance\n\tperspectiveTable 'Order''s'\n\t\tperspectiveMeasure 'Sam''s Sales'\nperspective All\n\tperspectiveTable 'Order''s'\n\t\tincludeAll\n").unwrap();
    recipe(root, json!(["Sam's Sales"]), "${base} - [Budget]");
    dir
}

fn recipe(root: &Path, bases: Value, expression: &str) {
    let config = json!({"families":[{"name":"targets","bases":bases,"variants":[
        {"suffix":"Variance","expression":expression,"displayFolder":"Plan \"A\""},
        {"suffix":"Pct","name":"${base} | %","expression":["VAR d = ${variant:Variance}","RETURN DIVIDE(d, [Budget])"],
         "formatString":"0.0%","isHidden":false,"inheritPerspectives":false,"description":"Share of\n${base}"}
    ]}]});
    fs::write(root.join("measure-families.json"), config.to_string()).unwrap();
}

fn run(root: &Path, args: &[&str], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    let report: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(output.status.code(), Some(code), "{report}");
    report
}

fn generate(root: &Path, option: &str, code: i32) -> Value {
    let mut args = vec!["generate", "definition", "--output", "stage"];
    if !option.is_empty() {
        args.push(option);
    }
    run(root, &args, code)
}

#[test]
fn previews_and_stages_only_tmdl_with_the_same_bindings_and_metadata() {
    let dir = setup();
    let root = dir.path();
    fs::write(root.join("definition/notes.txt"), "not a deployment part").unwrap();
    let preview = generate(root, "", 0);
    assert_eq!(preview["written"], false);
    generate(root, "--check", 2);
    assert!(!root.join("stage").exists());
    assert_eq!(generate(root, "--write", 0)["written"], true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::metadata(root.join("stage")).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o077, 0);
    }
    let text = fs::read_to_string(root.join(GENERATED)).unwrap();
    assert_eq!(preview["after"], text);
    assert!(text.contains("measure 'Sam''s Sales | %'"));
    assert!(text.contains("VAR d = [Sam's Sales Variance]"));
    assert_eq!(text.matches("perspectiveMeasure").count(), 1);
    assert_eq!(text.matches("lineageTag:").count(), 2);
    for folder in ["definition", "stage/definition"] {
        assert_eq!(
            fs::read_to_string(root.join(folder).join("tables/T.tmdl")).unwrap(),
            SOURCE
        );
        let check = run(root, &["check", folder], 0);
        assert_eq!(check["coverage"]["checked"]["measures"], 4);
        let impact = run(root, &["impact", folder, "[Sam's Sales]"], 0);
        assert_eq!(impact["current"]["dependents"].as_array().unwrap().len(), 2);
    }
    assert!(!root.join("stage/measure-families.json").exists());
    assert!(!root.join("stage/definition/notes.txt").exists());
    let diff = run(
        root,
        &["impact", "stage/definition", "--against", "definition"],
        0,
    );
    assert_eq!(diff["changes"], json!([]));
    generate(root, "--check", 0);
    assert_eq!(generate(root, "--write", 0)["written"], false);
}

#[test]
fn tracks_stale_sources_and_removes_variants_without_reusing_staged_definitions() {
    let dir = setup();
    let root = dir.path();
    let written = generate(root, "--write", 0);
    let tags = |report: &Value| {
        report["after"]
            .as_str()
            .unwrap()
            .lines()
            .filter(|line| line.contains("lineageTag:"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    recipe(root, json!(["Sam's Sales"]), "${base} * 2");
    let stale = generate(root, "--check", 2);
    assert_eq!(stale["before"], written["after"]);
    assert_eq!(
        stale["modified"],
        json!(["definition/daxwright.measures.tmdl"])
    );
    assert_eq!(tags(&written), tags(&generate(root, "--write", 0)));
    fs::write(
        root.join("definition/tables/T.tmdl"),
        SOURCE.replace("Sam''s Sales", "Revenue"),
    )
    .unwrap();
    fs::remove_file(root.join("definition/p.tmdl")).unwrap();
    recipe(root, json!(["Revenue"]), "${base} * 3");
    let update = generate(root, "--write", 0);
    assert_eq!(tags(&update), tags(&written));
    assert!(!root.join("stage/definition/p.tmdl").exists());
    recipe(root, json!([]), "${base}");
    run(
        root,
        &["check", "definition", "--expression", "[Revenue Variance]"],
        2,
    );
    run(root, &["impact", "definition", "[Revenue Variance]"], 2);
    assert_eq!(
        generate(root, "--write", 0)["removed"],
        json!(["definition/daxwright.measures.tmdl"])
    );
    assert!(!root.join(GENERATED).exists());
    generate(root, "--check", 0);
}

#[test]
fn stages_only_deployable_item_files_and_protects_their_contents() {
    let dir = setup();
    let root = dir.path();
    let item = root.join("Sales.SemanticModel");
    let write = [
        "generate",
        "definition",
        "--output",
        "Sales.SemanticModel",
        "--write",
    ];
    fs::create_dir(root.join(".pbi")).unwrap();
    for name in [
        ".pbi/localSettings.json",
        ".pbi/cache.abf",
        "daxwright.lock.json",
        "notes.json",
    ] {
        fs::write(root.join(name), "local").unwrap();
    }
    let parts = ["definition.pbism", ".platform", "diagramLayout.json"];
    for name in parts {
        fs::write(root.join(name), "\u{feff}{}\r\n").unwrap();
    }
    run(root, &write, 0);
    for name in parts {
        assert_eq!(
            fs::read(item.join(name)).unwrap(),
            fs::read(root.join(name)).unwrap()
        );
    }
    assert_eq!(fs::read_dir(&item).unwrap().count(), 5);
    fs::remove_file(root.join("diagramLayout.json")).unwrap();
    fs::write(root.join("definition.pbism"), "{\"version\":\"4.2\"}").unwrap();
    let drift = run(
        root,
        &[
            "generate",
            "definition",
            "--output",
            "Sales.SemanticModel",
            "--check",
        ],
        2,
    );
    assert_eq!(drift["modified"], json!(["definition.pbism"]));
    assert_eq!(drift["removed"], json!(["diagramLayout.json"]));
    run(root, &write, 0);
    assert_eq!(run(root, &write, 0)["written"], false);
    fs::write(item.join(".platform"), "hand edit").unwrap();
    run(root, &write, 2);
    assert_eq!(
        fs::read_to_string(item.join(".platform")).unwrap(),
        "hand edit"
    );
}

#[test]
fn refuses_local_edits_unowned_files_and_overlapping_paths() {
    let dir = setup();
    let root = dir.path();
    for output in ["definition", "definition/stage"] {
        run(
            root,
            &["generate", "definition", "--output", output, "--write"],
            2,
        );
    }
    assert!(!root.join("definition/stage").exists());
    generate(root, "--write", 0);
    let file = root.join(GENERATED);
    let original = fs::read_to_string(&file).unwrap();
    let edited = original.replace("[Budget]", "99");
    fs::write(&file, &edited).unwrap();
    recipe(root, json!([]), "${base}");
    for option in ["", "--write", "--check"] {
        let result = generate(root, option, 2);
        assert!(
            result["reason"]
                .as_str()
                .unwrap()
                .contains("daxwright.measures.tmdl")
        );
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    fs::write(&file, original).unwrap();
    fs::write(root.join("stage/definition/local.tmdl"), "table Other").unwrap();
    generate(root, "--write", 2);
    assert!(file.exists());
    fs::remove_file(root.join("stage/definition/local.tmdl")).unwrap();
    fs::remove_file(root.join("stage/daxwright.generated.json")).unwrap();
    generate(root, "--write", 2);
    assert!(file.exists());
}

#[test]
fn refuses_collisions_invalid_recipes_and_unsafe_metadata_before_writing() {
    let dir = setup();
    let root = dir.path();
    let source = root.join("definition/tables/T.tmdl");
    fs::write(
        &source,
        format!("{SOURCE}\n\tmeasure 'Sam''s Sales VARIANCE' = 0"),
    )
    .unwrap();
    assert!(
        generate(root, "--write", 2)["reason"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
    fs::write(source, SOURCE).unwrap();
    recipe(root, json!(["Budget"]), "Gone.Function(${base})");
    assert!(
        generate(root, "--write", 2)["reason"]
            .as_str()
            .unwrap()
            .contains("measure-families.json")
    );
    fs::write(
        root.join("measure-families.json"),
        json!({"families":[{
        "name":"bad","bases":["Budget"],"variants":[
            {"suffix":"X","expression":"1","formatString":"0\nmeasure Other = 1"}
        ]}]})
        .to_string(),
    )
    .unwrap();
    generate(root, "--write", 2);
    assert!(!root.join("stage").exists());
}

#[test]
fn checks_compatibility_only_when_emitting_tags() {
    let dir = setup();
    let root = dir.path();
    generate(root, "--write", 0);
    fs::write(
        root.join("definition/database.tmdl"),
        "database\n\tcompatibilityLevel: 1500\n",
    )
    .unwrap();
    assert!(
        generate(root, "--write", 2)["reason"]
            .as_str()
            .unwrap()
            .contains("1540")
    );
    recipe(root, json!([]), "${base}");
    generate(root, "--write", 0);
    assert!(!root.join(GENERATED).exists());
}

#[test]
fn preserves_partial_table_and_calculation_item_order_and_nested_tags() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let definition = root.join("definition");
    fs::create_dir_all(definition.join("a")).unwrap();
    fs::write(definition.join("z.tmdl"), "ref table Zed\ntable Zed\n\tcalculationGroup\n\t\tcalculationItem First = 1\ntable Alpha\n\tmeasure Budget = 3\n").unwrap();
    fs::write(
        definition.join("a/second.tmdl"),
        "table Zed\n\tcalculationGroup\n\t\tcalculationItem Second = 2\n",
    )
    .unwrap();
    let base = "model Model\n\ttable Beta\n\t\tmeasure Sales = 1\n\t\t\tlineageTag: source-tag\n";
    let path = definition.join("a/third.tmdl");
    fs::write(&path, base).unwrap();
    recipe(root, json!(["Sales"]), "${base}");
    let initial = generate(root, "--write", 0);
    let lookup = run(root, &["lookup", "stage/definition", "--kind", "table"], 0);
    let tables: Vec<_> = lookup["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["name"].as_str().unwrap())
        .collect();
    assert_eq!(tables, ["Zed", "Alpha", "Beta"]);
    fs::write(&path, base.replace("Sales", "Revenue")).unwrap();
    recipe(root, json!(["Revenue"]), "${base}");
    let updated = generate(root, "--write", 0);
    assert_eq!(
        initial["after"]
            .as_str()
            .unwrap()
            .replace("Sales", "Revenue"),
        updated["after"]
    );
}
