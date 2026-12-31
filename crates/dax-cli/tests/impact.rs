use dax_contract::Source;
use dax_contract::impact::{Analysis, ChangeKind, Dependent, Evidence, HeaderChange, ImpactReport};
use std::{fs, path::Path, process::Command};

const MODEL: &str = "tests/impact/model";
const SUITE: &str = "tests/impact/suite.json";
const PARTIAL: &str = "tests/impact/partial.json";

#[test]
fn suggests_cases_by_suite_including_filters_and_external_queries() {
    let report = run(&[MODEL, "[Total]", "--suite", SUITE, "--suite", PARTIAL], 1);
    assert_eq!(report.test_suites, 2);
    assert!(report.scope.contains("App queries were not searched"));
    let tests = &report.current.suggested_tests;
    let mut selected = tests.iter().filter(|t| t.suite == SUITE);
    let first = selected.next().unwrap();
    assert_eq!(first.id, "direct");
    assert!(first.direct);
    assert_eq!(first.references[0].target.name, "Total");
    for id in ["file", "indirect"] {
        let test = selected.next().unwrap();
        assert_eq!(test.id, id);
        assert!(!test.direct);
        assert_eq!(test.references[0].target.name, "Twice");
    }
    assert!(selected.next().is_none());
    assert_eq!(
        tests
            .iter()
            .filter(|t| t.suite == PARTIAL && t.not_analysed.is_some())
            .count(),
        6
    );
    let partial = tests.iter().find(|t| t.id == "partial").unwrap();
    assert!(partial.direct);
    assert_eq!(partial.references[0].target.name, "Total");
    let broken = run(&[MODEL, "Orders[Amount]", "--suite", PARTIAL], 1);
    assert!(
        broken
            .current
            .suggested_tests
            .iter()
            .any(|t| t.id == "broken-filtered" && t.direct && t.not_analysed.is_some())
    );
    let column = run(&[MODEL, "Orders[Amount]", "--suite", SUITE], 0);
    assert!(
        column
            .current
            .suggested_tests
            .iter()
            .any(|t| t.id == "filtered" && t.direct)
    );
    let rel = run(&[MODEL, "relationship:ProductKey", "--suite", SUITE], 0);
    let filtered = rel
        .current
        .suggested_tests
        .iter()
        .find(|t| t.id == "filtered")
        .unwrap();
    assert!(
        filtered
            .references
            .iter()
            .any(|r| r.via == Evidence::PossibleFilter)
    );
}

#[test]
fn suggestions_keep_old_bindings_and_unanalysable_current_cases() {
    let report = run(
        &[
            "tests/impact/after",
            "--against",
            "tests/impact/before",
            "--suite",
            PARTIAL,
        ],
        1,
    );
    assert!(
        report
            .current
            .suggested_tests
            .iter()
            .all(|t| t.not_analysed.is_some())
    );
    assert_eq!(report.current.suggested_tests.len(), 6);
    let old = report.before.unwrap();
    assert!(
        old.suggested_tests
            .iter()
            .any(|t| t.id == "direct" && t.direct)
    );
    assert!(
        old.suggested_tests
            .iter()
            .any(|t| t.id == "caller" && t.references[0].target.name == "Caller")
    );
}

fn run(args: &[&str], exit: i32) -> ImpactReport {
    let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
        .arg("impact")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(exit),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn find<'a>(analysis: &'a Analysis, name: &str) -> &'a Dependent {
    analysis
        .dependents
        .iter()
        .find(|d| Path::new(&d.object.name).ends_with(name))
        .unwrap_or_else(|| panic!("Missing {name}: {analysis:?}"))
}

fn slices(d: &Dependent) -> Vec<String> {
    d.references
        .iter()
        .map(|r| {
            let path = match &r.span.source {
                Source::Tmdl { path } => path,
                Source::DaxFile { path } => {
                    assert_eq!(*path, d.object.name);
                    path
                }
                _ => panic!("Expected a file location"),
            };
            fs::read_to_string(path).unwrap()[r.span.start as usize..r.span.end as usize].into()
        })
        .collect()
}

#[test]
fn bound_occurrences_across_properties_and_query_scopes() {
    let report = run(
        &[
            MODEL,
            "[total]",
            "--queries",
            "tests/impact/app",
            "--queries",
            "tests/impact/other",
        ],
        0,
    );
    assert!(report.scope.contains("Power BI reports were not searched"));
    assert!(report.scope.contains("Test suites were not searched"));
    assert_eq!(report.query_files, 5);
    let a = &report.current;
    let twice = find(a, "Twice");
    assert!(twice.direct);
    assert_eq!(slices(twice), ["[Total]", "orders[total]"]);
    assert_eq!(slices(find(a, "Scale")), ["[Total]", "[Total]"]);
    assert_eq!(slices(find(a, "Summary")), ["[Total]"]);
    assert_eq!(
        slices(find(a, "Display")),
        ["[Total]", "[Total]", "[Total]"]
    );
    assert_eq!(slices(find(a, "Pricing.Add")), ["[Total]"]);
    assert!(!find(a, "Fee").direct);
    assert_eq!(slices(find(a, "Fee")), ["Pricing.Add"]);
    assert_eq!(slices(find(a, "direct.dax")), ["[Total]"]);
    assert!(!find(a, "totals.dax").direct);
    assert_eq!(slices(find(a, "totals.dax")), ["[Twice]"]);
    assert!(
        !a.dependents
            .iter()
            .any(|d| d.object.name.ends_with("override.dax") || d.object.name == "Decoy")
    );
    assert!(find(&run(&[MODEL, "function:pricing.add"], 0).current, "Fee").direct);
}

