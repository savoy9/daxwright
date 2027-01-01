use dax_contract::Source;
use dax_contract::impact::{Analysis, ChangeKind, Dependent, Evidence, HeaderChange, ImpactReport};
use std::{fs, path::Path, process::Command};

const MODEL: &str = "tests/impact/model";
const SUITE: &str = "tests/impact/suite.json";
const PARTIAL: &str = "tests/impact/partial.json";

#[test]
fn pbir_generated_fields_require_the_corresponding_kpi_expression() {
    let root = tempfile::tempdir().unwrap();
    let report = root.path().join("definition");
    fs::create_dir(&report).unwrap();
    let model = "table T\n\tmeasure Score = 1\n\t\tkpi\n\t\t\tstatusExpression = 1\n\t\t\ttrendExpression = -1\n";
    fs::write(root.path().join("model.tmdl"), model).unwrap();
    let args = [
        root.path().to_str().unwrap(),
        "[Score]",
        "--reports",
        report.to_str().unwrap(),
    ];
    let field = |name| {
        fs::write(
            report.join("report.json"),
            serde_json::json!({
                "Measure":{"Expression":{"SourceRef":{"Entity":"T"}},"Property":name}
            })
            .to_string(),
        )
        .unwrap();
    };
    for name in ["_Score STATUS", "_Score Trend"] {
        field(name);
        assert_eq!(run(&args, 0).reports[0].references[0].target.name, "Score");
    }
    field("_Score Goal");
    let result = run(&args, 1);
    let search = &result.reports[0];
    assert!(search.references.is_empty() && !search.not_analysed.is_empty());
    fs::write(
        root.path().join("model.tmdl"),
        format!("{model}\tmeasure '_Score Trend' = 0\n"),
    )
    .unwrap();
    field("_Score Trend");
    assert!(run(&args, 0).reports[0].references.is_empty());
}

#[test]
fn report_local_measure_shadows_a_generated_kpi_field() {
    let root = tempfile::tempdir().unwrap();
    let report = root.path().join("definition");
    fs::create_dir(&report).unwrap();
    fs::write(
        root.path().join("model.tmdl"),
        "table T\n\tmeasure Score = 1\n\t\tkpi\n\t\t\ttrendExpression = 1\n",
    )
    .unwrap();
    fs::write(report.join("report.json"), r#"{"Measure":{"Expression":{"SourceRef":{"Schema":"extension","Entity":"T"}},"Property":"_Score Trend"}}"#).unwrap();
    let search = |expression: &str| {
        fs::write(report.join("reportExtensions.json"), serde_json::json!({
            "entities":[{"name":"T","measures":[{"name":"_score Trend","expression":expression}]}]
        }).to_string()).unwrap();
        run(
            &[
                root.path().to_str().unwrap(),
                "[Score]",
                "--reports",
                report.to_str().unwrap(),
            ],
            0,
        )
    };
    assert!(search("0").reports[0].references.is_empty());
    let result = search("[Score]");
    let hits = &result.reports[0].references;
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(
        hits.iter()
            .any(|h| h.target.kind == "reportMeasure" && h.target.name == "_score Trend")
    );
}

#[test]
fn pbir_reports_absent_declared_pages_by_internal_name() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("definition");
    let pages = folder.join("pages");
    fs::create_dir_all(pages.join("folder")).unwrap();
    fs::write(folder.join("report.json"), "{}").unwrap();
    fs::write(
        pages.join("folder").join("page.json"),
        r#"{"name":"present","displayName":"missing"}"#,
    )
    .unwrap();
    fs::write(
        pages.join("pages.json"),
        r#"{"pageOrder":["present","missing"],"activePageName":"other"}"#,
    )
    .unwrap();
    let result = run(
        &[MODEL, "[Total]", "--reports", folder.to_str().unwrap()],
        1,
    );
    let gaps = &result.reports[0].not_analysed;
    assert_eq!(gaps.len(), 2, "{gaps:?}");
    for name in ["missing", "other"] {
        assert!(
            gaps.iter()
                .any(|g| g.path.ends_with("pages.json") && g.reason.contains(name))
        );
    }
}

