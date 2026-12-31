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
fn size_rules_rank_dated_evidence_and_never_guess_missing_counts() {
    let mut load = load_tmdl([("model.tmdl", MODEL)]);
    let rules =
        Rules::parse("rules: {large-table-iterator: 0, high-cardinality-iterator: 10}").unwrap();
    let dax = "SUMX(VALUES(Sales[K]), [Revenue]) + SUMX(Sales, Sales[Amount]) + SUMX('Año', 1) + SUMX(DISTINCT(Sales[Amount]), [Revenue])";
    let lint = |load: &dax_model::Load| rules.lint(load, Input::Expression(dax), Path::new(""));
    let no_stats = lint(&load);
    assert_eq!(no_stats.outcome.exit_code(), 0);
    assert_eq!(no_stats.diagnostics.len(), 2);
    assert!(
        no_stats
            .diagnostics
            .iter()
            .all(|d| d.severity == Severity::Info && d.code == "missing-statistics")
    );
    assert!(no_stats.diagnostics.iter().any(|d| {
        d.message.contains("large-table-iterator was not evaluated")
            && d.message.contains("first: Sales")
    }));
    assert!(no_stats.diagnostics.iter().any(|d| {
        d.message
            .contains("high-cardinality-iterator was not evaluated")
            && d.message.contains("VALUES(Sales[K])")
    }));
    let metadata = r#"{"ExtractionDate":"2026-01-02","Tables":[
        {"TableName":"Sales","RowsCount":100,"Columns":[
          {"ColumnName":"K","ColumnCardinality":11},{"ColumnName":"Amount","ColumnCardinality":10}]},
        {"TableName":"Año","RowsCount":0}]}"#;
    let export = |json| {
        dax_model::vpax::load(None, Some(json))
            .unwrap()
            .model
            .vpax
            .unwrap()
    };
    load.model.attach_stats(export(metadata));
    let known = lint(&load);
    assert_eq!(known.outcome.exit_code(), 0, "{known:?}");
    let [large, distinct] = known.diagnostics.as_slice() else {
        panic!("{known:?}")
    };
    assert_eq!(large.code, "large-table-iterator");
    assert!(large.message.contains("100 rows"));
    assert_eq!(distinct.code, "high-cardinality-iterator");
    assert!(distinct.message.contains("11 distinct values"));
    assert!(
        known
            .diagnostics
            .iter()
            .all(|d| d.message.contains("2026-01-02") && d.fix.is_none())
    );

    let changed = metadata
        .replace("Año", "Other")
        .replace("Amount", "Renamed");
    load.model.attach_stats(export(&changed));
    let partial = lint(&load);
    assert_eq!(partial.outcome.exit_code(), 0);
    assert_eq!(partial.diagnostics.len(), 4);
    assert_eq!(&partial.diagnostics[..2], known.diagnostics.as_slice());
    assert!(
        partial.diagnostics[2..]
            .iter()
            .any(|d| d.message.contains("Año"))
    );
    assert!(
        partial.diagnostics[2..]
            .iter()
            .any(|d| d.message.contains("Sales[Amount]"))
    );
    assert!(
        !load
            .model
            .vpax
            .as_ref()
            .unwrap()
            .tables
            .contains_key("Other")
    );
    assert!(
        !load.model.vpax.as_ref().unwrap().tables["Sales"]
            .columns
            .contains_key("Renamed")
    );
    let ds = rules.lint(
        &load,
        Input::Expression("SUMX(CALCULATETABLE(Sales, Sales[K] = 2), 1)"),
        Path::new(""),
    );
    assert!(ds.diagnostics.is_empty(), "{ds:?}");
}

#[test]
fn undated_stats_do_not_hide_an_error_or_mark_an_unchecked_ignore_unused() {
    let mut load = load_tmdl([("model.tmdl", MODEL)]);
    let config = "rules:\n  large-table-iterator: {severity: error, limit: 2}\n  high-cardinality-iterator:\n    limit: 0\n    ignore:\n      - object: {kind: measure, table: Sales, name: Revenue}";
    let rules = Rules::parse(config).unwrap();
    let stats = dax_model::vpax::load(
        None,
        Some(r#"{"Tables":[{"TableName":"Sales","RowsCount":3}]}"#),
    )
    .unwrap();
    load.model.attach_stats(stats.model.vpax.unwrap());
    let result = rules.lint(
        &load,
        Input::Query("EVALUATE TOPN(1, Sales, Sales[K]) ORDER BY Sales[K]"),
        Path::new(""),
    );
    assert_eq!(result.outcome.exit_code(), 2);
    assert_eq!(result.diagnostics.len(), 2);
    assert!(result.diagnostics[0].message.contains("date unknown"));
    assert!(
        result.diagnostics[1]
            .message
            .contains("high-cardinality-iterator was not evaluated")
    );
    let result = rules.lint(&load, Input::Model, Path::new(""));
    assert_eq!(result.outcome.exit_code(), 0);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].code, "missing-statistics");
}