#[test]
fn distinct_columns_shadowing_roles_and_relationship_evidence() {
    let report = run(
        &[MODEL, "Orders[Amount]", "--queries", "tests/impact/other"],
        0,
    );
    let a = &report.current;
    assert_eq!(slices(find(a, "Adjusted")), ["[Amount]"]);
    assert!(
        !a.dependents
            .iter()
            .any(|d| matches!(d.object.name.as_str(), "Other" | "Reader"))
    );
    assert_eq!(find(a, "all.dax").references[0].via, Evidence::WholeTable);
    assert!(
        !a.dependents
            .iter()
            .any(|d| d.object.name.ends_with("keys.dax"))
    );
    let products = run(&[MODEL, "Products[Amount]"], 0);
    assert_eq!(slices(find(&products.current, "Reader")), ["[Amount]"]);
    let orders = run(&[MODEL, "table:Orders", "--queries", "tests/impact/app"], 0);
    assert_eq!(slices(find(&orders.current, "override.dax")), ["Orders"]);
    assert!(products.scope.contains("App queries were not searched"));
    assert!(
        !orders
            .current
            .dependents
            .iter()
            .any(|d| d.object.name == "Decoy")
    );
    let key = run(&[MODEL, "Orders[Key]"], 0);
    assert_eq!(slices(find(&key.current, "ProductKey")), ["Orders.Key"]);
    let rel = run(&[MODEL, "relationship:ProductKey"], 0);
    for name in ["ViaKey", "OtherKey", "Label"] {
        assert!(find(&rel.current, name).direct);
    }
    let total = find(&rel.current, "Total");
    assert!(!total.direct);
    assert_eq!(total.references[0].via, Evidence::PossibleFilter);
}

#[test]
fn whole_rows_and_disconnected_group_effects_reach_callers() {
    let report = run(&[MODEL, "Orders[Adjusted]"], 0);
    for name in ["Display", "DistinctRows"] {
        let d = find(&report.current, name);
        assert_eq!(slices(d), ["Orders"]);
        assert_eq!(d.references[0].via, Evidence::WholeTable);
    }
    assert!(
        !report
            .current
            .dependents
            .iter()
            .any(|d| d.object.name == "RowCount")
    );

    let group = run(&[MODEL, "table:Scales", "--queries", "tests/impact/app"], 0);
    let query = find(&group.current, "totals.dax");
    assert!(!query.direct);
    assert!(
        query
            .references
            .iter()
            .any(|r| r.target.name == "Scales" && r.via == Evidence::PossibleFilter)
    );
}

#[test]
fn parse_and_binding_gaps_dont_erase_other_evidence() {
    let report = run(&[MODEL, "[Total]", "--queries", "tests/impact/broken"], 1);
    assert_eq!(report.current.not_analysed.len(), 2);
    assert_eq!(slices(find(&report.current, "unknown.dax")), ["[Total]"]);
}

#[test]
fn compares_both_graphs_including_callers_of_removed_names() {
    let report = run(
        &[
            "tests/impact/after",
            "--against",
            "tests/impact/before",
            "--queries",
            "tests/impact/consumers",
        ],
        1,
    );
    assert_eq!(report.changes.len(), 3);
    assert!(
        matches!(&report.query_outputs[0].change, HeaderChange::Unknown { before: Some(old), current: None } if old == &["[Value]"])
    );
    assert!(
        report
            .changes
            .iter()
            .any(|c| matches!(c.change, ChangeKind::Modified) && c.object.name == "Total")
    );
    assert!(
        report
            .changes
            .iter()
            .any(|c| matches!(c.change, ChangeKind::Removed) && c.object.name == "Old")
    );
    assert!(
        report
            .changes
            .iter()
            .any(|c| matches!(c.change, ChangeKind::Added) && c.object.name == "New")
    );
    let old = report.before.unwrap();
    assert!(old.not_analysed.is_empty());
    assert!(find(&old, "Caller").direct);
    assert!(find(&old, "old.dax").direct);
    assert!(find(&report.current, "Twice").direct);
    assert_eq!(report.current.not_analysed.len(), 2);
}