#[test]
fn pbir_column_depends_on_its_hidden_sort_key() {
    let root = tempfile::tempdir().unwrap();
    let report = root.path().join("definition");
    fs::create_dir(&report).unwrap();
    fs::write(root.path().join("model.tmdl"), "table T\n\tcolumn Label\n\t\tsortByColumn: Rank\n\tcolumn Rank\n\t\tisHidden\n\thierarchy H\n\t\tlevel L\n\t\t\tcolumn: Label\n").unwrap();
    fs::write(report.join("report.json"), r#"{"fields":[
        {"Column":{"Expression":{"SourceRef":{"Entity":"T"}},"Property":"Label"}},
        {"HierarchyLevel":{"Expression":{"Hierarchy":{"Expression":{"SourceRef":{"Entity":"T"}},"Hierarchy":"H"}},"Level":"L"}}
    ]}"#).unwrap();
    let result = run(
        &[
            root.path().to_str().unwrap(),
            "T[Rank]",
            "--reports",
            report.to_str().unwrap(),
        ],
        0,
    );
    let hits = &result.reports[0].references;
    assert_eq!(hits.len(), 2, "{hits:?}");
    for name in ["Label", "H"] {
        assert!(
            hits.iter()
                .any(|h| h.target.name == name && h.affected_by == result.selected)
        );
    }
}