#[test]
fn count_the_rows_of_values_without_dropping_the_unknown_member() {
    let model =
        "table Items\n\tcolumn Color\n\tmeasure Colors = sumx ( VALUES( Items[Color] ), 1 )\n";
    let ds = run(model, Input::Model, "rules: {}");
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "sumx-values");
    assert!(ds[0].message.contains("COUNTROWS(VALUES("));
    assert!(ds[0].message.contains("unmatched keys"));
    assert!(ds[0].fix.is_none());
    assert!(run(model, Input::Model, "rules: {sumx-values: off}").is_empty());
    for dax in [
        "SUMX(VALUES(Sales[K]), [Revenue])",
        "SUMX(DISTINCT(Sales[K]), 1)",
        "COUNTROWS(VALUES(Sales[K]))",
    ] {
        assert!(!codes(dax).iter().any(|c| c == "sumx-values"), "{dax}");
    }
}

const DATES: &str = "table Days\n\tcolumn Stamp\n\t\tdataType: dateTime\n\
    \tcolumn SeqMonth\n\t\tdataType: int64\n\tcolumn SeqWeek\n\t\tdataType: int64\n\
    \tcolumn SeqDay\n\t\tdataType: int64\n\tmeasure Amount = SUM(Days[SeqDay])\n\
    \tcalendar Seasons\n\t\tcalendarColumnGroup = date\n\t\t\tprimaryColumn: Stamp\n";
const TIME: &str = "rules: {manual-time-intelligence: error}";

#[test]
fn flag_calendar_shortcuts_at_the_expression_without_a_fix() {
    for dax in [
        "Days[Stamp] - 365",
        "VAR lastStamp = MAX(Days[Stamp]) RETURN lastStamp + 366",
        "TODAY() - 90",
        "30 + SELECTEDVALUE(Days[Stamp])",
        "dt\"2025-02-28\" - 365",
        "MOD(YEAR(Days[Stamp]), 4) = 0",
        "IF(MOD(YEAR(TODAY()), 4) > 0, 365, 366)",
        "MONTH(Days[Stamp]) = 2 && DAY(Days[Stamp]) == 29",
        "AND(28 = DAY(TODAY()), 2 = MONTH(TODAY()))",
        "Days[Stamp] = DATE(YEAR(TODAY()), 2, 28)",
        "Days[Stamp] = DATE(YEAR(TODAY()) - 1, 2, 29)",
        "VAR x = TODAY() RETURN DATE(YEAR(x)-1, MONTH(x), DAY(x))",
        "DATE(YEAR(Days[Stamp]), MONTH(Days[Stamp])+1, DAY(Days[Stamp]))",
    ] {
        let ds = run(DATES, Input::Expression(dax), TIME);
        assert_eq!(ds.len(), 1, "{dax}: {ds:?}");
        assert_eq!(ds[0].code, "manual-time-intelligence", "{dax}");
        assert_eq!(ds[0].severity, Severity::Error);
        assert!(ds[0].fix.is_none());
    }
}

