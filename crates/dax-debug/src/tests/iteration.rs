//! Kind: fixture. No recorded queries or model data.
use super::*;
use dax_contract::ProbeChildren;

#[test]
fn conditional_variable_rows_need_independent_guards() {
    let model = fixture();
    let q = card(
        "SUMX(Dispatch,VAR x=Dispatch[Units]+7 RETURN IF(Dispatch[Fee]>0,x,IF(Dispatch[Rate]>10,x,0)))",
    );
    let a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "Dispatch[Units]+7").path).unwrap();
    let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
    assert!(proof.plan.dax.contains("Dispatch[Fee]>0"));
    assert!(proof.plan.dax.contains("Dispatch[Rate]>10"));
    assert!(proof.plan.dax.contains("\"U\""));
}

#[test]
fn nested_parents_require_unique_keys_and_keep_filters() {
    let model = fixture();
    for (table, allowed) in [
        ("DISTINCT(Dispatch[Depot])", true),
        ("ALL(Dispatch[Depot],Dispatch[Sku])", true),
        ("SUMMARIZE(Dispatch,Dispatch[Depot],Dispatch[Sku])", true),
        (
            "TOPN(1,CALCULATETABLE(VALUES(Dispatch[Depot]),ALL(Dispatch[Sku])),Dispatch[Depot],ASC)",
            true,
        ),
        (
            "FILTER(VALUES(Dispatch[Depot]),Dispatch[Depot]<>\"West\")",
            true,
        ),
        ("FILTER(Dispatch,Dispatch[Units]>0)", false),
        ("TOPN(2,ALL(Dispatch),Dispatch[Rate],DESC)", false),
        ("VALUES(Dispatch)", false),
    ] {
        let q = card(&format!(
            "SUMX({table},MAXX(VALUES(Dispatch[Sku]),[Total Units]))"
        ));
        let a = analyze(&model, &q, &cell(0)).unwrap();
        let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
        assert_eq!(a.nodes[at].refusal.is_none(), allowed, "{table}");
        if allowed {
            let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
            assert!(proof.plan.dax.contains(&format!("CONCATENATEX({table},")));
        }
    }
}

