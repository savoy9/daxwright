use super::*;
use compare::compare;
use dax_contract::{Column, DifferenceKind, QueryResult, ResultSet, Value::*};
use dax_live::{LiveModel, Query};
use dax_model::{Mode, load_tmdl};

fn rows(values: Vec<(i64, dax_contract::Value)>) -> QueryResult {
    QueryResult {
        dax: "EVALUATE ...".into(),
        result_sets: vec![ResultSet {
            columns: ["T[K]", "[value]"]
                .map(|name| Column {
                    name: name.into(),
                    node_id: None,
                })
                .into(),
            rows: values
                .into_iter()
                .map(|(k, v)| vec![Integer(k), v])
                .collect(),
        }],
    }
}

#[test]
fn rewrite_evidence_requires_a_clean_match_in_every_context() {
    let side = rows(vec![(1, Integer(1))]);
    let pair = compare(
        "expressions",
        0,
        &[side.clone(), side],
        &["total".into()],
        0.,
    )
    .unwrap();
    let mut result = ComparisonResult {
        comparison: Comparison {
            verdict: Verdict::NoDifferenceFound,
            summary: Default::default(),
            tolerance: 0.,
            columns: vec![],
            skipped: vec![],
            pairs: vec![pair],
        },
        cut: false,
        clean: true,
    };
    assert_eq!(result.matched_contexts(), Some(1));
    result.cut = true;
    assert_eq!(result.matched_contexts(), None);
    result.cut = false;
    result.clean = false;
    assert_eq!(result.matched_contexts(), None);
    result.clean = true;
    result.comparison.verdict = Verdict::Inconclusive;
    assert_eq!(result.matched_contexts(), None);
    result.comparison.verdict = Verdict::NoDifferenceFound;
    let coverage = &mut result.comparison.pairs[0].coverage;
    coverage.push(dax_contract::Coverage {
        context: "groups".into(),
        matched: 0,
        both_blank: 0,
        tolerated: 0,
    });
    assert_eq!(result.matched_contexts(), None);
}

#[test]
fn key_join_preserves_missing_blank_and_type_differences() {
    let a = rows(vec![
        (1, Blank),
        (2, Integer(0)),
        (3, Blank),
        (4, Integer(1)),
        (5, Blank),
    ]);
    let b = rows(vec![
        (4, Double(1.)),
        (3, String("".into())),
        (2, Integer(0)),
        (1, Integer(0)),
        (6, Blank),
    ]);
    let pair = compare("test", 0, &[a, b], &["k".into()], 0.).unwrap();
    assert_eq!(pair.coverage[0].matched, 4);
    assert_eq!(pair.differences, 5);
    assert_eq!(pair.first_differences[0].right_row, Some(3));
    assert_eq!(pair.first_differences[2].kind, DifferenceKind::Type);
    assert_eq!(pair.first_differences[3].right_row, None);
    assert_eq!(pair.first_differences[4].left_row, None);
}

#[test]
fn paired_debug_cell_follows_typed_keys_and_never_fills_a_missing_row() {
    let left = rows(vec![(2, Blank), (1, Double(-0.0))]).result_sets;
    let right = rows(vec![(1, Double(0.0)), (2, String("".into()))]).result_sets;
    let (count, cell) = first_cell(&left, &right, false).unwrap();
    assert_eq!(count, 2);
    assert_eq!(cell.unwrap().row["T[K]"], Integer(2));
    let suppressed = rows(vec![(1, Double(0.0))]).result_sets;
    assert!(first_cell(&left, &suppressed, false).is_err());
}

#[test]
fn signed_zeros_match_exactly_as_keys_and_values() {
    let side = |zero| {
        let mut query = rows(vec![(1, Double(zero))]);
        query.result_sets[0].rows[0][0] = Double(zero);
        query
    };
    let pair = compare("test", 0, &[side(-0.0), side(0.0)], &["k".into()], 0.).unwrap();
    assert_eq!(pair.coverage[0].matched, 1);
    assert_eq!(pair.coverage[0].tolerated, 0);
    assert_eq!(pair.differences, 0);
}

#[test]
fn double_tolerance_is_absolute_and_never_rounds_exact_numbers() {
    let a = rows(vec![
        (1, Double(0.)),
        (2, Integer(i64::MAX)),
        (3, Currency(i64::MAX)),
        (4, Double(1e10)),
    ]);
    let b = rows(vec![
        (1, Double(1e-9)),
        (2, Integer(i64::MAX - 1)),
        (3, Currency(i64::MAX - 1)),
        (4, Double(1e10 + 1.)),
    ]);
    let queries = [a, b];
    let result = compare("test", 0, &queries, &["k".into()], DEFAULT_TOLERANCE).unwrap();
    assert_eq!(result.coverage[0].tolerated, 1);
    assert_eq!(result.differences, 3);
    assert_eq!(
        compare("test", 0, &queries, &["k".into()], 0.)
            .unwrap()
            .differences,
        4
    );
}