#[test]
fn pbir_traces_hierarchy_levels_table_fields_and_calculation_items() {
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old");
    let new = root.path().join("new");
    let report = root.path().join("definition");
    for folder in [&old, &new, &report] {
        fs::create_dir(folder).unwrap();
    }
    let model = "table Sales\n\tcolumn K\n\t\tdataType: int64\n\tcolumn Other\n\t\tdataType: int64\n\thierarchy H\n\t\tlevel L\n\t\t\tcolumn: K\n\thierarchy Unused\n\t\tlevel L\n\t\t\tcolumn: Other\n\
        table Param\n\tcolumn Label\n\t\tsourceColumn: [Value1]\n\tmeasure Unrelated = 1\n\tpartition Param = calculated\n\t\tsource = { (\"Label\", NAMEOF(Sales[K]), 0) }\n\
        table Choices\n\tcalculationGroup\n\t\tprecedence: 1\n\t\tcalculationItem Double = SELECTEDMEASURE() * 2\n\tcolumn Mode\n\t\tdataType: string\n\t\tsourceColumn: Name\n";
    fs::write(old.join("model.tmdl"), model).unwrap();
    fs::write(
        new.join("model.tmdl"),
        model
            .replace("\thierarchy H\n\t\tlevel L\n\t\t\tcolumn: K\n", "")
            .replace("* 2", "* 3")
            .replace("\"Label\"", "\"Title\""),
    )
    .unwrap();
    let file = report.join("report.json");
    fs::write(&file, r#"{"fields":[
        {"HierarchyLevel":{"Expression":{"Hierarchy":{"Expression":{"SourceRef":{"Entity":"Sales"}},"Hierarchy":"H"}},"Level":"L"}},
        {"HierarchyLevel":{"Expression":{"Hierarchy":{"Expression":{"SourceRef":{"Entity":"Sales"}},"Hierarchy":"Unused"}},"Level":"L"}},
        {"Column":{"Expression":{"SourceRef":{"Entity":"Param"}},"Property":"Label"}},
        {"Measure":{"Expression":{"SourceRef":{"Entity":"Param"}},"Property":"Unrelated"}},
        {"Column":{"Expression":{"SourceRef":{"Entity":"Choices"}},"Property":"Mode"}}
    ]}"#).unwrap();
    let report = report.to_str().unwrap();
    let old = old.to_str().unwrap();
    let selected = run(&[old, "Sales[K]", "--reports", report], 0);
    let hits = &selected.reports[0].references;
    assert_eq!(hits.len(), 2, "{hits:?}");
    for (field, cause) in [("H", "K"), ("Label", "Param")] {
        assert!(
            hits.iter().any(|h| h.target.name == field
                && h.affected_by.as_ref().is_some_and(|o| o.name == cause))
        );
    }
    let args = [new.to_str().unwrap(), "--against", old, "--reports", report];
    let changed = run(&args, 0);
    let hits = &changed.reports[0].references;
    assert_eq!(hits.len(), 3, "{hits:?}");
    for name in ["H", "Label", "Mode"] {
        assert!(hits.iter().any(|h| h.target.name == name));
    }
    let summary = output(&[&args[..], &["--format", "summary"]].concat(), 0);
    for name in [
        "level `L`",
        "table `Param`",
        "calculationItem `'Choices'[Double]`",
    ] {
        assert!(summary.contains(name), "{summary}");
    }
    fs::write(&file, r#"{"HierarchyLevel":{"Expression":{"Hierarchy":{"Hierarchy":"Date","Expression":{"PropertyVariationSource":{"Expression":{"SourceRef":{"Entity":"Sales"}},"Property":"K","Name":"Variation"}}}},"Level":"Year"}}"#).unwrap();
    assert_eq!(
        run(&[old, "Sales[K]", "--reports", report], 0).reports[0].references[0]
            .target
            .name,
        "K"
    );
    fs::write(&file, r#"{"HierarchyLevel":{"Expression":{"Hierarchy":{"Expression":{"SourceRef":{"Entity":"Sales"}},"Hierarchy":"H"}},"Level":"Missing"}}"#).unwrap();
    assert!(
        !run(&[old, "Sales[K]", "--reports", report], 1).reports[0]
            .not_analysed
            .is_empty()
    );
}

#[test]
fn pbir_traces_filter_paths_and_unqualified_measures_of_a_selected_table() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("definition");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("report.json"), r#"{"fields":[
        {"Aggregation":{"Expression":{"Column":{"Expression":{"SourceRef":{"Entity":"Orders"}},"Property":"Amount"}},"Function":0}},
        {"Column":{"Expression":{"SourceRef":{"Entity":"Products"}},"Property":"Amount"}},
        {"Measure":{"Expression":{"SourceRef":{"Entity":"Orders"}},"Property":"Local"}}
    ]}"#).unwrap();
    fs::write(
        folder.join("reportExtensions.json"),
        r#"{"entities":[{"name":"Orders","measures":[{"name":"Local","expression":"[Decoy]"}]}]}"#,
    )
    .unwrap();
    let report = folder.to_str().unwrap();
    let impact = run(&[MODEL, "relationship:ProductKey", "--reports", report], 0);
    let hits = &impact.reports[0].references;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].target.table.as_deref(), Some("Orders"));
    assert_eq!(hits[0].affected_by, impact.selected);
    let impact = run(&[MODEL, "table:Orders", "--reports", report], 0);
    let hits = &impact.reports[0].references;
    assert!(hits.iter().any(|h| h.target.name == "Local"));
    assert!(
        hits.iter()
            .any(|h| h.report_measure.as_deref() == Some("Local") && h.target.name == "Decoy")
    );
}

#[test]
fn report_measure_needs_its_home_table_even_without_a_dax_reference() {
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old");
    let new = root.path().join("new");
    let report = root.path().join("definition");
    for folder in [&old, &new, &report] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(old.join("model.tmdl"), "table Home\n\ntable Other\n").unwrap();
    fs::write(new.join("model.tmdl"), "table Other\n").unwrap();
    fs::write(
        report.join("reportExtensions.json"),
        r#"{"entities":[
        {"name":"Home","measures":[{"name":"Constant","expression":"1"}]},
        {"name":"Other","measures":[{"name":"Display","expression":"[Constant]"}]}
    ]}"#,
    )
    .unwrap();
    fs::write(
        report.join("report.json"),
        r#"{"fields":[
        {"Measure":{"Expression":{"SourceRef":{"Entity":"Home"}},"Property":"Constant"}},
        {"Measure":{"Expression":{"SourceRef":{"Entity":"Other"}},"Property":"Display"}}
    ]}"#,
    )
    .unwrap();
    let old = old.to_str().unwrap();
    let report = report.to_str().unwrap();
    for result in [
        run(&[old, "table:Home", "--reports", report], 0),
        run(
            &[new.to_str().unwrap(), "--against", old, "--reports", report],
            0,
        ),
    ] {
        let hits = &result.reports[0].references;
        assert!(
            hits.iter().any(|h| h.target.name == "Constant"
                && h.affected_by.as_ref().is_some_and(|o| o.name == "Home")),
            "{hits:?}"
        );
        assert!(hits.iter().any(|h| h.target.name == "Display"));
    }
}

