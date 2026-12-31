use dax_model::{Load, load_tmdl};
use dax_semantics::impact::{ReferenceIndex, changes, select};
use dax_semantics::{Input, check, families::compose};
use serde_json::json;

const SOURCE: &str = "table Orders
    measure Sales = SUM(Orders[Amount])
        isHidden
        formatString: #,0
        displayFolder: Revenue
    measure Budget = 100
    measure Gap = [Sales] - [Sales PY]
    column Amount
        dataType: int64
table Dates
    column Day
        dataType: dateTime
perspective Finance
    perspectiveTable Orders
        perspectiveMeasure Sales
";

fn load(source: &str, families: serde_json::Value) -> Load {
    compose(
        load_tmdl([("source.tmdl", source)]),
        "measure-families.json",
        &serde_json::to_string_pretty(&json!({"families": families})).unwrap(),
    )
}

fn recipe(expression: &str) -> serde_json::Value {
    json!({"name":"annual","bases":["Sales"],"variants":[{"suffix":"PY","expression":expression}]})
}

#[test]
fn matches_hand_written_time_and_budget_variants() {
    let mut annual = recipe("CALCULATE(${base}, SAMEPERIODLASTYEAR('Dates'[Day]))");
    annual["variants"].as_array_mut().unwrap().insert(
        0,
        json!({
            "suffix":"Growth", "expression":"DIVIDE(${base}, ${variant:PY})",
            "formatString":"0.0%", "isHidden":false, "description":"Growth of ${base}",
            "displayFolder":"Comparisons", "inheritPerspectives":false
        }),
    );
    let expanded = load(
        SOURCE,
        json!([annual, {
            "name":"budget","bases":["sales"],"variants":[
                {"suffix":"Variance","expression":"${base} - [Budget]"}
            ]
        }]),
    );
    let written = SOURCE.replace(
        "    column Amount",
        "    /// Growth of Sales
    measure 'Sales Growth' = DIVIDE([Sales], [Sales PY])
        formatString: 0.0%
        displayFolder: Comparisons
    measure 'Sales PY' = CALCULATE([Sales], SAMEPERIODLASTYEAR('Dates'[Day]))
        isHidden
        formatString: #,0
        displayFolder: Revenue
    measure 'Sales Variance' = [Sales] - [Budget]
        isHidden
        formatString: #,0
        displayFolder: Revenue
    column Amount",
    ) + "        perspectiveMeasure 'Sales PY'\n        perspectiveMeasure 'Sales Variance'\n";
    let expected = load_tmdl([("written.tmdl", written.as_str())]);
    for model in [&expanded, &expected] {
        let result = check(model, Input::Model);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(model.model.tables[0].measures.len(), 6);
    }
    assert_eq!(
        dax_model::facts::extract(&expanded.model).unwrap(),
        dax_model::facts::extract(&expected.model).unwrap()
    );
    let memberships = |l: &Load| {
        l.model.tables[0]
            .measures
            .iter()
            .filter(|m| m.perspectives == ["Finance"])
            .map(|m| m.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        memberships(&expanded),
        ["Sales", "Sales PY", "Sales Variance"]
    );
    assert_eq!(memberships(&expanded), memberships(&expected));
    assert!(
        changes(&expected.model, &expanded.model)
            .unwrap()
            .is_empty()
    );
    let paths = |load: &Load| {
        let root = select(&load.model, "[Sales]").unwrap();
        let graph = ReferenceIndex::new(&load.model).dependents(&[root]);
        assert!(graph.not_analysed.is_empty());
        graph
            .dependents
            .into_iter()
            .map(|d| {
                (
                    d.object.name,
                    d.direct,
                    d.references
                        .into_iter()
                        .map(|r| r.target.name)
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&expanded), paths(&expected));
}

#[test]
fn multiline_variants_use_keys_independent_of_their_output_names() {
    let mut annual = recipe("${base}");
    annual["variants"] = json!([
        {"suffix":"Growth", "name":"YoY ${base}", "expression":[
            "VAR priorValue = ${variant:PY}", "RETURN ${base} - priorValue"
        ]},
        {"suffix":"PY", "name":"${base} | PY", "expression":"${base}"}
    ]);
    let source = SOURCE.replace("[Sales PY]", "[YoY Sales]");
    let l = load(&source, json!([annual]));
    let result = check(&l, Input::Model);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    let measures = &l.model.tables[0].measures;
    assert_eq!(measures[3].name, "YoY Sales");
    assert_eq!(
        measures[3].expression.as_ref().unwrap().text(),
        "VAR priorValue = [Sales | PY]\nRETURN [Sales] - priorValue"
    );
    assert_eq!(measures[4].name, "Sales | PY");
    for (key, value) in [
        ("expression", json!(["VAR v = 1", "RETURN [Missing]"])),
        ("expression", json!(["1", 2])),
        ("name", json!("${base} ${typo}")),
        ("name", json!("${base} | PY")),
        ("suffix", json!("PY")),
    ] {
        let mut bad = annual.clone();
        bad["variants"][0][key] = value;
        let l = load(&source, json!([bad]));
        assert!(l.has_errors(), "{key}: {:?}", l.diagnostics);
        let d = &l.diagnostics[0];
        assert!(
            d.message.contains("Sales") && d.source.bytes.start > 0,
            "{d:?}"
        );
    }
}

#[test]
fn iterator_columns_do_not_capture_base_or_sibling_references() {
    let mut annual = recipe("SUMX(ROW(\"Sales\", 1), ${base})");
    annual["variants"].as_array_mut().unwrap().push(json!({
        "suffix":"Next", "expression":"SUMX(ROW(\"Sales PY\", 1), ${variant:PY})"
    }));
    let l = load(&SOURCE.replace("Orders", "'One''s'"), json!([annual]));
    assert!(!l.has_errors(), "{:?}", l.diagnostics);
    for (i, name) in [(3, "Sales"), (4, "Sales PY")] {
        let text = l.model.tables[0].measures[i]
            .expression
            .as_ref()
            .unwrap()
            .text();
        assert!(text.contains(&format!("'One''s'[{name}]")), "{text}");
        let b = dax_semantics::bind(
            &l.model,
            text,
            dax_semantics::SourceKind::Measure,
            Some("One's"),
        );
        assert_eq!(b.measures().next().unwrap().name, name);
    }
}

#[test]
fn checks_evaluated_function_arguments_but_not_reference_parameters() {
    let source = format!(
        "{SOURCE}function 'Local.Id' = (x : NUMERIC VAL) => x\nfunction 'Local.Label' = (x : MEASUREREF EXPR) => NAMEOF(x)\n"
    );
    let l = load(&source, json!([recipe("Local.Id(${variant:PY})")]));
    assert!(
        l.diagnostics
            .iter()
            .any(|d| d.message.contains("circular-measure")),
        "{:?}",
        l.diagnostics
    );
    let l = load(&source, json!([recipe("Local.Label(${variant:PY})")]));
    assert!(!l.has_errors(), "{:?}", l.diagnostics);
}

#[test]
fn parser_limits_refuse_even_a_query_but_catalog_gaps_remain_warnings() {
    let deep = format!("{}1", "+".repeat(300));
    let l = load(SOURCE, json!([recipe(&deep)]));
    let r = check(&l, Input::Expression("[Sales PY]"));
    assert_eq!(r.outcome.exit_code(), 2);
    assert!(
        r.diagnostics[0].message.contains("Parser limit")
            && r.diagnostics[0].message.contains("[Sales]")
    );
    let l = load(SOURCE, json!([recipe("Newest(${base})")]));
    assert!(!l.has_errors(), "{:?}", l.diagnostics);
    let r = check(&l, Input::Model);
    assert_eq!(r.diagnostics[0].severity, dax_contract::Severity::Warning);
    let strict =
        dax_semantics::check_with_coverage(&l, Input::Model, dax_semantics::Coverage::Strict);
    assert_eq!(strict.outcome.exit_code(), 2);
}

#[test]
fn selects_only_named_source_measures_and_validates_every_expansion() {
    let mut annual = recipe("${base}");
    annual["bases"] = json!(["Sales", "Budget"]);
    let l = load(SOURCE, json!([annual]));
    assert!(!l.has_errors(), "{:?}", l.diagnostics);
    let measures = &l.model.tables[0].measures;
    assert_eq!(measures.len(), 5);
    assert_eq!(measures[4].name, "Budget PY");
    assert_eq!(measures[4].expression.as_ref().unwrap().text(), "[Budget]");
    let missing = json!({"name":"next","bases":["Budget PY"],"variants":[{"suffix":"Q","expression":"${base}"}]});
    let l = load(SOURCE, json!([annual, missing]));
    assert!(l.has_errors() && l.diagnostics[0].message.contains("Budget PY"));
}

#[test]
fn whole_table_perspectives_still_include_variants_without_explicit_memberships() {
    let mut annual = recipe("${base}");
    annual["variants"][0]["inheritPerspectives"] = json!(false);
    let source =
        format!("{SOURCE}perspective AllOrders\n    perspectiveTable Orders\n        includeAll\n");
    let l = load(&source, json!([annual]));
    assert!(!l.has_errors(), "{:?}", l.diagnostics);
    assert_eq!(l.model.tables[0].measures[3].perspectives, ["AllOrders"]);
}

#[test]
fn variant_errors_point_to_the_recipe_and_the_originating_measure() {
    for (expression, reason) in [
        ("[Typo]", "Typo"),
        ("Missing.Prior(${base})", "Missing.Prior"),
        ("${variant:PM}", "PM"),
        ("${variant:PY}", "circular-measure"),
        ("[Gap]", "circular-measure"),
        ("\"${base}\"", "unquoted"),
        ("${base} +", "expected"),
    ] {
        let l = load(SOURCE, json!([recipe(expression)]));
        let result = check(&l, Input::Model);
        assert!(l.has_errors(), "{expression}: {:?}", result.diagnostics);
        let d = &result.diagnostics[0];
        assert!(
            d.message.contains("[Sales]")
                && d.message.to_lowercase().contains(&reason.to_lowercase()),
            "{d:?}"
        );
        assert!(
            matches!(&d.span.source, dax_contract::Source::Tmdl { path } if path == "measure-families.json")
        );
        assert!(d.location.as_ref().unwrap().line > 1 && d.fix.is_none());
    }
}

#[test]
fn rejects_collisions_across_tables_and_families() {
    let annual = recipe("${base}");
    let mut other = annual.clone();
    other["name"] = json!("another");
    for load in [
        load(
            &format!("{SOURCE}table Other\n    measure 'SALES py' = 1\n"),
            json!([annual]),
        ),
        load(SOURCE, json!([annual, other])),
    ] {
        assert!(
            load.has_errors() && load.diagnostics[0].message.contains("already exists"),
            "{:?}",
            load.diagnostics
        );
    }
}

#[test]
fn inserts_escaped_references_once_even_for_placeholder_like_names() {
    let source = "table 'One''s'\n    measure 'A] ${base}' = 1\n";
    let mut annual = recipe("${base}");
    annual["bases"] = json!(["A] ${base}"]);
    let l = load(source, json!([annual]));
    assert!(!l.has_errors(), "{:?}", l.diagnostics);
    assert_eq!(
        l.model.tables[0].measures[1]
            .expression
            .as_ref()
            .unwrap()
            .text(),
        "[A]] ${base}]"
    );
}

#[test]
fn library_columns_are_model_references_not_dax_fragments() {
    let source = SOURCE
        .replace("table Dates", "table 'Year''s'")
        .replace("column Day", "column 'Day] ${base}'");
    let recipe = json!({"families":[{"template":"annual","bases":["Sales"],
        "columns":{"day":{"table":"Year's","column":"Day] ${base}"}}} ]});
    let apply = |recipe: &serde_json::Value, expr: &str| {
        let templates =
            json!({"templates":[{"name":"annual","variants":[{"suffix":"PY","expression":expr}]}]});
        dax_semantics::families::compose_with_templates(
            load_tmdl([("model.tmdl", source.as_str())]),
            "measure-families.json",
            &recipe.to_string(),
            Some(("daxwright.templates.json", &templates.to_string())),
        )
    };
    let expression = "CALCULATE(${base}, SAMEPERIODLASTYEAR(${column:day}))";
    let shared = apply(&recipe, expression);
    assert!(!shared.has_errors(), "{:?}", shared.diagnostics);
    assert_eq!(
        shared.model.tables[0].measures[3]
            .expression
            .as_ref()
            .unwrap()
            .text(),
        "CALCULATE([Sales], SAMEPERIODLASTYEAR('Year''s'[Day]] ${base}]))"
    );
    let mut unknown = recipe.clone();
    unknown["families"][0]["columns"]["extra"] = json!({"table":"Orders","column":"Amount"});
    let mut wrong = recipe.clone();
    wrong["families"][0]["columns"]["day"] = json!({"table":"Orders","column":"Sales"});
    for (config, expr, expected) in [
        (&recipe, "${column:missing}", "missing"),
        (&recipe, "\"${column:day}\"", "unquoted"),
        (&unknown, expression, "extra"),
        (&wrong, expression, "model column"),
    ] {
        let l = apply(config, expr);
        assert!(
            l.has_errors() && l.diagnostics[0].message.contains(expected),
            "{:?}",
            l.diagnostics
        );
    }
}