#[test]
fn leave_calendar_functions_sequences_windows_and_builders_alone() {
    for dax in [
        "[Amount] - 365",
        "EDATE(TODAY(), -12)",
        "DATEADD(Days[Stamp], -1, YEAR)",
        "SAMEPERIODLASTYEAR(Seasons)",
        "CALCULATE([Amount], SAMEPERIODLASTYEAR(Days[Stamp]), Days[Stamp] == dt\"2024-02-29\")",
        "CALCULATE([Amount], Days[Stamp] = DATE(2024, 2, 29))",
        "CALCULATE([Amount], Days[Stamp] = DATE(2020 + 4, 2, 29))",
        "dt\"2024-01-01\" + 29",
        "CALCULATE([Amount], Days[SeqMonth] = MAX(Days[SeqMonth]) - 12)",
        "MAX(Days[SeqWeek]) - 52",
        "MAX(Days[SeqDay]) - 365",
        "TODAY() - 7",
        "TODAY() + 28",
        "TODAY() - 91",
        "TODAY() - 364",
        "DATESINPERIOD(Days[Stamp], TODAY(), -90, DAY)",
        "VAR cutoff = TODAY() - 30 RETURN DATESBETWEEN(Days[Stamp], cutoff + 1, TODAY())",
        "FILTER(ALL(Days[Stamp]), Days[Stamp] >= TODAY()-90)",
        "CALENDAR(TODAY()-365, TODAY())",
        "ADDCOLUMNS(CALENDARAUTO(), \"Leap\", MOD(YEAR([Date]), 4))",
        "MOD(Days[SeqDay], 4)",
        "MOD(YEAR(TODAY()), 10)",
        "MONTH(TODAY()) = 2 && DAY(Days[Stamp]) = 29",
        "DAY(TODAY()) = 28",
        "DATE(YEAR(TODAY()), MONTH(TODAY()), DAY(TODAY()))",
        "DATE(YEAR(TODAY())-1, MONTH(TODAY()), 1)",
        "DATE(YEAR(TODAY())-1, MONTH(TODAY()), DAY(Days[Stamp]))",
    ] {
        assert!(
            !run(DATES, Input::Expression(dax), TIME)
                .iter()
                .any(|d| d.code == "manual-time-intelligence"),
            "{dax}"
        );
    }
    let builder = "table Days\n\tpartition Days = calculated\n\t\tsource = ADDCOLUMNS(CALENDAR(TODAY()-365,TODAY()), \"Leap\", MOD(YEAR([Date]),4))\n";
    assert!(run(builder, Input::Model, TIME).is_empty());
}

#[test]
fn query_measure_can_supply_a_window_boundary() {
    let query = "DEFINE MEASURE Days[Cutoff] = TODAY()-30 EVALUATE DATESBETWEEN(Days[Stamp], [Cutoff], TODAY())";
    assert!(run(DATES, Input::Query(query), TIME).is_empty());
}

#[test]
fn follow_only_the_day_argument_of_a_model_function() {
    let model = format!(
        "{DATES}function 'Local.Shift' = (n, stamp, unused) => VAR delta = n RETURN stamp + delta\n\
        function 'Local.Back' = (n) => MAX(Days[Stamp]) - n\n\
        function 'Local.Window' = (n) => DATESBETWEEN(Days[Stamp], TODAY()-n, TODAY())\n"
    );
    for (dax, hit) in [
        ("Local.Shift(-365, TODAY(), 0)", true),
        ("Local.Shift(7, TODAY(), 365)", false),
        ("Local.Shift(365, [Amount], 0)", false),
        ("Local.Back(90)", true),
        ("Local.Window(30)", false),
        ("VAR n = 365 RETURN Local.Back(n)", true),
        ("DATESBETWEEN(Days[Stamp], Local.Back(30), TODAY())", false),
    ] {
        let ds = run(&model, Input::Expression(dax), TIME);
        assert_eq!(ds.len(), usize::from(hit), "{dax}: {ds:?}");
        if hit {
            let span = &ds[0].span;
            assert!(dax[span.start as usize..span.end as usize].starts_with("Local."));
        }
    }
    let text = format!("{model}table Home\n\tmeasure Prior = Local.Back(365)\n");
    for config in [
        "rules: {manual-time-intelligence: off}",
        "rules: {manual-time-intelligence: {severity: warning, ignore: [{object: {kind: measure, table: Home, name: Prior}}]}}",
    ] {
        assert!(run(&text, Input::Model, config).is_empty());
    }
}

#[test]
fn ignore_matches_the_reported_object_per_rule_even_after_edits() {
    let settings = "rules:
  divide:
    severity: error
    ignore:
      - {object: {kind: measure, table: T, name: Ratio}}
      - {object: {kind: column, table: T, name: C}}
      - {object: {kind: function, name: Local.Ratio}}
      - {object: {kind: measure, table: Other, name: Ratio}}
      - {file: model.tmdl, start: 12345}";
    let text = "table T\n\tmeasure Ratio = IFERROR(1/0, 2/0)\n\tcolumn C = 3/0\n\
        function 'Local.Ratio' = () => 4/0\n";
    for model in [text.to_owned(), format!("table Earlier\n{text}")] {
        let ds = run(&model, Input::Model, settings);
        assert_eq!(
            ds.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
            ["iferror", "unused-ignore", "unused-ignore"],
            "{ds:?}"
        );
        assert!(ds[1].message.contains("Other[Ratio]") && ds[2].message.contains("12345"));
        assert_eq!(ds[1].severity, Severity::Warning);
    }
    assert_eq!(
        run(text, Input::Model, "rules: {}")
            .iter()
            .find(|d| d.code == "divide")
            .unwrap()
            .severity,
        Severity::Info
    );
    assert!(
        Rules::parse(
            "rules: {divide: {ignore: [{file: a, start: 1, object: {kind: table, name: T}}]}}"
        )
        .is_err()
    );
}