#[test]
fn report_measures_follow_table_function_and_generated_kpi_bindings() {
    let root = tempfile::tempdir().unwrap();
    let definition = root.path().join("definition");
    fs::create_dir(&definition).unwrap();
    fs::write(
        definition.join("report.json"),
        r#"{"Measure":{"Expression":{"SourceRef":{"Entity":"Orders"}},"Property":"Combined"}}"#,
    )
    .unwrap();
    fs::write(definition.join("reportExtensions.json"),r#"{"entities":[{"name":"Orders","measures":[{"name":"Combined","expression":"COUNTROWS(Products) + Pricing.Add(1) + [_Display Goal]"}]}]}"#).unwrap();
    for object in ["table:Products", "function:Pricing.Add", "[Display]"] {
        let result = run(
            &[MODEL, object, "--reports", definition.to_str().unwrap()],
            0,
        );
        let hits = &result.reports[0].references;
        assert!(
            hits.iter().any(|h| h.target.name == "Combined"),
            "{object}: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|h| h.report_measure.is_some()
                    && h.target == *result.selected.as_ref().unwrap())
        );
    }
}

#[test]
fn pbir_finds_removed_fields_and_report_measures_but_not_caption_text() {
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old");
    let new = root.path().join("new");
    let report = root.path().join("Review.Report");
    let definition = report.join("definition");
    let page = definition.join("pages").join("pg");
    let visual = page.join("visuals").join("v");
    for folder in [&old, &new, &visual] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(
        old.join("model.tmdl"),
        "table Orders\n\tcolumn Units\n\t\tdataType: int64\n\tmeasure Old = SUM(Orders[Units])\n\ntable Other\n\tcolumn Units\n\t\tdataType: int64\n",
    )
    .unwrap();
    fs::write(
        new.join("model.tmdl"),
        "table Orders\n\tmeasure New = 1\n\ntable Other\n\tcolumn Units\n\t\tdataType: int64\n",
    )
    .unwrap();
    fs::write(definition.join("report.json"), r#"{"filterConfig":{"filters":[{"field":{"Measure":{"Expression":{"SourceRef":{"Entity":"Orders"}},"Property":"Old"}}}]}}"#).unwrap();
    fs::write(
        definition.join("reportExtensions.json"),
        r#"{"name":"extension","entities":[{"name":"Orders","measures":[
        {"name":"Local","expression":"[Old] + 1","dataType":"Double"},
        {"name":"Next","expression":"[Local] * 2","dataType":"Double"},
        {"name":"Label","expression":"\"[Old]\"","dataType":"Text"}]}]}"#,
    )
    .unwrap();
    fs::write(page.join("page.json"), r#"{"name":"p","displayName":"Detail","filterConfig":{"filters":[{"filter":{"From":[{"Name":"o","Entity":"orders"}],"Where":[{"Column":{"Expression":{"SourceRef":{"Source":"o"}},"Property":"UNITS"}}]}}]}}"#).unwrap();
    fs::write(visual.join("visual.json"), r#"{"name":"Card","visual":{"query":{"queryState":{"Values":{"projections":[
        {"field":{"Measure":{"Expression":{"SourceRef":{"Schema":"extension","Entity":"Orders"}},"Property":"Next"}}},
        {"field":{"Column":{"Expression":{"SourceRef":{"Entity":"Other"}},"Property":"Units"}},"queryRef":"Orders.Units"}
    ]}}}}}"#).unwrap();
    let args = [
        new.to_str().unwrap(),
        "--against",
        old.to_str().unwrap(),
        "--reports",
        report.to_str().unwrap(),
    ];
    let result = run(&args, 0);
    assert!(result.scope.contains("Only supplied PBIR"));
    let search = &result.reports[0];
    assert_eq!(search.files, 4);
    assert_eq!(search.references.len(), 5, "{search:?}");
    assert!(
        search
            .references
            .iter()
            .any(|r| r.page.as_deref() == Some("Detail")
                && r.visual.as_deref() == Some("Card")
                && r.target.name == "Next")
    );
    assert!(
        search
            .references
            .iter()
            .any(|r| r.page.as_deref() == Some("Detail") && r.target.name == "Units")
    );
    assert!(
        search
            .references
            .iter()
            .any(|r| r.report_measure.as_deref() == Some("Local") && r.target.name == "Old")
    );
    fs::write(visual.join("mobile.json"), "{").unwrap();
    let partial = run(&args, 1);
    assert_eq!(partial.reports[0].references, search.references);
    assert!(
        partial.reports[0].not_analysed[0]
            .path
            .ends_with("mobile.json")
    );
    let summary = output(&[&args[..], &["--format", "summary"]].concat(), 1);
    for expected in [
        "Detail",
        "Card",
        "report measure `Local`",
        "Not fully analysed",
        "mobile.json",
    ] {
        assert!(summary.contains(expected), "{summary}");
    }
}

