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
