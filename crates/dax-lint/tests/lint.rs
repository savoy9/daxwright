use dax_contract::{Diagnostic, Outcome, Severity, Source};
use dax_lint::Rules;
use dax_model::load_tmdl;
use dax_semantics::{Input, check};
use std::path::Path;

const MODEL: &str = "table Sales\n\tcolumn K\n\tcolumn Amount\n\tmeasure Revenue = SUM(Sales[Amount])\ntable Año\n\tcolumn K\n";

fn run(model: &str, input: Input<'_>, yaml: &str) -> Vec<Diagnostic> {
    let load = load_tmdl([("model.tmdl", model)]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let result = Rules::parse(yaml)
        .unwrap()
        .lint(&load, input, Path::new(""));
    assert!(
        !matches!(result.outcome, Outcome::Degraded { .. }),
        "{result:?}"
    );
    result.diagnostics
}

fn codes(dax: &str) -> Vec<String> {
    run(MODEL, Input::Expression(dax), "rules: {}")
        .into_iter()
        .map(|d| d.code)
        .collect()
}

#[test]
fn bpa_counterexamples_are_syntactic() {
    assert!(codes("[Revenue] / 2 + [Revenue] / (-2.5)").is_empty());
    assert_eq!(codes("VAR n = [Revenue] RETURN 100 / n"), ["divide"]);
    assert_eq!(codes("100 / 0"), ["divide"]);
    assert_eq!(
        codes("/* IFERROR([Revenue], 0) */ isError ( [Revenue] )"),
        ["iserror"]
    );
    assert_eq!(
        codes("IFERROR(EVALUATEANDLOG([Revenue]), 0)"),
        ["iferror", "evaluateandlog"]
    );
    assert!(codes("INTERSECT(Sales, Sales)").is_empty());
    assert_eq!(
        codes("CALCULATE(MAX(1, 2), Sales[K] = 1, FILTER('Año', 'Año'[K] > 0))"),
        ["filter-table"]
    );
    assert!(
        codes("CALCULATE(1, FILTER(Sales, [Revenue] > 0), FILTER(ALL(Sales[K]), Sales[K] > 0))")
            .is_empty()
    );
    assert!(codes("CALCULATE([Revenue], FILTER(ALL(Sales), Sales[K] = 1))").is_empty());
    assert!(codes("CALCULATE(COUNTROWS('Año'), FILTER(Sales, Sales[K] = 1))").is_empty());
    assert!(codes("CALCULATETABLE('Año', FILTER(Sales, Sales[K] = 1))").is_empty());
}

#[test]
fn obvious_nonzero_bounds_and_guards_are_not_division_warnings() {
    for dax in [
        "VAR n=60 RETURN 1/n",
        "VAR n=IF([Revenue], 6, 2) RETURN 1/n",
        "1 / SWITCH([Revenue], 0, 6, 1, 2, 3)",
        "1 / MAX([Revenue], 1)",
        "IF([Revenue] <> 0, 100 / [Revenue])",
        "IF([Revenue] = 0, 1, 100 / [Revenue])",
        "VAR n=[Revenue] RETURN IF(n>0, ROUND(100/n, 2))",
        "VAR n=[Revenue] RETURN IF(n>0, CALCULATE(100/n, Sales[K]=0))",
    ] {
        assert!(codes(dax).is_empty(), "{dax}");
    }
    assert_eq!(codes("IF([Revenue] > 0, 1, 100/[Revenue])"), ["divide"]);
    assert_eq!(codes("VAR n=0 RETURN 1/n"), ["divide"]);
    assert_eq!(codes("1 / SWITCH([Revenue], 0, 6, 1, 2)"), ["divide"]);
    assert_eq!(codes("100 / SWITCH([Revenue], 1, , 2, 1)"), ["divide"]);
    for inner in [
        "CALCULATE(100 / [Revenue], Sales[K] = 0)",
        "SUMX(Sales, 100 / [Revenue])",
    ] {
        assert_eq!(codes(&format!("IF([Revenue] <> 0, {inner})")), ["divide"]);
    }
    assert_eq!(
        run(MODEL, Input::Expression("1/2"), "rules: {divide: always}")[0].code,
        "divide"
    );
}

#[test]
fn skip_literal_placeholders_and_generated_date_columns_not_user_tables() {
    let model = "table Dates\n\tcolumn D\n\tcolumn Year = YEAR([D])\n\tannotation __PBI_LocalDateTable = true\n\
        table Sales\n\tcolumn D\n\tcolumn Year = YEAR([D])\n\tmeasure A = 0\n\tmeasure B = 0\n";
    let findings = run(model, Input::Model, "rules: {}");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].fix.as_ref().unwrap().replacement, "Sales[D]");
}