#[test]
fn compares_exact_labels_per_result_set_and_keeps_unknowns() {
    let report = run(
        &[
            MODEL,
            "--against",
            MODEL,
            "--queries",
            "tests/impact/new-app",
            "--against-queries",
            "tests/impact/old-app",
        ],
        1,
    );
    assert!(report.changes.is_empty());
    assert_eq!(report.query_files, 3);
    assert_eq!(report.query_outputs.len(), 4, "{:?}", report.query_outputs);
    let change = |name, n| {
        &report
            .query_outputs
            .iter()
            .find(|q| Path::new(&q.path).ends_with(name) && q.result_set == n)
            .unwrap()
            .change
    };
    assert!(
        matches!(change("page.dax", 0), HeaderChange::Changed {removed,added}
        if removed == &["[Net]", "Product Info[Cost]"] && added == &["[net]"])
    );
    assert!(
        matches!(change("page.dax", 2), HeaderChange::Changed {removed,added}
        if removed == &["[Value1]", "[Value2]"] && added.is_empty())
    );
    assert!(
        matches!(change("gone.dax", 0), HeaderChange::Changed {removed,added}
        if removed == &["Orders[Key]", "[Label]"] && added.is_empty())
    );
    assert!(matches!(
        change("unknown.dax", 0),
        HeaderChange::Unknown { .. }
    ));
}

#[test]
fn same_query_exposes_model_column_renames_but_not_measure_values() {
    let report = run(
        &[
            "tests/impact/new-model",
            "--against",
            "tests/impact/old-model",
            "--queries",
            "tests/impact/columns",
        ],
        0,
    );
    assert_eq!(report.query_outputs.len(), 2, "{:?}", report.query_outputs);
    assert!(
        matches!(&report.query_outputs[0].change, HeaderChange::Changed { removed, added }
        if removed == &["Items[Cost]", "Items[Qty]"] && added == &["Items[Price]", "Items[QTY]"])
    );
    assert!(
        matches!(&report.query_outputs[1].change, HeaderChange::Changed { removed, added }
        if removed == &["Items[Qty]"] && added == &["Items[QTY]"])
    );
}

#[test]
fn git_reads_only_the_model_subtree_and_leaves_the_dirty_index_alone() {
    let dir = std::env::temp_dir().join(format!("impact-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&dir)
            .args(["--git-dir", ".git", "--work-tree", "."])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_PREFIX")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    git(&["init", "-q"]);
    assert!(dir.join(".git/HEAD").is_file());
    let folder = dir.join("a model");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("orders.tmdl");
    fs::copy("tests/impact/before/Model.tmdl", &path).unwrap();
    let app = dir.join("app");
    fs::create_dir(&app).unwrap();
    let query = app.join("page.dax");
    fs::write(&query, "EVALUATE ROW(\"Old\", [Old])").unwrap();
    let removed = app.join("removed.dax");
    fs::write(&removed, "EVALUATE { 1 }").unwrap();
    let suite = dir.join("suite.json");
    fs::write(&suite, r#"{"cases":[{"id":"page","kind":"dev model","input":{"queryFile":"app/page.dax"},"expect":{"structure":{"minRows":1}}}]}"#).unwrap();
    fs::write(dir.join("other.tmdl"), "table Unrelated").unwrap();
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
        "model",
    ]);
    fs::write(&path, "table Staged").unwrap();
    git(&["add", "."]);
    fs::copy("tests/impact/after/Model.tmdl", &path).unwrap();
    fs::write(&query, "EVALUATE ROW(\"New\", [New])").unwrap();
    fs::remove_file(&removed).unwrap();
    let snapshot = || {
        (
            git(&["rev-parse", "HEAD"]),
            fs::read(dir.join(".git/index")).unwrap(),
            fs::read(&path).unwrap(),
        )
    };
    let initial = snapshot();
    let report = run(
        &[
            folder.to_str().unwrap(),
            "--git",
            "HEAD",
            "--queries",
            app.to_str().unwrap(),
            "--suite",
            suite.to_str().unwrap(),
        ],
        1,
    );
    assert_eq!(initial, snapshot());
    assert_eq!(report.changes.len(), 3);
    let old = report.before.unwrap();
    assert_eq!(old.suggested_tests[0].references[0].target.name, "Old");
    assert_eq!(
        report.current.suggested_tests[0].changed_file.as_deref(),
        Some("app/page.dax")
    );
    assert_eq!(
        report.current.suggested_tests[0].references[0].target.name,
        "New"
    );
    assert!(
        old.dependents
            .iter()
            .any(|d| d.object.name.ends_with(":page.dax") && d.references[0].target.name == "Old")
    );
    assert_eq!(report.query_outputs.len(), 2);
    assert!(
        matches!(&report.query_outputs[0].change, HeaderChange::Changed { removed, added }
        if removed == &["[Old]"] && added == &["[New]"])
    );
    assert!(
        matches!(&report.query_outputs[1].change, HeaderChange::Changed { removed, added }
        if removed == &["[Value]"] && added.is_empty())
    );
    let Source::Tmdl { path } = &find(&old, "Caller").references[0].span.source else {
        panic!()
    };
    assert!(path.ends_with(":orders.tmdl"));
    fs::remove_dir_all(dir).unwrap();
}