#[test]
fn security_warnings_distinguish_direct_and_propagated_roles() {
    let model = "table Facts\n\tcolumn K\n\
        table Dim\n\tcolumn K\n\
        table Home\n\tcolumn K\n\tmeasure M = CALCULATE(1, USERELATIONSHIP(Dim[K], Facts[K]))\n\
        relationship a\n\tisActive: false\n\tfromColumn: Facts.K\n\ttoColumn: Dim.K\n\
        role Direct\n\ttablePermission Dim = Dim[K] = 1\n\
        role Indirect\n\ttablePermission Home = Home[K] = 1\n";
    let connected = format!("{model}relationship b\n\tfromColumn: Dim.K\n\ttoColumn: Home.K\n");
    for (text, yaml, home) in [
        (model, "rules: {}", false),
        (&connected, "rules: {}", true),
        (&connected, "rules: {userelationship-rls: endpoints}", false),
    ] {
        let ds = run(text, Input::Model, yaml);
        assert_eq!(ds.len(), 1, "{ds:?}");
        let message = &ds[0].message;
        assert!(message.contains("'Direct' filters endpoint 'Dim'"));
        assert_eq!(
            message.contains("'Indirect' filters home table 'Home'"),
            home
        );
    }
    let query = run(
        &connected,
        Input::Query("EVALUATE { CALCULATE(1, USERELATIONSHIP(Dim[K], Facts[K])) }"),
        "rules: {}",
    );
    assert!(query[0].message.contains("'Indirect' filters table 'Home'"));
    let reverse = connected.replace(
        "fromColumn: Dim.K\n\ttoColumn: Home.K",
        "fromColumn: Home.K\n\ttoColumn: Dim.K",
    );
    assert!(
        !run(&reverse, Input::Model, "rules: {}")[0]
            .message
            .contains("'Indirect'")
    );
}