#[test]
fn duplicate_keys_and_incomplete_sets_are_not_comparable() {
    let a = rows(vec![(1, Blank), (1, Blank)]);
    let b = rows(vec![]);
    assert!(compare("test", 0, &[a, b.clone()], &["k".into()], 0.).is_err());
    assert!(compare("test", 0, &[b.clone(), b], &["a".into(), "b".into()], 0.).is_err());
    let nan = rows(vec![(1, Double(f64::NAN))]);
    assert!(compare("test", 0, &[nan.clone(), nan], &["k".into()], 0.).is_err());
}

#[test]
fn no_pass_for_empty_blank_rejected_or_cut_pairs() {
    let rejected = QueryResult {
        dax: "EVALUATE ...".into(),
        result_sets: vec![],
    };
    let good = rows(vec![(1, Integer(42))]);
    let blank = rows(vec![(1, Blank)]);
    let empty = rows(vec![]);
    for (a, b, cut, verdict) in [
        (&good, &good, false, Verdict::NoDifferenceFound),
        (&good, &good, true, Verdict::Inconclusive),
        (&blank, &blank, false, Verdict::Inconclusive),
        (&empty, &empty, false, Verdict::Inconclusive),
        (&rejected, &rejected, false, Verdict::Inconclusive),
        (&rejected, &good, false, Verdict::Different),
        (&good, &rejected, false, Verdict::Different),
    ] {
        let pair = compare("test", 0, &[a.clone(), b.clone()], &["k".into()], 0.).unwrap();
        let mut report = Comparison {
            verdict: Verdict::Inconclusive,
            summary: std::string::String::new(),
            columns: vec![],
            skipped: vec![],
            pairs: vec![pair],
            tolerance: 0.,
        };
        summarize(
            &mut report,
            &if cut { vec!["Row cap.".into()] } else { vec![] },
        );
        assert_eq!(report.verdict, verdict);
    }
}

const LAB: &str = "table Sales
\tcolumn K
\t\tdataType: int64
\tmeasure M = SUM(Sales[K])
\tmeasure N = [M]
\tmeasure Clock = NOW()
\tmeasure Indirect = [Clock]
\tpartition Sales = m
\t\tmode: import
table Dim
\tcolumn Area
\t\tdataType: string
table Other
\tcolumn Unrelated
\t\tdataType: string
relationship r
\tfromColumn: Sales.K
\ttoColumn: Dim.Area
";

fn model() -> LiveModel {
    let loaded = load_tmdl([("lab.tmdl", LAB)]);
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    LiveModel {
        model: loaded.model,
        unavailable: vec![],
    }
}

fn request() -> Request<'static> {
    Request {
        left: "[N]",
        candidate: Candidate::Expression("[M]"),
        columns: vec![],
        filters: vec![],
        query: None,
        tolerance: DEFAULT_TOLERANCE,
    }
}

#[test]
fn storage_mode_does_not_make_a_comparison_inconclusive() {
    for mode in [Mode::DirectLake, Mode::DirectQuery, Mode::Dual] {
        for (default, partition) in [(mode, Mode::Default), (Mode::Import, mode)] {
            let mut live = model();
            live.model.default_mode = default;
            live.model.tables[0].partitions[0].mode = partition;
            let p = plan(&live, &request()).unwrap();
            assert!(
                p.cautions.is_empty(),
                "{default:?}/{partition:?}: {:?}",
                p.cautions
            );
        }
    }
}

#[test]
fn sampling_counts_are_not_keys_and_custom_outputs_still_are() {
    let side = |count| {
        let mut q = rows(vec![(count, Integer(197))]);
        q.result_sets[0].columns[0].name = "[__n0]".into();
        q
    };
    let queries = [side(7), side(6)];
    let total = compare("test", 0, &queries, &["total".into()], 0.).unwrap();
    assert_eq!(total.differences, 0);
    let custom = compare("test", 0, &queries, &["custom".into()], 0.).unwrap();
    assert_eq!(custom.differences, 2);
}

