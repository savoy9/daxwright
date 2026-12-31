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
    assert_eq!(stale["modified"], json!(["daxwright.measures.tmdl"]));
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
        json!(["daxwright.measures.tmdl"])
    );
    assert!(!root.join(GENERATED).exists());
    generate(root, "--check", 0);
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