#[test]
fn nested_minimum_keeps_parent_keys_together_at_every_level() {
    let model = fixture();
    let q = card(
        "SUMX(SUMMARIZE(Dispatch,Dispatch[Depot],Dispatch[Sku]),CALCULATE(MINX(VALUES(Dispatch[Rate]),[Total Units])))",
    );
    let a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    assert!(a.nodes[at].refusal.is_none());
    let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
    assert!(
        proof
            .plan
            .dax
            .contains("CALCULATE(FORMAT(COALESCE(COUNTROWS(VALUES(Dispatch[Rate])")
    );
    let split = q.replace(
        "TREATAS",
        "ROLLUPADDISSUBTOTAL(Dispatch[Depot],\"d\",Dispatch[Sku],\"s\"),TREATAS",
    );
    let a = analyze(&model, &split, &cell(0)).unwrap();
    assert_eq!(
        node(&a, "[Total Units]").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
}

#[test]
fn matrix_tuple_must_share_one_flag_at_every_grain() {
    let atomic = MATRIX
        .replace(
            r#"Period[Month],"m",Period[Sequence],"n""#,
            r#"ROLLUPGROUP(Period[Month],Period[Sequence]),"n""#,
        )
        .replace("[m],1,", "")
        .replace("[m],ASC,", "")
        .replace("[m],", "");
    let mut c = cell(1);
    let model = fixture();
    let a = analyze(&model, &atomic, &c).unwrap();
    assert!(node(&a, "5").refusal.is_none());
    for key in a.visual.keys.iter().chain(&a.visual.secondary) {
        c.row.insert(
            key.clone(),
            if key.starts_with('[') {
                Boolean(true)
            } else {
                Blank
            },
        );
    }
    let base = [
        set(
            &["Period[Month]", "Period[Sequence]", "[n]"],
            vec![vec![String("May".into()), Blank, Boolean(true)]],
        ),
        set(&["[v]"], vec![]),
    ];
    assert_eq!(a.locate(&base, &c).unwrap_err().code, "probe-matrix");
    for q in [
        MATRIX.to_owned(),
        atomic.replace(
            "Period[Month],Period[Sequence])\nVAR GroupsOut",
            "Period[Month],Dispatch[Sku])\nVAR GroupsOut",
        ),
    ] {
        let split = analyze(&model, &q, &c).unwrap();
        assert_eq!(
            node(&split, "5").refusal.as_ref().unwrap().code,
            "probe-partial-group"
        );
        assert!(node(&split, "[Boxes]").refusal.is_none());
    }
}

#[test]
fn table_inputs_need_closed_bindings_and_keep_the_original_domain() {
    let model = fixture();
    for (table, allowed) in [
        ("ALL(Dispatch[Sku],Dispatch[Depot])", true),
        ("ALL(Dispatch[Sku],Period[Month])", false),
        ("TOPN(1,Dispatch,RAND())", false),
        ("SUMMARIZE(Dispatch,Dispatch[Sku])", true),
        (r#"SUMMARIZE(Dispatch,Dispatch[Sku],"v",[Boxes])"#, false),
        (
            r#"SELECTCOLUMNS(Dispatch,"a",Dispatch[Sku],"A",Dispatch[Depot])"#,
            false,
        ),
        (r#"ADDCOLUMNS(VALUES(Dispatch[Depot]),"@x",[Boxes])"#, true),
        (r#"SELECTCOLUMNS(Dispatch,"@x",Dispatch[Sku]&"")"#, true),
        (
            "CROSSJOIN(VALUES(Dispatch[Sku]),VALUES(Dispatch[Sku]))",
            false,
        ),
        ("CALENDAR(DATE(2025,1,1),DATE(2025,2,1))", true),
    ] {
        let q = card(&format!("SUMX({table},42)"));
        let a = analyze(&model, &q, &cell(0)).unwrap();
        for expr in [table, "42"] {
            let selected = node(&a, expr);
            assert_eq!(selected.refusal.is_none(), allowed, "{table}: {expr}");
            if allowed {
                let at = a.occurrence(&selected.path).unwrap();
                let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
                assert!(proof.plan.dax.contains(&format!("CONCATENATEX({table},")));
            }
        }
    }
}

#[test]
fn verifier_rebinds_the_selected_occurrence_not_the_companion() {
    let model = fixture();
    let q = card("SUMX(VALUES(Dispatch[Depot]),MAXX(VALUES(Dispatch[Sku]),[Total Units]))");
    let mut a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    a.nodes[at].expression = "COALESCE([Total Units],0)".into();
    let primary = a.build(&[at], false, 1).unwrap();
    assert!(primary.dax.contains("COALESCE([Total Units],0)"));
    let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
    assert!(!proof.plan.dax.contains("COALESCE([Total Units],0)"));
    assert!(
        proof
            .plan
            .dax
            .contains("CONCATENATEX(VALUES(Dispatch[Sku])")
    );
    assert!(!proof.plan.dax.contains("TOCSV"));
}

#[test]
fn equality_includes_subtrees_empty_parents_and_skips_before_display() {
    let model = fixture();
    let q = card("SUMX(VALUES(Dispatch[Depot]),MAXX(VALUES(Dispatch[Sku]),[Total Units]))");
    let a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    let plan = a.build(&[at], false, 1).unwrap();
    let base = [set(&["[v]"], vec![vec![Integer(3)]])];
    let packet = "YS1:65|B|0:Y|!\nS1:66|I3|3:YS1:97^I3^!;S1:98^B^!;S1:98^B^!|!";
    let actual = [set(
        &[
            "[v]",
            "[__dwvalue]",
            "[__dwreached]",
            "[__dwroot]",
            "[__dwsentinel]",
            "[__dwrebuilt]",
            "[__dwcount]",
        ],
        vec![vec![
            Integer(3),
            String(packet.into()),
            Integer(1),
            Integer(3),
            Integer(7),
            Integer(3),
            Integer(2),
        ]],
    )];
    let run = |evidence: &str| plan.compare_with(&base, &actual, &cell(0), 0, Some(evidence));
    assert!(plan.compare(&base, &actual, &cell(0), 0).is_err());
    let reference = "2:YS1:66|I3|3:YS1:98^B^!;S1:97^I3^!;S1:98^B^!|!\nS1:65|B|0:Y|!";
    let replay::Answer::Rows(set, info) = run(reference).unwrap().pop().unwrap().value.unwrap()
    else {
        panic!()
    };
    assert!(info.truncated && set.rows.len() == 1);
    let children = info.children.unwrap();
    assert!(
        matches!(&children[..], [ProbeChildren::Reached { data, rows }] if data.rows.is_empty() && rows.row_count == 0)
    );
    for (from, to) in [
        ("98^B", "97^B"),
        ("^B", "^I0"),
        ("^B", "^U"),
        ("^B", "^S0:"),
        ("^I3", "^C3.0000"),
        ("0:Y", "U"),
        ("S1:66", "S1:65"),
        ("3:Y", "2:Y"),
    ] {
        assert!(run(&reference.replacen(from, to, 1)).is_err());
    }
}

#[cfg(feature = "live-tests")]
mod live;