#[test]
fn pbir_distinguishes_no_hit_from_unreadable_or_unresolved_input() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("definition");
    fs::create_dir(&folder).unwrap();
    let file = folder.join("report.json");
    fs::write(
        &file,
        r#"{"caption":"[Total]","queryState":{"Measure":{"projections":[]}}}"#,
    )
    .unwrap();
    let args = [MODEL, "[Total]", "--reports", folder.to_str().unwrap()];
    let clean = run(&args, 0);
    assert!(clean.reports[0].references.is_empty());
    fs::write(
        &file,
        r#"{"Measure":{"Expression":{"SourceRef":{"Source":"unknown"}},"Property":"Total"}}"#,
    )
    .unwrap();
    let partial = run(&[&args[..], &["--reports", "missing.Report"]].concat(), 1);
    assert_eq!(partial.reports.len(), 2);
    assert!(
        partial
            .reports
            .iter()
            .all(|r| r.references.is_empty() && !r.not_analysed.is_empty())
    );
}

fn vpax(root: &Path, name: &str, bim: Option<&str>, tables: serde_json::Value) -> String {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};
    let path = root.join(format!("{name}.vpax"));
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    zip.start_file("DaxModel.json", SimpleFileOptions::default())
        .unwrap();
    write!(
        zip,
        r#"{{"ExtractionDate":"2026-01-01","Tables":{tables}}}"#
    )
    .unwrap();
    if let Some(bim) = bim {
        zip.start_file("Model.bim", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bim.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    path.to_str().unwrap().into()
}

#[test]
#[ignore = "run python fixtures/fetch.py first"]
fn public_export_excludes_internal_row_numbers_from_storage() {
    let path = "../../fixtures/vpax-corpus/Contoso.vpax";
    let report = run(&[path, "Currency[CurrencyKey]"], 0);
    let sizes = report.current.sizes.unwrap();
    assert_eq!(
        sizes.exported_at.as_deref(),
        Some("2023-03-28T13:41:48.9489073Z")
    );
    assert!(
        sizes
            .objects
            .iter()
            .any(|s| s.object.name == "CurrencyKey" && s.bytes == Some(1832))
    );
    assert!(
        sizes
            .objects
            .iter()
            .any(|s| s.object.name == "Currency" && s.bytes == Some(38256))
    );
    run(&[path, "--against", path, "--max-growth-bytes", "0"], 0);
}

#[test]
fn growth_checks_all_objects_even_when_no_definitions_changed() {
    let root = tempfile::tempdir().unwrap();
    let bim = r#"{"model":{"tables":[{"name":"Sales","columns":[{"name":"A"},{"name":"B"}]}]}}"#;
    let export = |name, size: Option<u64>| {
        vpax(
            root.path(),
            name,
            Some(bim),
            serde_json::json!([
                {"TableName":"Sales","Columns":[{"ColumnName":"A","TotalSize":size},{"ColumnName":"B","TotalSize":2}]}
            ]),
        )
    };
    let old = export("old", Some(0));
    let empty = vpax(
        root.path(),
        "empty",
        Some(r#"{"model":{"tables":[]}}"#),
        serde_json::json!([]),
    );
    run(&[&empty, "--against", &old, "--max-growth-bytes", "0"], 0);
    run(&[&empty, "--against", &empty, "--max-growth-bytes", "0"], 0);
    let new = export("new", Some(12));
    let args = [new.as_str(), "--against", &old, "--max-growth-bytes", "11"];
    let report = run(&args, 1);
    assert!(report.changes.is_empty());
    let check = report.growth.unwrap();
    assert!(check.unknown.is_empty());
    assert_eq!(check.exceeded.len(), 3);
    for name in ["A", "Sales", "model"] {
        assert!(
            check
                .exceeded
                .iter()
                .any(|s| s.object.name == name && s.growth_bytes == 12)
        );
    }
    let summary = output(&[&args[..], &["--format", "summary"]].concat(), 1);
    assert!(
        summary.contains("'Sales'[A]")
            && summary.contains("+12 bytes")
            && !summary.contains("Incomplete analysis")
    );
    run(&[&new, "--against", &old, "--max-growth-bytes", "12"], 0);
    run(&[&old, "--against", &new, "--max-growth-bytes", "0"], 0);
    for size in [None, Some(u64::MAX)] {
        let partial = export("partial", size);
        let result = run(
            &[&new, "--against", &partial, "--max-growth-bytes", "12"],
            1,
        );
        let check = result.growth.unwrap();
        assert_eq!(check.unknown.len(), if size.is_none() { 3 } else { 2 });
        assert!(check.exceeded.is_empty());
    }
    output(&[MODEL, "--against", &old, "--max-growth-bytes", "1"], 2);
}

#[test]
fn sidecar_stats_keep_the_tmdl_graph_and_unknown_sizes() {
    let root = tempfile::tempdir().unwrap();
    let file = vpax(
        root.path(),
        "stats",
        None,
        serde_json::json!([
            {"TableName":"orders","Columns":[{"ColumnName":"AMOUNT","TotalSize":0},
                {"ColumnName":"Adjusted","TotalSize":32}]}
        ]),
    );
    let args = [MODEL, "Orders[Amount]", "--stats", &file];
    let report = run(&args, 0);
    let sizes = report.current.sizes.unwrap();
    assert_eq!(sizes.exported_at.as_deref(), Some("2026-01-01"));
    let bytes = |name| {
        sizes
            .objects
            .iter()
            .find(|s| s.object.name == name)
            .unwrap()
            .bytes
    };
    assert_eq!(bytes("Amount"), Some(0));
    assert_eq!(bytes("Adjusted"), Some(32));
    assert_eq!(bytes("Orders"), None);
    let summary = output(&[&args[..], &["--format", "summary"]].concat(), 0);
    for expected in ["2026-01-01", "0 bytes", "32 bytes", "unknown"] {
        assert!(summary.contains(expected), "{summary}");
    }
}

#[test]
fn bim_relationship_evidence_identifies_the_endpoint_without_file_offsets() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("example.bim");
    fs::write(
        &path,
        r#"{"model":{"tables":[
            {"name":"Orders","columns":[{"name":"Key"}]},
            {"name":"Product","columns":[{"name":"Key"}]}
        ],"relationships":[{"name":"Link","fromTable":"Orders","fromColumn":"Key",
                            "toTable":"Product","toColumn":"Key"}]}}"#,
    )
    .unwrap();
    let report = run(&[path.to_str().unwrap(), "Orders[Key]"], 0);
    let reference = &find(&report.current, "Link").references[0];
    assert_eq!(reference.via, Evidence::Endpoint);
    assert_eq!(
        reference.span.source,
        Source::Model {
            table: None,
            object: "Link".into(),
            property: "relationship.fromColumn".into(),
        }
    );
}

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
    let baseline = tests.iter().find(|t| t.id == "missing").unwrap();
    assert!(baseline.direct && baseline.not_analysed.is_some());
    assert_eq!(baseline.references[0].target.name, "Total");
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
    serde_json::from_str(&output(args, exit)).unwrap()
}