#[test]
fn sampled_match_reports_omissions_but_three_values_can_be_exhaustive() {
    let side = |count| {
        let mut total = rows(vec![(197, Integer(count))]);
        total.result_sets[0].columns[0].name = "[value]".into();
        total.result_sets[0].columns[1].name = "[__n0]".into();
        total.result_sets.extend(rows(vec![(0, Blank)]).result_sets);
        total
            .result_sets
            .extend(rows(vec![(5, Integer(35)), (6, Integer(3)), (8, Integer(36))]).result_sets);
        total
    };
    let limits = |count| {
        let queries = [side(count), side(count)];
        let contexts = ["total", "blank T[K]", "T[K]"].map(str::to_owned);
        let pair = compare("test", 0, &queries, &contexts, 0.).unwrap();
        sample_limits(&["T[K]".into()], &pair, &queries).unwrap()
    };
    let note = limits(7).unwrap();
    assert!(note.contains("T[K]: 3/7") && note.contains("4 skipped") && note.contains("--filter"));
    assert!(limits(3).is_none());
    let mut queries = [side(3), side(3)];
    queries[1].result_sets[2].rows[2][0] = Integer(9);
    let contexts = ["total", "blank T[K]", "T[K]"].map(str::to_owned);
    let pair = compare("test", 0, &queries, &contexts, 0.).unwrap();
    assert_eq!(pair.coverage[2].matched, 2);
    assert!(
        sample_limits(&["T[K]".into()], &pair, &queries)
            .unwrap()
            .is_none()
    );
    queries[1].result_sets[0].rows[0][1] = Integer(6);
    let pair = compare("test", 0, &queries, &contexts, 0.).unwrap();
    let note = sample_limits(&["T[K]".into()], &pair, &queries)
        .unwrap()
        .unwrap();
    assert!(note.contains("3/6") && note.contains("3 skipped") && note.contains("right"));
    queries[0].result_sets.clear();
    let rejected = compare("test", 0, &queries, &contexts, 0.).unwrap();
    assert!(
        sample_limits(&["T[K]".into()], &rejected, &queries)
            .unwrap()
            .unwrap()
            .contains("first 3")
    );
}

#[test]
fn generation_follows_active_relationships_and_keeps_blank_groups() {
    let mut live = model();
    let inputs = request();
    let p = plan(&live, &inputs).unwrap();
    assert!(p.cautions.is_empty(), "{:?}", p.cautions);
    assert_eq!(p.columns.len(), 2);
    assert!(p.columns[0].contains("[Area]"));
    live.model.relationships[0].is_active = false;
    assert_eq!(plan(&live, &inputs).unwrap().columns.len(), 1);
    let (dax, contexts) = generate(&p.columns, &["Sales[K] > 1"], "[N] -- comment", true);
    assert_eq!(contexts.len(), 6);
    assert_eq!(dax.matches("TREATAS({BLANK()}").count(), 2);
    assert_eq!(dax.matches("\"__keep\"").count(), 3);
    Query::prepare(Dax::Query(&dax), &Edits::default()).unwrap();
    let explicit = Request {
        columns: vec!["Sales[K]", "Dim[Area]"],
        ..request()
    };
    assert!(plan(&live, &explicit).unwrap().columns[0].contains("[K]"));
}

#[test]
fn equiv_follows_generated_edits_but_requires_a_deployed_subject() {
    let source = LAB.replace("N = [M]", "N = [M PY]");
    let load = load_tmdl([("lab.tmdl", source.as_str())]);
    let candidate = dax_semantics::families::compose(
        load,
        "measure-families.json",
        r#"{"families":[{"name":"annual","bases":["M"],"variants":[{"suffix":"PY","expression":"${base} + 2"}]}]}"#,
    );
    let input = Request {
        candidate: Candidate::Edits(&candidate),
        ..request()
    };
    let live = model();
    let p = plan(&live, &input).unwrap();
    assert_eq!(p.edits.definition_count(), 2);
    assert_eq!(p.subjects.len(), 1);
    assert!(p.skipped.iter().any(|s| s.contains("[M PY]")));
    let direct = Request {
        left: "[M PY]",
        ..input
    };
    assert!(plan(&live, &direct).is_err());

    let deployed = source.replace("measure N", "measure 'M PY' = [M] + 1\n\tmeasure N");
    let live = LiveModel {
        model: load_tmdl([("lab.tmdl", deployed.as_str())]).model,
        unavailable: vec![],
    };
    let p = plan(&live, &direct).unwrap();
    assert_eq!(p.subjects.len(), 2);
    assert!(p.subjects[0].0.ends_with("[M PY]"));
    assert!(p.subjects[1].0.ends_with("[N]"));
}