#[test]
fn local_bindings_and_independent_deletions() {
    let dax = "VAR x = [Revenue] VAR y = 1 RETURN CALCULATE((x), Sales[K] = 1)";
    let findings = run(MODEL, Input::Expression(dax), "rules: {}");
    assert_eq!(findings.len(), 2);
    let d = &findings[0];
    assert_eq!(d.code, "unused-variable");
    assert_eq!(
        &dax[d.span.start as usize..d.span.end as usize],
        "VAR y = 1"
    );
    assert_eq!(d.fix.as_ref().unwrap().replacement, "");
    assert_eq!(findings[1].code, "calculate-variable");
    assert!(findings[1].fix.is_none());
    assert!(codes("VAR x=1 RETURN CALCULATE(x + [Revenue])").is_empty());
    assert_eq!(
        codes("VAR x=1 RETURN (VAR x=2 RETURN x)"),
        ["unused-variable"]
    );
    assert!(codes("SUMX(ADDCOLUMNS(Sales, \"Total\", 1), [Total])").is_empty());
}

#[test]
fn lookup_search_and_values_use_their_own_tables_in_every_context() {
    let model = "table Access\n\tcolumn Region\n\tcolumn User\n\tcolumn Code\n\
        table Customer\n\tcolumn Region\n\tcolumn User\n\tcolumn Code\n\tcolumn Owner\n\
        \tcolumn Calc = LOOKUPVALUE(Access[Region], [User], [Owner], [Code], [Code])\n\
        \tmeasure M = LOOKUPVALUE(Access[Region], [User], 1, [Code], 2)\n\
        role Reader\n\tmodelPermission: read\n\ttablePermission Customer = [Region] = LOOKUPVALUE(Access[Region], [User], [Owner])\n";
    let load = load_tmdl([("model.tmdl", model)]);
    assert!(check(&load, Input::Model).diagnostics.is_empty());
    let fixes = |input| {
        run(model, input, "rules: {}")
            .into_iter()
            .map(|d| {
                assert_eq!(d.code, "unqualified-column");
                d.fix.unwrap().replacement
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        fixes(Input::Model),
        [
            "Access[User]",
            "Access[Code]",
            "Access[User]",
            "Customer[Owner]",
            "Access[Code]",
            "Customer[Code]",
            "Customer[Region]",
            "Access[User]",
            "Customer[Owner]",
        ]
    );
    assert_eq!(
        fixes(Input::Query(
            "EVALUATE {LOOKUPVALUE(Access[Region], [User], 1)}"
        )),
        ["Access[User]"]
    );
}

#[test]
fn qualification_round_trips_a_quoted_property() {
    let mut model =
        "table 'A\"B'\n\tcolumn Amount\n\tmeasure M\n\t\texpression: \"SUM([Amount])\"\n"
            .to_owned();
    let finding = run(&model, Input::Model, "rules: {}").remove(0);
    model.replace_range(
        finding.span.start as usize..finding.span.end as usize,
        &finding.fix.unwrap().replacement,
    );
    let load = load_tmdl([("model.tmdl", model.as_str())]);
    assert!(check(&load, Input::Model).diagnostics.is_empty());
    assert_eq!(
        load.model.tables[0].measures[0]
            .expression
            .as_ref()
            .unwrap()
            .text(),
        "SUM('A\"B'[Amount])"
    );
}

#[test]
fn qualification_preserves_targets_and_maps_utf8_tmdl_offsets() {
    let model = format!(
        "{MODEL}\tcolumn Revenue\n\tcolumn Calc = Sales[Revenue]\n\tmeasure Test = Sales[Revenue] + SUMX('Año', [K])\n"
    );
    let ds = run(&model, Input::Model, "rules: {}");
    assert_eq!(ds.len(), 2, "{ds:?}");
    for (d, (old, new)) in ds
        .iter()
        .zip([("Sales[Revenue]", "[Revenue]"), ("[K]", "'Año'[K]")])
    {
        assert_eq!(&model[d.span.start as usize..d.span.end as usize], old);
        assert_eq!(d.fix.as_ref().unwrap().replacement, new);
    }
    let config = format!(
        "rules:\n  qualified-measure:\n    ignore: [{{file: model.tmdl, start: {}}}]",
        ds[0].span.start
    );
    let kept = run(&model, Input::Model, &config);
    assert_eq!(kept, ds[1..]);
}

#[test]
fn duplicates_keep_literal_values_and_relationships_use_either_order() {
    let model = "table Sales\n\tcolumn K\n\t\tdataType: int64\n\tcolumn Other\n\
        \tmeasure A = 1 + 2\n\tmeasure B = 1+2 // copy\n\tmeasure C = 1+3\n\
        \tmeasure Active = CALCULATE([A], USERELATIONSHIP(Items[K], Sales[K]))\n\
        table Items\n\tcolumn K\n\t\tdataType: string\n\
        relationship a\n\tisActive: false\n\tfromColumn: Sales.K\n\ttoColumn: Items.K\n\
        relationship b\n\tisActive: false\n\tfromColumn: Sales.Other\n\ttoColumn: Items.K\n\
        role Reader\n\tmodelPermission: read\n\ttablePermission Items = Items[K] = \"x\"\n";
    let ds = run(model, Input::Model, "rules: {}");
    assert_eq!(
        ds.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        [
            "duplicate-measure",
            "userelationship-rls",
            "relationship-type",
            "inactive-relationship"
        ]
    );
    assert!(
        ds.iter()
            .all(|d| d.fix.is_none() && matches!(d.span.source, Source::Tmdl { .. }))
    );
    assert_eq!(
        ds[3].span.start as usize,
        model.find("b\n\tisActive").unwrap()
    );
}

#[test]
fn sparse_settings_and_custom_patterns_test_the_merged_rule() {
    let config = r#"rules:
  iferror: off
  evaluateandlog:
    message: Debug only.
  comments: todo
  use-summarizecolumns:
    severity: error
    pattern: ADDCOLUMNS(SUMMARIZE($...), $...)
    message: Use SUMMARIZECOLUMNS.
    bad: ADDCOLUMNS(SUMMARIZE(Sales, Sales[K]), "Sales", [Revenue])
    good: SUMMARIZECOLUMNS(Sales[K], "Sales", [Revenue])
  repeated:
    severity: info
    message: Repeated.
    pattern: IF($condition, $x, $x)
    bad: IF(1, [M]+1, [m] + 1)
    good: IF(1, "a", "A")
"#;
    let ds = run(
        MODEL,
        Input::Expression(
            "/* TODO */ IFERROR(EVALUATEANDLOG(COUNTROWS(AddColumns(/*x*/ SUMMARIZE(Sales), \"v\", 1))), 0)",
        ),
        config,
    );
    assert_eq!(ds.len(), 3);
    assert_eq!(ds[0].code, "comments");
    assert_eq!(ds[1].message, "Debug only.");
    assert_eq!(ds[1].severity, Severity::Warning);
    assert_eq!(ds[2].code, "use-summarizecolumns");
    assert!(ds[2].fix.is_none());
    assert_eq!(ds[2].severity, Severity::Error);
    let starter = Rules::parse(&Rules::starter()).unwrap();
    Rules::parse(&Rules::starter().replace("  # ", "  ")).unwrap();
    let full = starter.definition("evaluateandlog").unwrap();
    assert!(full.contains("pattern:") && full.contains("bad:"));
    Rules::parse(&full).unwrap();
}

#[test]
fn reject_invalid_settings_even_for_disabled_rules() {
    for (change, problem) in [
        ("iferr: off", "unknown rule"),
        ("unused-variable: {pattern: x}", "unsupported"),
        ("divide: sometimes", "invalid option"),
        ("iferror: {severity: red}", "invalid severity"),
        (
            "iferror: {severity: off, good: 'IFERROR(1, 2)'}",
            "good example",
        ),
        ("iferror: {bad: '1'}", "bad example"),
        ("iferror: {pattern: 'F($..., $...)'}", "one $..."),
        ("iferror: {typo: true}", "unsupported"),
        ("iferror: off\n  iferror: warning", "duplicate"),
    ] {
        let err = Rules::parse(&format!("rules:\n  {change}")).err().unwrap();
        assert!(err.contains(problem), "{change}: {err}");
    }
}
