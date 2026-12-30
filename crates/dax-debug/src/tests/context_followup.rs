//! Kind: fixture. Synthetic debugger discovery and replay plans only.
use crate::tests::{card, cell, fixture};
use crate::*;
use dax_model::{CalculationGroup, CalculationItem, DataType, Measure, Table};

fn node<'a>(a: &'a Analysis, text: &str) -> &'a ProbeNode {
    a.nodes()
        .iter()
        .find(|n| n.expression == text)
        .unwrap_or_else(|| panic!("missing {text}: {:?}", a.nodes()))
}

#[test]
fn fiscal_year_end_is_never_replaced_with_a_measure_read() {
    for body in [
        r#"COUNTROWS(DATESYTD('Period'[Day],"6/30"))"#,
        r#"TOTALYTD([Total Units],'Period'[Day],ALL('Period'),"6/30")"#,
        r#"TOTALYTD([Total Units],'Period'[Day],"6/30")"#,
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        let literal = node(&a, r#""6/30""#);
        assert!(
            literal.refusal.is_some(),
            "{body}: {}",
            a.plan(&literal.path).unwrap().dax
        );
    }
}

#[test]
fn constant_uses_do_not_substitute_measure_reads_into_the_initializer() {
    for body in [
        "VAR fallback=7 RETURN DIVIDE(1,0,fallback)",
        "VAR fallback=7 VAR other=fallback RETURN DIVIDE(1,0,other)+fallback",
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        let literal = node(&a, "7");
        assert!(
            literal.refusal.is_some(),
            "{body}: {}",
            a.plan(&literal.path).unwrap().dax
        );
    }
}

#[test]
fn conditional_variable_marker_keeps_the_return_token_separate() {
    let q = card("VAR a=7 RETURN(IF([Total Units]>0,a,0))");
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    for (step, expected) in [("7", "RETURN IF("), ("a", "RETURN IF("), ("0", "RETURN 0")] {
        let plan = a.plan(&node(&a, step).path).unwrap();
        assert!(plan.dax.contains(expected), "{}", plan.dax);
    }
}

#[test]
fn inline_row_context_survives_parentheses_and_bindings() {
    for q in [
        r#"EVALUATE ADDCOLUMNS(VALUES(Dispatch[Depot]),"v",(Dispatch[Depot]))"#,
        r#"EVALUATE ADDCOLUMNS(VALUES(Dispatch[Depot]),"v",VAR dep=Dispatch[Depot] RETURN dep)"#,
        r#"EVALUATE ADDCOLUMNS(ROW("x",7),"v",VAR dep=([x]) RETURN dep)"#,
    ] {
        let a = analyze(&fixture(), q, &cell(0)).unwrap();
        for n in a.nodes() {
            assert!(n.refusal.is_none(), "{n:?}");
        }
    }
}

#[test]
fn query_column_aggregate_arguments_are_not_row_reads() {
    for body in [
        "SUM(Dispatch[Double])",
        "SUMX(Dispatch,SUM(Dispatch[Double]))",
    ] {
        let q =
            format!(r#"DEFINE COLUMN Dispatch[Double]=Dispatch[Units]*2 EVALUATE ROW("v",{body})"#);
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        assert!(
            !a.nodes().iter().any(|n| n.expression == "Dispatch[Double]"),
            "{:?}",
            a.nodes()
        );
    }
}

#[test]
fn incomplete_edits_are_reported_before_connection() {
    let load = dax_model::load_tmdl([("broken.tmdl", "table")]);
    assert!(load.has_errors());
    let target = dax_live::Target::Desktop(0);
    let edits = Some(&load);
    let request = dax_test::Request {
        left: "1",
        candidate: dax_test::Candidate::Edits(&load),
        columns: vec![],
        filters: vec![],
        query: None,
        tolerance: 0.0,
    };
    let diagnostics = dax_semantics::check(&load, dax_semantics::Input::Model).diagnostics;
    for result in [
        probe(target, &card("1"), &cell(0), None, edits, DEFAULT_BUDGET),
        explain(target, &card("1"), &cell(0), None, edits, DEFAULT_BUDGET),
        why_blank(target, &card("1"), &cell(0), edits, DEFAULT_BUDGET),
        diverge(target, &request, None, DEFAULT_BUDGET),
    ] {
        assert!(
            matches!(&result.outcome, dax_contract::Outcome::Refused {reason, ..} if reason.contains("incomplete TMDL")),
            "{:?}",
            result.outcome
        );
        assert_eq!(result.diagnostics, diagnostics);
    }
}

#[test]
fn average_rebuilds_and_reaggregates_with_the_original_iterator() {
    let input = "VALUES(Dispatch[Depot])";
    let body = format!("AVERAGEX({input},[Total Units])");
    let a = analyze(&fixture(), &card(&body), &cell(0)).unwrap();
    a.plan(&node(&a, input).path).unwrap();
    let plan = a.plan(&node(&a, "[Total Units]").path).unwrap();
    assert!(
        plan.dax
            .contains(&format!("AVERAGEX(__dwrows,[__dwfull]) == ({body})"))
    );
    assert!(plan.dax.contains(&format!(
        "AVERAGEX(ADDCOLUMNS({input},\"__dwfull\",VAR __dwcaptured = ([Total Units])"
    )));
}

#[test]
fn calculate_packets_run_outside_the_sibling_filter() {
    for step in [
        "FILTER(Dispatch,Dispatch[Units]>0)",
        "VALUES(Dispatch[Depot])",
    ] {
        let body = &format!(r#"CALCULATE([Total Units],{step},Dispatch[Depot]="West")"#);
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        let plan = a.plan(&node(&a, step).path).unwrap();
        let (packet, rebuild) = plan
            .dax
            .split_once("MEASURE 'Dispatch'[__dwrebuild0]")
            .unwrap();
        assert!(packet.contains(&format!("VAR __dwrows = {step}")));
        assert!(packet.contains(&format!("COUNTROWS({step})")));
        assert!(!packet.contains("West"));
        assert!(rebuild.contains(&format!(r#"CALCULATE([Total Units],(VAR __dwtable = {step} RETURN __dwtable),Dispatch[Depot]="West")"#)));
    }
}

fn items_model(expression: &str) -> Model {
    let mut model = fixture();
    model.tables[0].measures.push(Measure {
        name: "Wrapped".into(),
        expression: Some(expression.into()),
        ..Default::default()
    });
    model.tables.push(Table {
        name: "Scenario".into(),
        columns: vec![dax_model::Column {
            name: "Choice".into(),
            source_column: Some("Name".into()),
            data_type: Some(DataType::String),
            ..Default::default()
        }],
        calculation_group: Some(CalculationGroup {
            precedence: 10,
            items: [
                ("Triple", "SELECTEDMEASURE()*3"),
                (
                    "Special",
                    "IF(ISSELECTEDMEASURE([Wrapped]),77,SELECTEDMEASURE())",
                ),
            ]
            .into_iter()
            .map(|(name, body)| CalculationItem {
                name: name.into(),
                expression: Some(body.into()),
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        }),
        ..Default::default()
    });
    model
}

const DIRECT: &str = r#"EVALUATE SUMMARIZECOLUMNS("v",IGNORE([Wrapped]))"#;

#[test]
fn edit_listing_does_not_offer_identity_candidates() {
    let m = items_model("[Total Units]*2");
    let ordinary = analyze(&m, DIRECT, &cell(0)).unwrap();
    let mut edited = analyze_query(&m, DIRECT, &cell(0)).unwrap();
    edited.list_items_for(&m, true).unwrap();
    let identity = |n: &ProbeNode| n.expression.contains("ISSELECTEDMEASURE");
    assert!(ordinary.nodes().iter().any(identity));
    assert!(!edited.nodes().iter().any(identity));
    assert!(
        edited
            .nodes()
            .iter()
            .any(|n| n.expression == "SELECTEDMEASURE()*3")
    );
}

#[test]
fn listed_item_paths_are_in_preorder() {
    for expr in [
        "[Total Units]*2",
        "2*[Total Units]",
        "[Total Units]+[Boxes]+2",
    ] {
        let a = analyze(&items_model(expr), DIRECT, &cell(0)).unwrap();
        let mut ancestors = vec![];
        for (i, n) in a.nodes().iter().enumerate() {
            while !ancestors.is_empty() && ancestors.last().copied() != n.parent {
                ancestors.pop();
            }
            assert_eq!(ancestors.last().copied(), n.parent, "{i}: {n:?}");
            ancestors.push(i);
        }
        let plan = a.plan(&node(&a, "2").path).unwrap();
        assert!(plan.dax.contains("MEASURE 'Dispatch'[__dwchild0] =\n2"));
    }
}

#[test]
fn listing_drops_oversized_candidates_without_losing_ordinary_paths() {
    let body = format!("COALESCE({})", vec!["7"; 100].join(","));
    let mut m = items_model(&body);
    m.tables[1].columns[2].is_key = true;
    let growth = "VAR p=CALCULATE(SELECTEDMEASURE(),DATEADD(Period[Day],-1,DAY)) RETURN DIVIDE(SELECTEDMEASURE()-p,p)";
    let items = &mut m.tables[2].calculation_group.as_mut().unwrap().items;
    items.extend((0..100).map(|i| CalculationItem {
        name: format!("Delta{i}"),
        expression: Some(growth.into()),
        ..Default::default()
    }));
    let a = analyze(&m, DIRECT, &cell(0)).unwrap();
    assert_eq!(
        a.nodes()[..101]
            .iter()
            .filter(|n| n.expression == "7")
            .count(),
        100
    );
    assert!(a.nodes().len() <= 10000);
    let sites = a
        .nodes()
        .iter()
        .filter(|n| n.expression == "SELECTEDMEASURE()")
        .count();
    assert!(sites > 0 && sites < 200);
}