#[test]
fn edits_cannot_change_the_comparison_context() {
    let live = model();
    let edited = LAB.replace("SUM(Sales[K])", "0");
    let folder = load_tmdl([("lab.tmdl", edited.as_str())]);
    let mut input = Request {
        left: "[M]",
        candidate: Candidate::Edits(&folder),
        filters: vec!["FILTER(Sales, [N] > 0)"],
        ..request()
    };
    assert!(plan(&live, &input).is_err());
    input.filters = vec!["Sales[K] > 0"];
    assert!(plan(&live, &input).is_ok());
    input.query =
        Some("EVALUATE CALCULATETABLE(ROW(\"value\", [__equiv]), FILTER(Sales, [N] > 0))");
    assert!(plan(&live, &input).is_err());
}

#[test]
fn debug_sampling_checks_the_subject_not_its_callers() {
    let base = LAB.replace("N = [M]", "N = [M] + RAND()");
    let edited = base.replace("SUM(Sales[K])", "0");
    let folder = load_tmdl([("lab.tmdl", edited.as_str())]);
    let live = LiveModel {
        model: load_tmdl([("lab.tmdl", base.as_str())]).model,
        unavailable: vec![],
    };
    let input = Request {
        left: "[M]",
        candidate: Candidate::Edits(&folder),
        ..request()
    };
    assert!(plan(&live, &input).is_err());
    debug_pair(&live, &input).unwrap();
}

#[test]
fn edits_compare_all_affected_deployed_measures_not_just_the_leaf() {
    let live = model();
    let edited = LAB.replace("SUM(Sales[K])", "SUMX(Sales,Sales[K])");
    let folder = load_tmdl([("lab.tmdl", edited.as_str())]);
    let input = Request {
        left: "[M]",
        candidate: Candidate::Edits(&folder),
        ..request()
    };
    let p = plan(&live, &input).unwrap();
    assert_eq!(p.subjects.len(), 2);
    assert!(p.subjects[0].0.ends_with("[M]"));
    assert!(p.subjects[1].0.ends_with("[N]"));
    let bad = Request {
        left: "[M] + [private]",
        ..input
    };
    let message = plan(&live, &bad).err().unwrap();
    assert!(message.contains("left") && message.contains("[Measure]"));
    assert!(!message.contains("private"));
    assert!(
        plan(
            &live,
            &Request {
                left: "[Clock]",
                ..bad
            }
        )
        .is_err()
    );
}

#[test]
fn replay_requires_known_volatility_and_preserved_context() {
    let live = model();
    for (left, expected) in [
        (
            "COUNTROWS(FILTER(Sales, RELATED(Dim[Area])=\"East\"))",
            None,
        ),
        ("COUNTROWS(CALENDAR(DATE(2024,1,1),DATE(2024,1,2)))", None),
        ("CALCULATE([M], ALLSELECTED(Sales[K]))", Some("query shape")),
        ("COUNTROWS(INDEX(1,ORDERBY(Sales[K])))", Some("query shape")),
        ("USERCULTURE()", Some("session")),
        ("COUNTROWS(INFO.TABLES())", Some("Unverified volatility")),
    ] {
        let p = plan(&live, &Request { left, ..request() }).unwrap();
        match expected {
            None => assert!(p.cautions.is_empty(), "{left}: {:?}", p.cautions),
            Some(reason) => assert!(
                p.cautions.iter().any(|s| s.contains(reason)),
                "{left}: {:?}",
                p.cautions
            ),
        }
    }
}

#[test]
fn volatile_dependencies_and_selection_sensitive_contexts_fail_closed() {
    let mut live = model();
    for left in ["[Indirect]", "RAND()", "SELECTEDMEASURE()"] {
        assert!(
            plan(&live, &Request { left, ..request() }).is_err(),
            "{left}"
        );
    }
    live.model.tables[0].calculation_group = Some(Default::default());
    assert!(plan(&live, &request()).is_err());
}

#[test]
fn custom_query_substitution_uses_a_real_reference_only() {
    let visual = "DEFINE VAR __f = TREATAS({1}, Sales[K]) EVALUATE SUMMARIZECOLUMNS(Sales[K], __f, \"value\", [__equiv])";
    assert!(
        substitute(visual, "[N]")
            .unwrap()
            .contains("__f, \"value\", (\n[N]\n)")
    );
    let text = "EVALUATE ROW(\"value\", [__equiv]) -- [__equiv]";
    assert_eq!(
        substitute(text, "[N]").unwrap(),
        "EVALUATE ROW(\"value\", (\n[N]\n)) -- [__equiv]"
    );
    for invalid in [
        "EVALUATE ROW(\"value\", \"[__equiv]\")",
        "EVALUATE { [__equiv], [__equiv] }",
        "DEFINE MEASURE T[M] = 0 EVALUATE { [__equiv] }",
    ] {
        let message = substitute(invalid, "1").unwrap_err();
        assert!(message.contains(r#"query like EVALUATE ROW("value", [__equiv])"#));
        assert!(!message.contains(invalid));
    }
}
