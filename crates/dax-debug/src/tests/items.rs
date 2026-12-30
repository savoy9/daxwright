//! Kind: fixture. Neither a matching root nor a calibrated constant proves a child.
use super::*;

#[cfg(feature = "live-tests")]
mod live;

fn model() -> Model {
    let mut m = fixture();
    m.tables[0].measures.push(Measure {
        name: "Wrapped".into(),
        expression: Some("[Total Units]*2".into()),
        ..Default::default()
    });
    m.tables.push(Table {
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
                    "Trap",
                    "IF(SELECTEDMEASURE() IN {1,7},SELECTEDMEASURE(),SELECTEDMEASURE()*3)",
                ),
                (
                    "Side",
                    "CALCULATE(SELECTEDMEASURE(),Scenario[Choice]=\"Triple\")+1",
                ),
            ]
            .into_iter()
            .map(|(name, text)| CalculationItem {
                name: name.into(),
                expression: Some(text.into()),
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        }),
        ..Default::default()
    });
    m
}

#[test]
fn nested_selection_is_guarded_in_the_row_not_taken_from_the_cell() {
    let m = model();
    let q = card("SUMX(VALUES(Dispatch[Depot]),MAXX(VALUES(Scenario[Choice]),[Total Units]))");
    let a = analyze_query(&m, &q, &cell(0)).unwrap();
    let body = node(&a, "SUM ( Dispatch[Units] )");
    let at = a.occurrence(&body.path).unwrap();
    assert!(!a.calls.iter().any(|call| call.start == at));
    let p = a.plan(&body.path).unwrap();
    let inner = p
        .dax
        .split_once("ADDCOLUMNS(VALUES(Scenario[Choice])")
        .unwrap()
        .1;
    assert!(inner.contains("IF(CALCULATE((NOT ISCROSSFILTERED("));
    assert!(inner.contains(r#""U","X""#));
    assert!(a.proof(&m, at, &cell(0)).unwrap().is_some());
}

#[test]
fn cancellation_cannot_hide_an_unexpanded_measure_in_a_capture() {
    let m = model();
    // With the item applied twice these checks all pass: the root is 15,
    // but the leaked reference gives 9 instead of the logged 3.
    for body in [
        "VAR a=[Total Units] RETURN IF(ISBLANK(a),BLANK(),a-a+5)",
        "CALCULATE(5,FILTER(Dispatch,[Total Units]>0))",
    ] {
        let mut a = analyze_query(&m, &card(body), &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec!["Triple"])], false);
        let step = node(&a, "[Total Units]");
        assert_eq!(
            step.refusal.as_ref().unwrap().code,
            "probe-calculation-context"
        );
    }
    let mut a = analyze_query(&m, &card("[Wrapped]-[Wrapped]+5"), &cell(0)).unwrap();
    a.apply_items(&m, &[(0, vec!["Triple"])], false);
    let p = a.plan(&node(&a, "[Total Units]").path).unwrap();
    assert!(!p.dax.contains("[Total Units]"));
    assert!(p.dax.contains("CALCULATE(SUM ( Dispatch[Units] ))"));
}

#[test]
fn membership_that_preserves_both_sentinels_is_not_an_arithmetic_item() {
    let m = model();
    for item in ["Trap", "Side"] {
        let mut a = analyze_query(&m, &card("[Total Units]*2"), &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec![item])], false);
        let step = node(&a, "[Total Units]");
        assert_eq!(
            step.refusal.as_ref().unwrap().code,
            "probe-calculation-context"
        );
    }
}

fn extra(m: &mut Model, name: &str, text: &str) {
    m.tables[2]
        .calculation_group
        .as_mut()
        .unwrap()
        .items
        .push(CalculationItem {
            name: name.into(),
            expression: Some(text.into()),
            ..Default::default()
        });
}

const DIRECT: &str = r#"EVALUATE SUMMARIZECOLUMNS("v",IGNORE([Wrapped]))"#;