fn output(args: &[&str], exit: i32) -> String {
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
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn summary_counts_callers_not_occurrences_and_preserves_json_and_refusals() {
    let json = output(&[MODEL, "[Total]"], 0);
    assert_eq!(output(&[MODEL, "[Total]", "--format", "json"], 0), json);
    let summary = output(
        &[MODEL, "[Total]", "--format", "summary", "--suite", SUITE],
        0,
    );
    assert!(summary.contains("6 direct, 1 indirect"));
    assert!(summary.contains("| Kind: measure | 3 | 1 |"));
    assert!(summary.contains("| Table: `Orders` | 3 | 1 |"));
    assert!(summary.contains("| Table: `Summary` | 1 | 0 |"));
    assert!(summary.contains("| No table | 1 | 0 |"));
    assert!(summary.contains("`'Orders'[Twice]`"));
    assert!(!summary.contains("[Fee]"));
    assert!(summary.contains("`tests/impact/suite.json`: `indirect`"));
    assert!(!summary.contains("minimum"));

    let refused = output(&[MODEL, "[Absent]", "--format", "summary"], 2);
    assert!(refused.contains("Impact refused") && refused.contains("No model object"));
    assert!(!refused.contains("0 direct"));
    for options in [
        &["--format", "other"][..],
        &["--format", "json", "--format", "summary"],
    ] {
        let args = [&[MODEL, "[Total]"][..], options].concat();
        assert!(output(&args, 2).contains("Expected impact"));
    }
}

#[test]
fn summary_counts_each_incomplete_expression_once_per_reason() {
    let model = tempfile::tempdir().unwrap();
    fs::write(
        model.path().join("Model.tmdl"),
        "table Sales\n\tmeasure Base = 1\n\tmeasure A = [Base] + [Missing] + [Missing] + [Other]\n\tmeasure B = [Missing]\n",
    ).unwrap();
    let summary = output(
        &[
            model.path().to_str().unwrap(),
            "[Base]",
            "--format",
            "summary",
        ],
        1,
    );
    assert!(summary.contains("minimum"));
    assert!(summary.contains("1 direct, 0 indirect"));
    assert!(summary.contains("Expressions not fully analysed: 2"));
    assert!(summary.contains("2: `Cannot find 'Missing'"));
    assert!(summary.contains("1: `Cannot find 'Other'"));
}

#[test]
fn summary_keeps_both_graphs_and_marks_even_test_or_header_only_gaps() {
    let comparison = output(
        &[
            "tests/impact/after",
            "--against",
            "tests/impact/before",
            "--suite",
            PARTIAL,
            "--format",
            "summary",
        ],
        1,
    );
    assert!(comparison.contains("**Current dependents:** 1 direct"));
    assert!(comparison.contains("**Before dependents:** 2 direct"));
    assert!(comparison.contains("`'Orders'[Caller]`"));
    assert_eq!(comparison.matches("`partial`").count(), 1);
    let tests = output(
        &[MODEL, "[Total]", "--suite", PARTIAL, "--format", "summary"],
        1,
    );
    assert!(tests.contains("minimum") && tests.contains("6 not fully analysed"));
    let headers = output(
        &[
            MODEL,
            "--against",
            MODEL,
            "--queries",
            "tests/impact/new-app",
            "--against-queries",
            "tests/impact/old-app",
            "--format",
            "summary",
        ],
        1,
    );
    assert!(headers.contains("minimum") && headers.contains("3 changed result sets, 1 unknown"));
    assert!(headers.contains("page.dax` (result set 0): removed `[Net]`, `Product Info[Cost]`"));
    assert!(headers.contains("added `[net]`"));
    assert!(headers.contains("unknown.dax` (result set 0): unknown"));
}

#[test]
fn summary_limits_test_cases_result_sets_and_headers_within_a_set() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let older = root.path().join("older");
    fs::create_dir(&older).unwrap();
    let cases: Vec<_> = (0..12)
        .map(|i| {
            serde_json::json!({
                "id": format!("case{i:02}"), "kind": "dev model",
                "input": {"query": "EVALUATE { [Total] }"},
                "expect": {"structure": {"minRows": 1}}
            })
        })
        .collect();
    let suite = root.path().join("cases.json");
    fs::write(&suite, serde_json::json!({"cases": cases}).to_string()).unwrap();
    fs::write(
        root.path().join("report.dax"),
        "EVALUATE ROW(\"A\", 1, \"B\", 2, \"C\", 3, \"D\", 4)\n".repeat(12),
    )
    .unwrap();
    let summary = output(
        &[
            "tests/impact/after",
            "--against",
            "tests/impact/before",
            "--queries",
            path,
            "--against-queries",
            older.to_str().unwrap(),
            "--suite",
            suite.to_str().unwrap(),
            "--format",
            "summary",
        ],
        1,
    );
    assert!(summary.contains("2 more tests") && !summary.contains("case10"));
    assert!(summary.contains("2 more result sets") && !summary.contains("result set 10"));
    assert!(summary.contains("added `[A]`, `[B]`, `[C]`, 1 more"));
}

