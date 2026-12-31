use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command};
use zip::{ZipWriter, write::SimpleFileOptions};

fn package(dir: &Path, definition: bool, stats: bool) {
    let mut zip = ZipWriter::new(fs::File::create(dir.join("private.vpax")).unwrap());
    let bim = json!({"name":"privateModel","model":{
        "annotations":[{"name":"private","value":"private"}],
        "tables":[
            {"name":"privateA","columns":[{"name":"privateKey","dataType":"int64"}]},
            {"name":"privateB","description":"private","columns":[
                {"name":"privateFK","dataType":"int64"},
                {"name":"privateText","dataType":"string","type":"calculated","expression":"\"private\"",
                 "formatString":"private","displayFolder":"private"}],
             "measures":[{"name":"privateMeasure","expression":"SUM(privateB[privateFK])"}],
             "partitions":[{"name":"private","source":{"type":"m","expression":"private"}}]}
        ],"relationships":[{"name":"privateLink","fromTable":"privateB","fromColumn":"privateFK",
            "toTable":"privateA","toColumn":"privateKey","isActive":false,"crossFilteringBehavior":"bothDirections"}]
    }});
    let meta = json!({"ServerName":"private","ExtractionDate":"private","ExtractorProperties":{"StatisticsEnabled":stats},
        "Tables":[{"TableName":"privateA","RowsCount":100,"Columns":[
            {"$id":"1","ColumnName":"privateKey","ColumnCardinality":100}]},
            {"TableName":"privateB","RowsCount":1001,"Columns":[
            {"$id":"2","ColumnName":"privateFK","ColumnCardinality":92},
            {"ColumnName":"privateText","Encoding":"private","ColumnCardinality":stats.then_some(500)}]}],
        "Relationships":[{"Name":"privateLink","FromColumn":{"$ref":"2"},"ToColumn":{"$ref":"1"},
            "MissingKeys":if stats { 12 } else { 0 }}]});
    if definition {
        zip.start_file("Model.bim", SimpleFileOptions::default())
            .unwrap();
        write!(zip, "{bim}").unwrap();
    }
    zip.start_file("DaxModel.json", SimpleFileOptions::default())
        .unwrap();
    write!(zip, "{meta}").unwrap();
    zip.finish().unwrap();
}

fn run(dir: &Path, args: &[&str], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .current_dir(dir)
        .args(["fixture", "generate", "private.vpax"])
        .args(args)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{report}");
    assert!(!report.to_string().contains("private"));
    assert!(output.stderr.is_empty());
    report
}

#[test]
fn only_shape_crosses_the_boundary_and_writes_never_replace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    package(root, true, true);
    let options = ["--scale", "0.1", "--seed", "77"];
    let preview = run(root, &options, 0);
    let recipe = &preview["recipe"];
    assert_eq!(recipe["seed"], 77);
    assert_eq!(recipe["tables"][0]["rows"], 10);
    assert_eq!(recipe["tables"][1]["rows"], 101);
    assert_eq!(recipe["tables"][1]["columns"][0]["distinct"], 12);
    assert_eq!(recipe["tables"][1]["columns"][1]["distinct"], 101);
    assert_eq!(
        recipe["relationships"][0],
        json!({"fromTable":"Table2","fromColumn":"Field1",
        "toTable":"Table1","toColumn":"Field1","unmatchedKeys":2,"active":false,"bothDirections":true})
    );
    let path = root.join("recipe.json");
    assert!(!path.exists());
    let write = ["--write", "recipe.json"];
    assert_eq!(
        run(root, &[&options[..], &write].concat(), 0)["written"],
        true
    );
    run(root, &write, 2);
    assert_eq!(
        &serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        recipe
    );
    for scale in ["0", "1.1", "NaN", "-1"] {
        run(root, &["--scale", scale], 2);
    }
}

#[test]
fn unknowns_are_not_zero_and_partial_packages_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    package(root, true, false);
    let report = run(root, &["--write", "edit.json"], 1);
    assert_eq!(report["written"], true);
    assert_eq!(
        report["recipe"]["relationships"][0].get("unmatchedKeys"),
        Some(&Value::Null)
    );
    assert_eq!(
        report["recipe"]["tables"][1]["columns"][1].get("distinct"),
        Some(&Value::Null)
    );
    package(root, false, false);
    run(root, &[], 2);
    fs::write(root.join("private.vpax"), "private").unwrap();
    run(root, &[], 2);
}