#[test]
fn inline_sentinel_does_not_assume_an_untransformed_measure() {
    let m = model();
    let q = r#"EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple"},Scenario[Choice]),"v",IGNORE([Wrapped]+2))"#;
    let mut a = analyze_query(&m, q, &cell(0)).unwrap();
    let call = a
        .calls
        .iter()
        .find(|c| c.reference == "[Wrapped]")
        .unwrap()
        .start;
    a.apply_items(&m, &[(call, vec!["Triple"])], false);
    for step in ["SELECTEDMEASURE()*3", "[Total Units]"] {
        let p = a.plan(&node(&a, step).path).unwrap();
        assert!(
            p.dax
                .contains(r#""__dwsentinel", IGNORE(IF([__dwseed]==((7)*3),7,-1))"#)
        );
        assert!(
            p.dax
                .contains(r#""__dwseedcheck", IGNORE(IF([__dwseed]==((7)*3),7,-1))"#)
        );
    }
}

#[test]
fn inline_iterator_sentinel_is_not_a_selection_check_outside_the_iterator() {
    let mut m = model();
    extra(&mut m, "Plus", "SELECTEDMEASURE()+5");
    let q = r#"EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple"},Scenario[Choice]),"v",IGNORE(SUMX(VALUES(Dispatch[Sku]),CALCULATE([Wrapped],Scenario[Choice]="Plus"))))"#;
    let mut a = analyze_query(&m, q, &cell(0)).unwrap();
    let selection = a.selection_plan(&m).unwrap();
    let base = [set(&["[v]"], vec![vec![Integer(57)]])];
    let mut selected = [set(
        &["[v]", "[__dwvisual0]"],
        vec![vec![Integer(57), String("Triple".into())]],
    )];
    for call in &a.calls {
        let alias = format!("__dwitem{}_0", call.start);
        if selection.dax.contains(&alias) {
            selected[0].columns.push(Column {
                name: format!("[{alias}]"),
                node_id: None,
            });
            selected[0].rows[0].push(String("Plus".into()));
        }
    }
    let names = a.selections(&base, &selected, 0, &selection).unwrap();
    a.apply_items(&m, &names, false);
    let p = a.plan(&node(&a, "[Total Units]").path).unwrap();
    let sentinel = p
        .dax
        .split_once(r#""__dwsentinel""#)
        .unwrap()
        .1
        .split_once(r#""__dwrebuilt""#)
        .unwrap()
        .0;
    assert!(!sentinel.contains("\"Plus\""), "{sentinel}");
    assert!(sentinel.contains("\"Triple\"") && sentinel.contains("(7)*3"));
    assert!(p.dax.contains("[__dwseed]==((7)+5)"));
}

#[test]
fn lower_item_is_typed_by_the_engine() {
    let mut m = model();
    let mut other = m.tables[2].clone();
    other.name = "Offset".into();
    let group = other.calculation_group.as_mut().unwrap();
    group.precedence = 5;
    group.items = vec![CalculationItem {
        name: "Add".into(),
        expression: Some("SELECTEDMEASURE()+5".into()),
        ..Default::default()
    }];
    m.tables.push(other);
    let q = r#"DEFINE MEASURE Dispatch[Score]=AVERAGEX(VALUES(Dispatch[Sku]),[Total Units]+12)
        EVALUATE SUMMARIZECOLUMNS(TREATAS({"Absent"},Dispatch[Depot]),
        TREATAS({"Triple"},Scenario[Choice]),TREATAS({"Add"},'Offset'[Choice]),"v",IGNORE([Score]))"#;
    let mut a = analyze_query(&m, q, &cell(0)).unwrap();
    a.apply_items(&m, &[(0, vec!["Triple", "Add"])], false);
    let p = a.plan(&node(&a, "SELECTEDMEASURE()+5").path).unwrap();
    let projection = p.dax.split_once("EVALUATE").unwrap().1;
    assert!(projection.contains(r#""__dwroot", IGNORE([__dwcheck])"#));
    assert!(
        projection
            .contains(r#""__dwvalue", IGNORE(CALCULATE([__dwcheck],REMOVEFILTERS('Scenario')))"#)
    );
    assert!(projection.contains("RETURN (__dwcaptured)*3"));
    let seed = projection.split_once(r#""__dwsentinel""#).unwrap().1;
    assert!(
        seed.contains("CALCULATE([__dwseed],REMOVEFILTERS('Scenario'))==((7)+5)"),
        "{seed}"
    );
}

#[test]
fn consumed_item_checks_outer_and_inner_iterators() {
    let m = model();
    for function in ["SUMX", "AVERAGEX", "MAXX", "MINX", "MEDIANX"] {
        let inner = format!("{function}(VALUES(Dispatch[Rate]),[Total Units])");
        for body in [
            inner.clone(),
            format!("SUMX(VALUES(Dispatch[Sku]),{inner})"),
        ] {
            let mut a = analyze_query(&m, &card(&body), &cell(0)).unwrap();
            a.apply_items(&m, &[(0, vec!["Triple"])], false);
            let step = node(&a, "[Total Units]");
            assert!(step.refusal.is_none(), "{body}: {:?}", step.refusal);
        }
    }
}

#[test]
fn consumed_item_keeps_the_iterator_and_closes_every_capture() {
    let mut m = model();
    extra(
        &mut m,
        "Overall",
        "CALCULATE(SELECTEDMEASURE(),REMOVEFILTERS(Dispatch[Depot]))",
    );
    for (item, body, step) in [
        (
            "Triple",
            r#"SUMX(VALUES(Dispatch[Sku]),VAR x=[Total Units]+4 RETURN IF(Dispatch[Sku]=="Box",x,0))"#,
            "[Total Units]+4",
        ),
        (
            "Triple",
            "MAXX(VALUES(Dispatch[Sku]),[Wrapped]*0)",
            "[Total Units]",
        ),
        (
            "Overall",
            "SUMX(FILTER(VALUES(Period[Sequence]),Period[Sequence]<>1),MAXX(VALUES(Dispatch[Sku]),CALCULATE(SUM(Dispatch[Units])+3)+Period[Sequence]))",
            "SUM(Dispatch[Units])+3",
        ),
    ] {
        let q = card(body);
        let mut a = analyze_query(&m, &q, &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec![item])], false);
        let target = node(&a, step);
        assert!(
            target.refusal.is_none(),
            "{item} {step}: {:?}",
            target.refusal
        );
        let at = a.occurrence(&target.path).unwrap();
        assert!(a.source(at).is_some());
        let check = a.proof(&m, at, &cell(0)).unwrap().unwrap();
        let plan = a.plan(&target.path).unwrap();
        for query in [plan.dax, check.plan.dax] {
            let projection = query.split_once("EVALUATE").unwrap().1;
            assert!(!projection.contains("[Total Units]") && !projection.contains("[Wrapped]"));
            assert_eq!(projection.contains("REMOVEFILTERS"), item == "Overall");
        }
    }
}

#[test]
fn outer_identity_allows_a_verified_row_item_without_admitting_filter_changes() {
    let mut m = model();
    extra(&mut m, "Same", "SELECTEDMEASURE()");
    extra(
        &mut m,
        "Overall",
        "CALCULATE(SELECTEDMEASURE(),REMOVEFILTERS(Dispatch[Depot]))",
    );
    let q = card(r#"SUMX(VALUES(Dispatch[Sku]),CALCULATE([Wrapped],Scenario[Choice]="Triple"))"#)
        .replace(
            r#"{"East"},Dispatch[Depot]"#,
            r#"{"Same"},Scenario[Choice]"#,
        );
    let mut a = analyze_query(&m, &q, &cell(0)).unwrap();
    let call = a
        .calls
        .iter()
        .find(|c| c.reference == "[Wrapped]")
        .unwrap()
        .start;
    a.apply_items(&m, &[(0, vec!["Same"]), (call, vec!["Triple"])], false);
    let p = a.plan(&node(&a, "SELECTEDMEASURE()*3").path).unwrap();
    let guard = p
        .dax
        .split_once(r#""__dwreached", IGNORE("#)
        .unwrap()
        .1
        .split_once(r#", "__dwroot""#)
        .unwrap()
        .0;
    assert!(guard.contains("\"Same\""), "{guard}");
    assert!(!guard.contains("\"Overall\""));
    assert!(
        p.dax
            .contains(r#"EXACT(SELECTEDVALUE('Scenario'[Choice]),"Triple")"#)
    );
}

#[test]
fn item_at_a_row_call_checks_the_transition_and_keeps_the_original_path() {
    let m = model();
    let q = card(r#"SUMX(VALUES(Dispatch[Sku]),CALCULATE([Wrapped],Scenario[Choice]="Triple"))"#);
    let listed = analyze(&m, &q, &cell(0)).unwrap();
    let mut a = analyze_query(&m, &q, &cell(0)).unwrap();
    let call = a
        .calls
        .iter()
        .find(|c| c.reference == "[Wrapped]")
        .unwrap()
        .start;
    assert!(
        a.selection_plan(&m)
            .unwrap()
            .dax
            .contains("MAXX(VALUES(Dispatch[Sku]),CALCULATE(")
    );
    a.apply_items(&m, &[(call, vec!["Triple"])], false);
    for step in ["SELECTEDMEASURE()*3", "[Total Units]*2", "[Total Units]"] {
        let target = node(&a, step);
        assert_eq!(
            listed
                .nodes
                .iter()
                .filter(|n| n.path == target.path)
                .count(),
            1
        );
        let at = a.occurrence(&target.path).unwrap();
        let plan = a.plan(&target.path).unwrap();
        assert!(plan.dax.contains("IF(CALCULATE(ISCROSSFILTERED"));
        assert!(a.proof(&m, at, &cell(0)).unwrap().is_some());
    }
}

#[test]
fn item_expansion_does_not_erase_a_split_tuple_refusal() {
    let m = model();
    let q = card("SUMX(VALUES(Dispatch[Sku]),[Total Units]+2)").replace(
        r#"TREATAS({"East"},Dispatch[Depot])"#,
        r#"Dispatch[Depot],TREATAS({("East","Kit")},Dispatch[Depot],Dispatch[Sku])"#,
    );
    let mut a = analyze_query(&m, &q, &cell(0)).unwrap();
    a.apply_items(&m, &[(0, vec!["Triple"])], false);
    assert!(a.nodes[0].refusal.is_none());
    assert_eq!(
        node(&a, "[Total Units]").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
}

#[test]
fn group_writes_and_row_dependent_selection_do_not_reuse_an_outer_item() {
    let m = model();
    for body in [
        r#"SUMX(VALUES(Dispatch[Sku]),CALCULATE([Wrapped],Scenario[Choice]="Plus"))"#,
        "SUMX(VALUES(Scenario[Choice]),[Wrapped])",
        "SUMX(VALUES(Dispatch[Sku]),[Wrapped]+[Missing])",
    ] {
        let mut a = analyze_query(&m, &card(body), &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec!["Triple"])], false);
        assert_eq!(
            node(&a, "[Wrapped]").refusal.as_ref().unwrap().code,
            "probe-calculation-context"
        );
    }
}

#[test]
fn a_call_without_a_selectable_body_cannot_claim_the_next_step() {
    let mut m = model();
    m.tables[0].measures.push(Measure {
        name: "Bare".into(),
        expression: Some("Dispatch[Units]".into()),
        ..Default::default()
    });
    let a = analyze(&m, &card("[Bare]+[Wrapped]+[Bare]"), &cell(0)).unwrap();
    assert!(a.calls.iter().all(|call| call.reference != "[Bare]"));
    assert!(a.calls.iter().any(|call| call.reference == "[Wrapped]"));
}

#[test]
fn only_verified_date_keys_and_distinct_prior_sites_are_admitted() {
    let mut m = model();
    extra(
        &mut m,
        "Period",
        "CALCULATE(SELECTEDMEASURE(),DATESYTD(Period[Day]))",
    );
    extra(
        &mut m,
        "Delta",
        "VAR p=CALCULATE(SELECTEDMEASURE(),DATEADD(Period[Day],-1,DAY)) RETURN DIVIDE(SELECTEDMEASURE()-p,p)",
    );
    let mut a = analyze_query(&m, DIRECT, &cell(0)).unwrap();
    a.apply_items(&m, &[(0, vec!["Period"])], false);
    assert!(a.nodes.iter().all(|n| n.refusal.is_some()));
    m.tables[1].columns[2].is_key = true;
    let listed = analyze(&m, DIRECT, &cell(0)).unwrap();
    let paths: HashSet<_> = listed.nodes.iter().map(|n| &n.path).collect();
    assert_eq!(paths.len(), listed.nodes.len());
    for name in ["Period", "Delta"] {
        let mut a = analyze_query(&m, DIRECT, &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec![name])], false);
        for (at, node) in a.nodes.iter().enumerate() {
            assert!(node.refusal.is_none() && paths.contains(&node.path));
            assert!(node.parent.is_some_and(|p| p < at) || at == 0);
        }
        let children: Vec<_> = a
            .nodes
            .iter()
            .filter(|n| n.expression == "[Total Units]")
            .collect();
        if name == "Delta" {
            assert_eq!(children.len(), 2);
            assert_ne!(children[0].path, children[1].path);
            let slots: Vec<_> = a
                .nodes
                .iter()
                .filter(|n| n.expression == "SELECTEDMEASURE()")
                .collect();
            assert_eq!(slots.len(), 2);
            assert_ne!(slots[0].span, slots[1].span);
            for (i, n) in children.iter().enumerate() {
                let p = a.plan(&n.path).unwrap();
                let capture = p
                    .dax
                    .split("\"__dwvalue\"")
                    .nth(1)
                    .unwrap()
                    .split("\"__dwreached\"")
                    .next()
                    .unwrap();
                assert_eq!(capture.contains("DATEADD"), i == 1);
                assert!(p.dax.contains("NOT ISBLANK") && p.dax.contains("<> 0"));
            }
        } else {
            assert_eq!(children.len(), 1);
            assert!(
                a.plan(&children[0].path)
                    .unwrap()
                    .dax
                    .contains("DATESYTD(Period[Day])")
            );
        }
    }
}

#[test]
fn both_precedence_orders_and_ties() {
    let mut m = model();
    let mut other = m.tables[2].clone();
    other.name = "Offset".into();
    let group = other.calculation_group.as_mut().unwrap();
    group.items = vec![CalculationItem {
        name: "Plus".into(),
        expression: Some("SELECTEDMEASURE()+5".into()),
        ..Default::default()
    }];
    m.tables.push(other);
    for (precedence, expected) in [(5, "((7)+5)*3"), (20, "((7)*3)+5"), (10, "")] {
        m.tables[3].calculation_group.as_mut().unwrap().precedence = precedence;
        let mut a = analyze_query(&m, DIRECT, &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec!["Triple", "Plus"])], false);
        if precedence == 10 {
            assert!(a.nodes.iter().all(|n| n.refusal.is_some()));
        } else {
            assert_eq!(a.nodes[1].parent, Some(0));
            assert_eq!(a.nodes[2].parent, Some(1));
            assert!(a.plan(&a.nodes[1].path).unwrap().dax.contains(expected));
        }
    }
}

#[test]
fn selected_object_not_a_same_named_override_determines_the_branch() {
    let mut m = model();
    extra(
        &mut m,
        "Special",
        "IF(ISSELECTEDMEASURE([Wrapped]),77,SELECTEDMEASURE())",
    );
    let mut a = analyze_query(&m, DIRECT, &cell(0)).unwrap();
    a.apply_items(&m, &[(0, vec!["Special"])], false);
    assert_eq!(a.nodes.len(), 1);
    assert_eq!(a.nodes[0].span.start, 0);
    assert!(
        a.plan(&a.nodes[0].path)
            .unwrap()
            .dax
            .contains("IGNORE([Wrapped])")
    );
    for q in [
        DIRECT.to_owned(),
        format!("DEFINE MEASURE Dispatch[Wrapped]=1 {DIRECT}"),
    ] {
        let mut a = analyze_query(&m, &q, &cell(0)).unwrap();
        a.apply_items(&m, &[(0, vec!["Special"])], q == DIRECT);
        assert!(a.nodes.iter().all(|n| n.refusal.is_some()));
    }
}

#[test]
fn a_refused_application_does_not_consume_its_sibling() {
    let m = model();
    let q = card(
        r#"CALCULATE([Wrapped],Scenario[Choice]="Trap")+CALCULATE([Wrapped],Scenario[Choice]="Triple")"#,
    );
    let mut a = analyze_query(&m, &q, &cell(0)).unwrap();
    let starts: Vec<_> = a
        .calls
        .iter()
        .filter(|c| c.reference == "[Wrapped]")
        .map(|c| c.start)
        .collect();
    a.apply_items(
        &m,
        &[(starts[0], vec!["Trap"]), (starts[1], vec!["Triple"])],
        false,
    );
    let children: Vec<_> = a
        .nodes
        .iter()
        .filter(|n| n.expression == "[Total Units]")
        .collect();
    assert!(children[0].refusal.is_some());
    assert!(
        a.plan(&children[1].path)
            .unwrap()
            .dax
            .contains("__dwexpanded")
    );
}