#[test]
fn summary_stays_small_with_1900_dependents() {
    use std::fmt::Write;
    let model = tempfile::tempdir().unwrap();
    let mut text = String::from("table Source\n\tmeasure Base = 1\n");
    for table in 0..19 {
        writeln!(text, "\ntable Group{table:02}").unwrap();
        for i in 0..100 {
            writeln!(
                text,
                "\tmeasure M{table:02}_{i:02} = [Base] + [Base] + [Base] + [Base]"
            )
            .unwrap();
        }
    }
    fs::write(model.path().join("Model.tmdl"), text).unwrap();
    let folder = model.path().to_str().unwrap();
    let summary = output(&[folder, "[Base]", "--format", "summary"], 0);
    assert!(summary.contains("1900 direct, 0 indirect"));
    assert!(summary.contains("| 9 other tables | 900 | 0 |"));
    assert!(summary.contains("[M00_09]") && !summary.contains("[M00_10]"));
    assert!(summary.contains("1890 more"));
    assert!(summary.len() < 2048, "{} bytes", summary.len());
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
    let folder = dir.join("a model/definition");
    fs::create_dir_all(&folder).unwrap();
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
    let recipe = dir.join("a model/measure-families.json");
    fs::write(&recipe, r#"{"families":[{"name":"annual","bases":["Total"],"variants":[{"suffix":"PY","expression":"${base}"}]},{"template":"targets","bases":["Total"]}]}"#).unwrap();
    let templates = dir.join("a model/daxwright.templates.json");
    fs::write(&templates, r#"{"templates":[{"name":"targets","variants":[{"suffix":"Variance","expression":"${base} - 1"}]}]}"#).unwrap();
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
    fs::write(
        &recipe,
        fs::read_to_string(&recipe)
            .unwrap()
            .replace("${base}", "${base} + 1"),
    )
    .unwrap();
    let only_recipe = run(&[folder.to_str().unwrap(), "--git", "HEAD"], 0);
    assert_eq!(only_recipe.changes.len(), 1);
    assert_eq!(only_recipe.changes[0].object.name, "Total PY");
    assert!(matches!(
        only_recipe.changes[0].change,
        ChangeKind::Modified
    ));
    fs::write(&templates, r#"{"templates":[{"name":"targets","variants":[{"suffix":"Variance","expression":"${base} - 2"}]}]}"#).unwrap();
    let both = run(&[folder.to_str().unwrap(), "--git", "HEAD"], 0);
    assert!(
        both.changes
            .iter()
            .any(|c| c.object.name == "Total Variance" && matches!(c.change, ChangeKind::Modified))
    );
    fs::write(&path, "table Staged").unwrap();
    git(&["add", "."]);
    fs::copy("tests/impact/after/Model.tmdl", &path).unwrap();
    fs::remove_file(recipe).unwrap();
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
    assert_eq!(report.changes.len(), 5);
    for name in ["Total PY", "Total Variance"] {
        assert!(
            report
                .changes
                .iter()
                .any(|c| c.object.name == name && matches!(c.change, ChangeKind::Removed))
        );
    }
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