#[test]
fn partial_runs_only_warn_for_covered_ignores() {
    let rules = Rules::parse(
        "rules:
  divide:
    ignore:
      - object: {kind: measure, table: T, name: M}
      - {file: a.dax, start: 9}
      - {file: b.dax, start: 9}
      - {file: T.tmdl, start: 9}",
    )
    .unwrap();
    let load = load_tmdl([("T.tmdl", "table T\n\tmeasure M = 1/0\n")]);
    let folder = Path::new("");
    let inline = rules.lint(
        &load,
        Input::Query("DEFINE MEASURE T[M] = 1/0 EVALUATE {[M]}"),
        folder,
    );
    assert_eq!(inline.diagnostics.len(), 1, "{inline:?}");
    assert_eq!(inline.diagnostics[0].code, "shadowed-measure");
    let model = rules.lint(&load, Input::Model, folder);
    assert_eq!(model.diagnostics.len(), 1);
    assert!(model.diagnostics[0].message.contains("T.tmdl"));
    let query = rules.lint_files(&load, &[("a.dax".into(), "EVALUATE {1}".into())], folder);
    assert_eq!(query.diagnostics.len(), 1);
    assert!(query.diagnostics[0].message.contains("a.dax"));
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
fn batch_verification_rejects_an_equally_valid_reference_to_another_column() {
    let text = "table A\n\tcolumn Qty\n\tcolumn Calc = [Qty]\ntable B\n\tcolumn Qty\n";
    let files = [("model.tmdl".into(), text.into())];
    let findings = run(text, Input::Model, "rules: {}");
    let mut plan = dax_lint::fix::Plan::new(&files, &findings, None).unwrap();
    let before = load_tmdl([("model.tmdl", text)]);
    let wrong = plan.changed["model.tmdl"].replace("A[Qty]", "B[Qty]");
    let after = load_tmdl([("model.tmdl", wrong.as_str())]);
    assert!(!after.has_errors());
    assert!(
        !plan
            .verify_model(&files, &before.model, &after.model)
            .unwrap()
    );
    assert_eq!(plan.skipped.len(), 1);
    assert!(plan.changed.is_empty());
}

#[test]
fn lookup_relationships_require_the_right_direction_and_row() {
    let model = "table Items\n\tcolumn K\n\tcolumn Label\n\tpartition Items = m\n\t\tmode: import\n\
        table Sales\n\tcolumn K\n\tcolumn Other\n\tpartition Sales = m\n\t\tmode: import\n\
        \tcolumn Label = LOOKUPVALUE(Items[Label], [K], [K])\n\
        relationship r\n\tfromColumn: Sales.K\n\ttoColumn: Items.K\n";
    let findings = |model: &str, input| {
        run(model, input, "rules: {unqualified-column: off}")
            .into_iter()
            .filter(|d| d.code.starts_with("lookupvalue-"))
            .map(|d| {
                assert!(d.fix.is_none());
                d.code
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(findings(model, Input::Model), ["lookupvalue-related"]);
    assert_eq!(
        findings(
            model,
            Input::Expression("SUMX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[K]))")
        ),
        ["lookupvalue-related"]
    );
    assert_eq!(
        findings(
            model,
            Input::Expression("RANKX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[K]), 1)")
        ),
        ["lookupvalue-related"]
    );
    let override_model = format!(
        "{model}relationship other\n\tfromColumn: Sales.Other\n\ttoColumn: Items.K\n\tisActive: false\n"
    );
    assert!(findings(&override_model, Input::Expression(
        "CALCULATE(SUMX(Sales, LOOKUPVALUE(Items[Label], Items[K], Sales[K])), USERELATIONSHIP(Sales[Other], Items[K]))"
    )).is_empty());
    for expr in [
        "RANKX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[K]))",
        "RANKX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[K]), , DESC)",
        "LOOKUPVALUE(Items[Label], Items[K], Sales[K])",
        "SUMX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[Other]))",
        "SUMX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[K], 0))",
        "SUMX(Sales, LOOKUPVALUE(Items[K], Items[K], Sales[K], Items[Label], 1))",
    ] {
        assert!(
            findings(model, Input::Expression(expr)).is_empty(),
            "{expr}"
        );
    }
    let fixed = || Input::Expression("LOOKUPVALUE(Items[Label], [K], 17)");
    let both = format!("{model}\tcrossFilteringBehavior: bothDirections\n");
    assert_eq!(findings(&both, fixed()), ["lookupvalue-filter"]);
    assert_eq!(findings(&both, Input::Model), ["lookupvalue-related"]);
    let extra = both.replace(
        "Items[Label], [K], [K]",
        "Items[Label], Items[Label], Sales[Other], Items[K], Sales[K]",
    );
    assert!(findings(&extra, Input::Model).is_empty());
    let same = extra.replace(
        "table Items\n",
        "table Items\n\tcolumn Reference = LOOKUPVALUE(Items[Label], Items[K], 17)\n",
    );
    assert!(findings(&same, Input::Model).is_empty());
    let other = both.replace("Items[Label], [K], [K]", "Items[Label], Items[K], 17");
    assert_eq!(findings(&other, Input::Model), ["lookupvalue-filter"]);
    assert!(
        findings(
            &both,
            Input::Expression(
                "CALCULATE(LOOKUPVALUE(Items[Label], [K], 17), ALLCROSSFILTERED(Items))"
            )
        )
        .is_empty()
    );
    assert_eq!(
        findings(
            &both,
            Input::Expression(
                "CALCULATE(LOOKUPVALUE(Items[Label], [K], 17), REMOVEFILTERS(Items))"
            )
        ),
        ["lookupvalue-filter"]
    );
    assert!(
        findings(
            &both,
            Input::Expression(
                "CALCULATE(LOOKUPVALUE(Items[Label], [K], 17), REMOVEFILTERS(Sales))"
            )
        )
        .is_empty()
    );
    assert!(findings(&format!("{both}\tisActive: false\n"), fixed()).is_empty());
    let many = format!("{model}\ttoCardinality: many\n");
    assert!(findings(&many, fixed()).is_empty());
    assert_eq!(
        findings(
            &many,
            Input::Expression("LOOKUPVALUE(Sales[Other], Sales[K], 17)")
        ),
        ["lookupvalue-filter"]
    );
}

#[test]
fn directquery_depends_on_owner_not_lookup_table_or_measure_home() {
    let model = "model Model\n\tdefaultMode: directQuery\n\
        table Items\n\tcolumn K\n\tpartition Items = m\n\t\tmode: import\n\
        \tcolumn Reverse = LOOKUPVALUE(Sales[K], Sales[K], 1)\n\
        table Sales\n\tcolumn K\n\tpartition Sales = m\n\t\tmode: default\n\
        \tcolumn Calc = LOOKUPVALUE(Items[K], Items[K], Sales[K])\n\
        \tmeasure M = LOOKUPVALUE(Items[K], Items[K], 1)\n\
        role Reader\n\tmodelPermission: read\n\ttablePermission Sales = Sales[K] = LOOKUPVALUE(Items[K], Items[K], 1)\n";
    let ds = run(model, Input::Model, "rules: {}");
    assert_eq!(ds.len(), 2, "{ds:?}");
    for d in ds {
        assert_eq!(d.code, "lookupvalue-directquery");
        assert_eq!(d.severity, Severity::Warning);
        assert!(d.fix.is_none());
        assert!(model[d.span.start as usize..].starts_with("LOOKUPVALUE(Items"));
    }
    for change in ["", "\tpartition Sales = m\n\t\tmode: dual\n"] {
        assert!(
            run(
                &model.replace("\tpartition Sales = m\n\t\tmode: default\n", change),
                Input::Model,
                "rules: {}"
            )
            .is_empty()
        );
    }
}

#[test]
fn alternate_result_guidance_is_an_independent_pattern() {
    let ds = run(
        MODEL,
        Input::Expression("IFERROR(LOOKUPVALUE(Sales[K], Sales[Amount], 1), 0)"),
        "rules: {iferror: off}",
    );
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "lookupvalue-iferror");
    assert!(ds[0].fix.is_none());
    assert!(codes("LOOKUPVALUE(Sales[K], Sales[Amount], 1, 0)").is_empty());
}

#[test]
fn query_rules_follow_returned_columns_and_order_each_result_separately() {
    let query = |text| {
        run(MODEL, Input::Query(text), "rules: {}")
            .into_iter()
            .map(|d| {
                assert!(d.fix.is_none());
                d.code
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        query(
            "DEFINE VAR dataSet = TOPN(@n, Sales, Sales[K]) EVALUATE dataSet ORDER BY Sales[K] EVALUATE dataSet"
        ),
        ["topn-order-by"]
    );
    assert_eq!(
        query("EVALUATE VAR t = Sales RETURN t"),
        ["unbounded-table"]
    );
    assert_eq!(
        query("EVALUATE {(1, FORMAT(@n, \"0\"))}"),
        ["format-output"]
    );
    assert_eq!(
        query(
            "EVALUATE SELECTCOLUMNS(ADDCOLUMNS(Sales, \"s\", FORMAT([Revenue], \"0\")), \"kept\", [s])"
        ),
        ["format-output"]
    );
    assert_eq!(
        query("EVALUATE SUMMARIZE(Sales, Sales[K], \"x\", [Revenue])"),
        ["summarize-extension"]
    );
    assert_eq!(
        query(
            "EVALUATE TOPN(5, ADDCOLUMNS(Sales, \"s\", FORMAT([Revenue], \"0\")), Sales[K]) ORDER BY Sales[K]"
        ),
        ["format-output"]
    );
    assert_eq!(
        query("DEFINE MEASURE Sales[revenue] = 1 EVALUATE ROW(\"a\", [revenue])"),
        ["shadowed-measure"]
    );
    assert_eq!(
        query(
            "DEFINE MEASURE Sales[Label] = FORMAT([Revenue], \"0\") EVALUATE ROW(\"a\", [Label])"
        ),
        ["format-output"]
    );
    for good in [
        "EVALUATE ROW(\"n\", COUNTROWS(TOPN(2, Sales, Sales[K])))",
        "EVALUATE FILTER(Sales, FORMAT(Sales[K], \"0\") = @p)",
        "EVALUATE SUMMARIZE(Sales, Sales[K])",
        "EVALUATE SELECTCOLUMNS(ADDCOLUMNS(Sales, \"x\", FORMAT([Revenue], \"0\")), \"K\", Sales[K])",
        "EVALUATE ROW(\"x\", 1) EVALUATE ROW(\"y\", 2)",
    ] {
        assert!(query(good).is_empty(), "{good}");
    }
    let multi = run(
        MODEL,
        Input::Query("EVALUATE {1} EVALUATE {2} EVALUATE {3}"),
        "rules: {multiple-evaluate: error}",
    );
    assert_eq!(multi.len(), 1);
    assert_eq!(multi[0].severity, Severity::Error);
    assert_eq!(multi[0].span.start, 13);
    assert!(codes("COUNTROWS(SUMMARIZE(Sales, Sales[K], \"x\", 1))").is_empty());
}

#[test]
fn query_measure_reuse_compares_name_and_normalized_body_not_file_text() {
    let load = load_tmdl([("model.tmdl", MODEL)]);
    let files = [
        (
            "q/a.dax",
            "DEFINE MEASURE Sales[X] = 1 + 2 EVALUATE { [X] }",
        ),
        (
            "q/b.dax",
            "DEFINE MEASURE Sales[x] = 1+2 EVALUATE ROW(\"y\", [x])",
        ),
        (
            "q/c.dax",
            "DEFINE MEASURE Sales[x] = 1 + 3 EVALUATE { [x] }",
        ),
        (
            "q/d.dax",
            "DEFINE MEASURE Sales[Y] = 1 + 2 EVALUATE { [Y] }",
        ),
    ]
    .map(|(p, t)| (p.to_string(), t.to_string()));
    let lint = |yaml| {
        Rules::parse(yaml)
            .unwrap()
            .lint_files(&load, &files, Path::new("q"))
    };
    let result = lint("rules: {}");
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert_eq!(result.diagnostics.len(), 1, "{result:?}");
    let d = &result.diagnostics[0];
    assert_eq!(d.code, "repeated-query-measure");
    assert_eq!(
        d.span.source,
        Source::DaxFile {
            path: files[1].0.clone()
        }
    );
    assert_eq!(
        &files[1].1[d.span.start as usize..d.span.end as usize],
        "Sales[x]"
    );
    assert!(d.message.contains("q/a.dax"));
    assert!(
        lint("rules: {repeated-query-measure: {ignore: [{file: b.dax, start: 15}]}}")
            .diagnostics
            .is_empty()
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
        ("measure-length: -1", "integer limit"),
        (
            "calculate-depth: {limit: 2.5, severity: off}",
            "integer limit",
        ),
        ("keepfilters: maybe", "invalid option"),
        (
            "variable-prefix: {prefix: 'bad prefix'}",
            "invalid variable prefix",
        ),
        ("format-measure: {scope: table}", "scope"),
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

#[test]
fn team_patterns_are_opt_in_and_measure_scope_excludes_other_expressions() {
    let model = "table T\n\tcolumn C = FORMAT(1, \"0\")\n\tmeasure M = FORMAT(IF(1, 1, IF(2, 2, COALESCE([X], 0))) + 0, \"0\")\n";
    assert!(run(model, Input::Model, "rules: {}").is_empty());
    let config = "rules: {format-measure: warning, nested-if: info, add-zero: error, coalesce-zero: warning}";
    let ds = run(model, Input::Model, config);
    assert_eq!(
        ds.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        ["format-measure", "add-zero", "nested-if", "coalesce-zero"]
    );
    assert!(ds.iter().all(|d| d.fix.is_none()));
    let query = r#"DEFINE MEASURE T[N] = FORMAT(1, "0") EVALUATE {FORMAT(2, "0")}"#;
    let ds = run(model, Input::Query(query), config);
    assert_eq!(ds.iter().filter(|d| d.code == "format-measure").count(), 1);
    let config =
        "rules:\n  add-zero:\n    severity: info\n    pattern: 0 + $value\n    bad: 0 + [X]\n";
    let ds = run(MODEL, Input::Expression("0 + [Revenue] + 0"), config);
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].span.end, 13);
}

#[test]
fn prefix_and_return_conventions_work_together_and_check_the_local_binding() {
    let config = "rules: {variable-prefix: {prefix: v_}, return-result: warning}";
    let dax = "VAR v_sales = [Revenue] VAR Result = v_sales + 1 RETURN (result)";
    assert!(run(MODEL, Input::Expression(dax), config).is_empty());
    let ds = run(
        MODEL,
        Input::Expression("VAR amount = [Revenue] RETURN amount"),
        config,
    );
    assert_eq!(
        ds.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        ["return-result", "variable-prefix"]
    );
    let dax = "VAR Result = 1 RETURN (VAR v_k = Result RETURN Result)";
    let ds = run(MODEL, Input::Expression(dax), config);
    assert_eq!(ds.iter().filter(|d| d.code == "return-result").count(), 2);
}

#[test]
fn keepfilters_skips_modifiers_and_distinguishes_single_value_predicates() {
    let model = format!("{MODEL}table 'Date'\n\tcolumn Year\n");
    let dax = r#"CALCULATE([Revenue], Sales[K] = 2, Sales[Amount] > 3,
        KEEPFILTERS(Sales[K] < 10), REMOVEFILTERS(Sales[K]), VALUES(Sales[Amount]),
        Sales[K] IN {1,2}, CONTAINSSTRING(Sales[K], "x"), 'Date'[Year] = MAX('Date'[Year]),
        Sales[K] = SELECTEDVALUE(Sales[K]), Sales[K] = MAX(Sales[Amount], 1))"#;
    assert!(codes(dax).is_empty());
    for (policy, count) in [("always", 7), ("only-needed", 4)] {
        let ds = run(
            &model,
            Input::Expression(dax),
            &format!("rules: {{keepfilters: {policy}}}"),
        );
        assert_eq!(ds.len(), count, "{ds:?}");
        if policy == "only-needed" {
            let inputs: Vec<_> = ds
                .iter()
                .map(|d| &dax[d.span.start as usize..d.span.end as usize])
                .collect();
            assert_eq!(
                inputs,
                [
                    "Sales[Amount] > 3",
                    "Sales[K] IN {1,2}",
                    r#"CONTAINSSTRING(Sales[K], "x")"#,
                    "Sales[K] = MAX(Sales[Amount], 1)"
                ]
            );
        }
        assert!(
            ds.iter()
                .all(|d| d.code == "keepfilters" && d.fix.is_none())
        );
    }
}

#[test]
fn keepfilters_distinguishes_iterator_rows_from_the_predicate_row() {
    let config = "rules: {keepfilters: only-needed}";
    for rhs in [
        "MAXX(Sales, Sales[K])",
        "MAXX(VALUES(Sales[K]), Sales[K])",
        "MAXX(FILTER(Sales, Sales[K] > 0), Sales[K])",
        "MAXX(ALL(Sales[K], Sales[Amount]), Sales[Amount])",
        "MAXX(TOPN(1, Sales, Sales[K]), Sales[Amount])",
        "MAXX(Sales, SUMX('Año', Sales[Amount]))",
        "MAXX(UNION(Sales, Sales), Sales[Amount])",
        "MAXX(Sales, SUMX(Sales, EARLIER(Sales[K])))",
        "MAXX(Sales, EARLIER(Sales[K], 2))",
    ] {
        let dax = format!("CALCULATE([Revenue], Sales[K] = {rhs})");
        assert!(
            run(MODEL, Input::Expression(&dax), config).is_empty(),
            "{rhs}"
        );
    }
    for rhs in [
        "MAXX('Año', Sales[Amount])",
        "MAXX(VALUES(Sales[K]), Sales[Amount])",
        "MAXX(Sales, Sales[K]) + Sales[Amount]",
        "MAXX(Sales, EARLIER(Sales[K]))",
        "MAXX(Sales, SUMX(Sales, EARLIER(Sales[K], 2)))",
        "MAXX(Sales, SUMX(Sales, EARLIEST(Sales[K])))",
    ] {
        let dax = format!("CALCULATE([Revenue], Sales[K] = {rhs})");
        let ds = run(MODEL, Input::Expression(&dax), config);
        assert_eq!(ds.len(), 1, "{rhs}");
        assert_eq!(ds[0].code, "keepfilters");
    }
    let dax = "SUMX(Sales, CALCULATE([Revenue], Sales[K] = MAXX(Sales, EARLIEST(Sales[K]))))";
    assert!(run(MODEL, Input::Expression(dax), config).is_empty());
}

#[test]
fn limits_count_measure_lines_and_calculations_on_one_path_not_siblings() {
    let query = "DEFINE MEASURE Sales[M] =\n CALCULATE(1) +\n CALCULATE(COUNTROWS(CALCULATETABLE(Sales)))\nEVALUATE { [M] }";
    assert!(
        run(
            MODEL,
            Input::Query(query),
            "rules: {calculate-depth: 2, measure-length: 2}"
        )
        .is_empty()
    );
    let ds = run(
        MODEL,
        Input::Query(query),
        "rules: {calculate-depth: 1, measure-length: {severity: error, limit: 1}}",
    );
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert_eq!(ds[0].code, "measure-length");
    assert_eq!(ds[0].severity, Severity::Error);
    assert_eq!(ds[1].code, "calculate-depth");
    assert_eq!(
        &query[ds[1].span.start as usize..ds[1].span.end as usize],
        "CALCULATETABLE(Sales)"
    );
}
