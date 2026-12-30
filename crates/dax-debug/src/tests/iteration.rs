//! Kind: fixture. No recorded queries or model data.
use super::*;
use dax_contract::ProbeChildren;

#[test]
fn tuple_lineage_survives_filter_renames_and_summary_inputs() {
    let pairs = r#"TREATAS({("East","Kit"),("West","Box")},Dispatch[Depot],Dispatch[Sku])"#;
    let body = r#""v",SUMX(VALUES(Dispatch[Depot]),[Total Units])+7"#;
    for summary in [
        format!(
            r#"SUMMARIZECOLUMNS(Dispatch[Depot],SELECTCOLUMNS(SUMMARIZE(Dispatch,Dispatch[Depot],Dispatch[Sku]),"d",Dispatch[Depot],"s",Dispatch[Sku]),{body})"#
        ),
        format!(r#"SUMMARIZE(CALCULATETABLE(Dispatch,{pairs}),Dispatch[Depot],{body})"#),
    ] {
        let q = format!("EVALUATE {summary}");
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        assert!(node(&a, "7").refusal.is_none());
        assert_eq!(
            node(&a, "[Total Units]")
                .refusal
                .as_ref()
                .map(|d| d.code.as_str()),
            Some("probe-partial-group"),
            "{q}"
        );
    }
}

#[test]
fn summarize_extensions_depend_on_the_input() {
    let q =
        r#"EVALUATE SUMMARIZE(FILTER(Dispatch,RAND()>0.5),Dispatch[Depot],"v",SUMX(Dispatch,7))"#;
    let a = analyze(&fixture(), q, &cell(0)).unwrap();
    assert_eq!(
        node(&a, "7").refusal.as_ref().map(|d| d.code.as_str()),
        Some("probe-volatile")
    );
}

#[test]
fn independent_grain_retains_evaluation_local_filters() {
    let q = r#"EVALUATE VAR Pairs = TREATAS({("East","Kit")},Dispatch[Depot],Dispatch[Sku])
        RETURN SUMMARIZECOLUMNS(Dispatch[Depot],Pairs,"v",COUNTROWS(Dispatch))"#;
    let mut c = cell(0);
    c.row
        .insert("Dispatch[Depot]".into(), String("East".into()));
    let model = fixture();
    let a = analyze(&model, q, &c).unwrap();
    let at = a.occurrence(&node(&a, "Dispatch").path).unwrap();
    let proof = a.proof(&model, at, &c).unwrap().unwrap();
    let grain = proof.plan.dax.rsplit_once("EVALUATE ").unwrap().1;
    assert!(grain.starts_with("VAR Pairs = TREATAS("));
    assert!(grain.contains("RETURN SUMMARIZECOLUMNS(Dispatch[Depot],Pairs,"));
}

#[test]
fn period_body_has_an_independent_row_check() {
    let model = fixture();
    let q = card("SUMX(DISTINCT(Dispatch[Depot]),TOTALYTD(7,Period[Day]))");
    let a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "7").path).unwrap();
    assert!(a.nodes[at].refusal.is_none());
    let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
    let projected = proof.plan.dax.rsplit_once("EVALUATE ").unwrap().1;
    assert!(projected.contains("TOTALYTD(") && projected.contains(",Period[Day])"));
}

#[test]
fn renamed_keys_and_independent_rollups_are_not_a_hierarchy() {
    let q = r#"DEFINE
VAR CoreRows = SELECTCOLUMNS(
        SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d"),ROLLUPADDISSUBTOTAL(Dispatch[Sku],"s"),Dispatch[Rate],"v",[Boxes]),
        "Depot",Dispatch[Depot],"D1",[d],"Sku",Dispatch[Sku],"S1",[s],"Rate",Dispatch[Rate],"v",[v])
VAR H = SUMMARIZE(CoreRows,[Rate])
VAR R = SUMMARIZE(CoreRows,[Depot],[D1],[Sku],[S1])
EVALUATE H ORDER BY [Rate]
EVALUATE NATURALLEFTOUTERJOIN(R,SUBSTITUTEWITHINDEX(CoreRows,"Col",H,[Rate],ASC))"#;
    let mut c = cell(1);
    let labels = ["[Depot]", "[D1]", "[Sku]", "[S1]", "[Col]", "[v]"];
    let row = vec![
        Blank,
        Boolean(true),
        String("Kit".into()),
        Boolean(false),
        Integer(0),
        Integer(2),
    ];
    c.row.extend(
        labels
            .iter()
            .zip(&row)
            .take(4)
            .map(|(&k, v)| (k.into(), v.clone())),
    );
    c.row.insert("[Rate]".into(), Integer(1));
    let a = analyze(&fixture(), q, &c).unwrap();
    let mut sets = [
        set(&["[Rate]"], vec![vec![Integer(1)]]),
        set(&labels, vec![row]),
    ];
    assert_eq!(a.locate(&sets, &c).unwrap(), 0);
    let hierarchy = q.replace(r#""d"),ROLLUPADDISSUBTOTAL("#, r#""d","#);
    let hierarchy = analyze(&fixture(), &hierarchy, &c).unwrap();
    assert_eq!(
        hierarchy.locate(&sets, &c).unwrap_err().code,
        "probe-matrix"
    );
    sets[1].rows[0][1] = Integer(1);
    assert_eq!(a.locate(&sets, &c).unwrap_err().code, "probe-matrix");
}

const SIMPLE_MATRIX: &str = r#"DEFINE
VAR CoreRows = SUMMARIZECOLUMNS(Dispatch[Depot],Dispatch[Sku],"v",MAXX(VALUES(Dispatch[Rate]),[Total Units])+1)
VAR H = SUMMARIZE(CoreRows,Dispatch[Sku])
VAR R = SUMMARIZE(CoreRows,Dispatch[Depot])
EVALUATE H ORDER BY Dispatch[Sku]
EVALUATE NATURALLEFTOUTERJOIN(R,SUBSTITUTEWITHINDEX(CoreRows,"Col",H,Dispatch[Sku],ASC))"#;

fn matrix_cell() -> Cell {
    let mut c = cell(1);
    c.row
        .insert("Dispatch[Depot]".into(), String("East".into()));
    c.row.insert("Dispatch[Sku]".into(), String("Kit".into()));
    c
}

#[test]
fn a_qualified_reference_must_span_the_whole_alias() {
    let mut c = cell(0);
    c.column = "[Dispatch[Units]+Dispatch[Fee]]".into();
    let q = r#"EVALUATE ROW("Dispatch[Units]+Dispatch[Fee]",7,"Dispatch[Units]",9)"#;
    let a = analyze(&fixture(), q, &c).unwrap();
    assert_eq!(a.nodes[0].expression, "7");
}

#[test]
fn projected_matrix_preserves_both_axes_and_the_renamed_index() {
    let q = SIMPLE_MATRIX.replace("EVALUATE NATURAL", "EVALUATE SELECTCOLUMNS(NATURAL")
        + r#","location",Dispatch[Depot],"position",[Col],"value",[v])"#;
    let mut c = cell(1);
    c.column = "[value]".into();
    c.row.insert("[location]".into(), String("East".into()));
    c.row.insert("Dispatch[Sku]".into(), String("Kit".into()));
    let model = fixture();
    let a = analyze(&model, &q, &c).unwrap();
    let sets = [
        set(
            &["Dispatch[Sku]"],
            vec![vec![String("Box".into())], vec![String("Kit".into())]],
        ),
        set(
            &["[location]", "[position]", "[value]"],
            vec![
                vec![String("East".into()), Integer(0), Integer(5)],
                vec![String("East".into()), Integer(1), Integer(7)],
            ],
        ),
    ];
    assert_eq!(a.locate(&sets, &c).unwrap(), 1);
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    assert!(a.proof(&model, at, &c).unwrap().is_some());
    assert!(analyze(&model, &q.replace(r#","position",[Col]"#, ""), &c).is_err());
}

#[test]
fn matching_axis_includes_all_order_terms_and_directions() {
    let q = SIMPLE_MATRIX.replace(
        "EVALUATE H",
        "EVALUATE H ORDER BY Dispatch[Sku] DESC\nEVALUATE H",
    );
    let mut c = matrix_cell();
    c.result_set = 2;
    let a = analyze(&fixture(), &q, &c).unwrap();
    assert_eq!(a.visual.axis, 1);
    assert!(a.address_query().is_none());
    assert!(
        analyze(
            &fixture(),
            &q.replace(
                "[Sku]\nEVALUATE NATURAL",
                "[Sku],Dispatch[Depot]\nEVALUATE NATURAL"
            ),
            &c
        )
        .is_err()
    );
}

#[test]
fn address_witness_uses_the_header_evaluations_scope() {
    let q = SIMPLE_MATRIX
        .replace(
            "EVALUATE H ORDER BY Dispatch[Sku]",
            "EVALUATE VAR AxisAlias = H RETURN AxisAlias",
        )
        .replace(
            "EVALUATE NATURAL",
            "EVALUATE VAR LocalHeads = H RETURN NATURAL",
        )
        .replace(r#""Col",H,"#, r#""Col",LocalHeads,"#);
    let a = analyze(&fixture(), &q, &matrix_cell()).unwrap();
    let witness = a.address_query().unwrap();
    let extra = witness.strip_prefix(&q).unwrap();
    assert!(!extra.contains("LocalHeads"));
    assert_eq!(
        extra.matches("VAR AxisAlias = H RETURN AxisAlias").count(),
        3
    );
}

#[test]
fn matrix_header_without_a_visible_column_is_not_a_cell() {
    let c = matrix_cell();
    let window = SIMPLE_MATRIX.replace(
        "= SUMMARIZE(CoreRows,Dispatch[Sku])",
        "= TOPN(1,SUMMARIZE(CoreRows,Dispatch[Sku]),Dispatch[Sku],ASC)",
    );
    let a = analyze(&fixture(), &window, &c).unwrap();
    let mut sets = [
        set(&["Dispatch[Sku]"], vec![vec![String("Kit".into())]]),
        set(
            &["Dispatch[Depot]", "[Col]", "[v]"],
            vec![
                vec![String("West".into()), Blank, Blank],
                vec![String("East".into()), Integer(0), Integer(5)],
            ],
        ),
    ];
    assert_eq!(a.locate(&sets, &c).unwrap(), 1);
    for bad in [Integer(-1), Integer(1), Boolean(false)] {
        sets[1].rows[0][1] = bad;
        assert_eq!(a.locate(&sets, &c).unwrap_err().code, "probe-matrix");
    }
}

#[test]
fn matrix_shared_rollup_is_checked_across_both_axes() {
    let q = SIMPLE_MATRIX
        .replace(
            "Dispatch[Depot],Dispatch[Sku],",
            r#"ROLLUPADDISSUBTOTAL(ROLLUPGROUP(Dispatch[Depot],Dispatch[Sku]),"d"),"#,
        )
        .replace("CoreRows,Dispatch[Depot])", "CoreRows,Dispatch[Depot],[d])");
    let mut c = cell(1);
    c.row.insert("Dispatch[Depot]".into(), Blank);
    c.row.insert("Dispatch[Sku]".into(), Blank);
    c.row.insert("[d]".into(), Boolean(true));
    let a = analyze(&fixture(), &q, &c).unwrap();
    let mut sets = [
        set(&["Dispatch[Sku]"], vec![vec![Blank]]),
        set(
            &["Dispatch[Depot]", "[d]", "[Col]", "[v]"],
            vec![vec![Blank, Boolean(true), Integer(0), Integer(5)]],
        ),
    ];
    assert_eq!(a.locate(&sets, &c).unwrap(), 0);
    sets[0].rows[0][0] = String("Kit".into());
    assert_eq!(a.locate(&sets, &c).unwrap_err().code, "probe-matrix");
}

#[test]
fn independent_matrix_grain_preserves_outer_calculation_scope() {
    let q = SIMPLE_MATRIX
        .replace("EVALUATE NATURAL", "EVALUATE CALCULATETABLE(NATURAL")
        .replace("ASC))", r#"ASC)),Dispatch[Depot]="East")"#);
    let c = matrix_cell();
    let model = fixture();
    let a = analyze(&model, &q, &c).unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    let proof = a.proof(&model, at, &c).unwrap().unwrap();
    let grain = proof.plan.dax.rsplit_once("EVALUATE ").unwrap().1;
    assert!(
        grain
            .starts_with("VAR __dwproofgrain0 = (VAR __dwproofslots = COUNTROWS(SUMMARIZECOLUMNS(")
    );
    assert!(grain.ends_with(r#"RETURN CALCULATETABLE(__dwproofgrain0,Dispatch[Depot]="East")"#));
}

#[test]
fn independent_matrix_grain_retains_core_local_filters() {
    let q = SIMPLE_MATRIX
        .replace(
            "= SUMMARIZECOLUMNS",
            r#"= VAR Chosen = "East" VAR LocalFilter = TREATAS({Chosen},Dispatch[Depot]) VAR k = 2 RETURN SUMMARIZECOLUMNS"#,
        )
        .replace(r#","v""#, r#",LocalFilter,"v""#)
        .replace("+1)", "+k)");
    let c = matrix_cell();
    let model = fixture();
    let a = analyze(&model, &q, &c).unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    let proof = a.proof(&model, at, &c).unwrap().unwrap();
    let grain = proof.plan.dax.rsplit_once("EVALUATE ").unwrap().1;
    let (bindings, _) = grain.split_once("VAR __dwproofslots").unwrap();
    assert_eq!(
        bindings.split_whitespace().collect::<Vec<_>>().join(" "),
        r#"VAR Chosen = "East" VAR LocalFilter = TREATAS({Chosen},Dispatch[Depot]) VAR k = 2 RETURN"#
    );
    assert!(grain.contains("LocalFilter,") && grain.contains("[Total Units])+k"));
}

#[test]
fn iterator_input_and_body_have_separate_replay_requirements() {
    let model = fixture();
    for (function, extra, input_error, body_error) in [
        ("SUMX", "", None, None),
        ("AVERAGEX", "", None, None),
        ("MAXX", "", None, None),
        ("MINX", "", None, None),
        ("MEDIANX", "", None, None),
        ("MAXX", ",TRUE()", None, Some("probe-iterator")),
        ("MINX", ",TRUE()", None, Some("probe-iterator")),
        ("PRODUCTX", "", Some("probe-table"), Some("probe-iterator")),
    ] {
        let input = "VALUES(Dispatch[Rate])";
        let q = card(&format!(
            "{function}({input},IF(Dispatch[Rate]>5,[Total Units],0){extra})"
        ));
        let a = analyze(&model, &q, &cell(0)).unwrap();
        for (step, error) in [(input, input_error), ("[Total Units]", body_error)] {
            let path = &node(&a, step).path;
            let plan = a.plan(path);
            assert_eq!(
                plan.as_ref().err().map(|d| d.code.as_str()),
                error,
                "{q}: {step}"
            );
            if error.is_none() && step != input {
                let proof = a
                    .proof(&model, a.occurrence(path).unwrap(), &cell(0))
                    .unwrap()
                    .unwrap();
                assert!(
                    proof
                        .plan
                        .dax
                        .contains("CONCATENATEX(VALUES(Dispatch[Rate])")
                );
            }
        }
    }
}

#[test]
fn losing_a_nonwinning_color_is_not_a_complete_maximum() {
    // Original child logs from the synthetic Ink/Outlet matrix. In all
    // four cells the one-row packet and its own count pass reconstruction.
    let blue = "S4:66.108.117.101";
    let red = "S3:82.101.100";
    for (winner, high, omitted, low) in [
        (blue, 21, red, 13),
        (blue, 18, red, 5),
        (blue, 12, red, 5),
        (red, 9, blue, 7),
    ] {
        let packet = format!("Y{winner}|I{high}|!");
        let logged = format!("2:{packet}\n{omitted}|I{low}|!");
        let result = rows::Proof::compare(&String(packet), &Integer(1), Some(&logged), 0);
        assert_eq!(result.unwrap_err().code, "probe-row-proof");
    }
    let duplicate = "YS5:78.111.114.116.104|B|!";
    let original = format!("2:{duplicate}\n{}", &duplicate[1..]);
    assert!(
        rows::Proof::compare(&String(duplicate.into()), &Integer(1), Some(&original), 0).is_err()
    );
}

#[test]
fn split_filter_checks_the_consumer_not_just_the_selected_expression() {
    let model = fixture();
    let mut c = cell(0);
    c.row
        .insert("Dispatch[Depot]".into(), String("East".into()));
    for (body, step, admitted) in [
        ("COUNTROWS(Dispatch)", "Dispatch", true),
        ("SUMX(Dispatch,[Total Units])", "[Total Units]", true),
        ("MINX(Dispatch,[Total Units])", "[Total Units]", true),
        ("AVERAGEX(Dispatch,[Total Units])", "[Total Units]", true),
        ("MEDIANX(Dispatch,[Total Units])", "[Total Units]", true),
        ("MEDIANX(Dispatch,[Total Units])", "Dispatch", true),
        (
            "MEDIANX(VALUES(Dispatch[Depot]),[Total Units])",
            "[Total Units]",
            false,
        ),
        (
            "MAXX(VALUES(Dispatch[Rate]),[Total Units])",
            "[Total Units]",
            true,
        ),
        (
            "MAXX(VALUES(Dispatch[Depot]),[Total Units])",
            "VALUES(Dispatch[Depot])",
            false,
        ),
        (
            "MAXX(VALUES(Dispatch[Depot]),[Total Units])",
            "[Total Units]",
            false,
        ),
        (
            "MAXX(VALUES(Dispatch[Rate]),CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot])))",
            "[Total Units]",
            false,
        ),
        ("MAXX(VALUES(Dispatch[Rate]),[Changes])", "[Changes]", false),
        (
            "MAXX(FILTER(VALUES(Dispatch[Rate]),[Total Units]>0),[Boxes])",
            "[Boxes]",
            true,
        ),
        (
            "MAXX(FILTER(VALUES(Dispatch[Rate]),CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot]))>0),[Boxes])",
            "[Boxes]",
            false,
        ),
        (
            "MAXX(TOPN(1,VALUES(Dispatch[Rate]),[Changes],DESC),[Boxes])",
            "TOPN(1,VALUES(Dispatch[Rate]),[Changes],DESC)",
            false,
        ),
    ] {
        let q = format!(
            r#"DEFINE MEASURE Dispatch[Changes]=CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot]))
            EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],TREATAS({{("East","Kit"),("West","Box")}},Dispatch[Depot],Dispatch[Sku]),"v",{body}+7)"#
        );
        let a = analyze(&model, &q, &c).unwrap();
        assert!(node(&a, "7").refusal.is_none());
        let at = a.occurrence(&node(&a, step).path).unwrap();
        if admitted {
            assert!(a.nodes[at].refusal.is_none(), "{body}");
            let proof = a.proof(&model, at, &c).unwrap().unwrap();
            assert!(proof.plan.dax.contains("CONCATENATEX("));
            assert_eq!(proof.plan.dax.matches("TREATAS(").count(), 3);
        } else {
            assert_eq!(
                a.nodes[at].refusal.as_ref().unwrap().code,
                "probe-partial-group"
            );
        }
    }
}

#[test]
fn split_filter_replay_cannot_capture_a_query_override_inside_a_model_measure() {
    let mut model = fixture();
    model.tables[0].measures.push(Measure {
        name: "Wrapped".into(),
        expression: Some("MAXX(VALUES(Dispatch[Rate]),[Total Units])".into()),
        ..Default::default()
    });
    let q = r#"DEFINE MEASURE Dispatch[Total Units]=CALCULATE(COUNTROWS(Dispatch),REMOVEFILTERS(Dispatch[Depot]))
        EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],TREATAS({("East","Kit"),("West","Box")},Dispatch[Depot],Dispatch[Sku]),"v",[Wrapped])"#;
    let mut c = cell(0);
    c.row
        .insert("Dispatch[Depot]".into(), String("East".into()));
    let a = analyze(&model, q, &c).unwrap();
    assert_eq!(
        node(&a, "VALUES(Dispatch[Rate])")
            .refusal
            .as_ref()
            .unwrap()
            .code,
        "probe-partial-group"
    );
}

#[test]
fn selected_rollup_grain_requires_typed_flags_and_a_native_group() {
    let model = fixture();
    let q = r#"EVALUATE SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d",Dispatch[Sku],"s"),
        TREATAS({("East","Kit"),("West","Box")},Dispatch[Depot],Dispatch[Sku]),
        "v",MAXX(VALUES(Dispatch[Depot]),[Total Units]))"#;
    for (depot, sku, admitted) in [
        (false, false, true),
        (false, true, false),
        (true, true, true),
    ] {
        let mut c = cell(0);
        c.row.insert("[d]".into(), Boolean(depot));
        c.row.insert("[s]".into(), Boolean(sku));
        // A blank detail key is not a subtotal.
        c.row.insert("Dispatch[Depot]".into(), Blank);
        c.row.insert("Dispatch[Sku]".into(), Blank);
        let a = analyze(&model, q, &c).unwrap();
        let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
        assert_eq!(a.nodes[at].refusal.is_none(), admitted);
        if admitted {
            let proof = a.proof(&model, at, &c).unwrap().unwrap();
            let grain = proof.plan.dax.rsplit_once("EVALUATE ").unwrap().1;
            assert!(!grain.contains("ROLLUP"));
            assert!(grain.contains("TREATAS("));
        }
    }
}

#[test]
fn split_parent_needs_a_disjoint_child_key() {
    let model = fixture();
    for (key, admitted) in [("Rate", true), ("Sku", false), ("Depot", false)] {
        let q = format!(
            r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],"v",
            SUMX(ALL(Dispatch[Depot],Dispatch[Sku]),CALCULATE(MAXX(VALUES(Dispatch[{key}]),[Total Units]))))"#
        );
        let a = analyze(&model, &q, &cell(0)).unwrap();
        let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
        assert_eq!(a.nodes[at].refusal.is_none(), admitted);
        if admitted {
            assert!(a.proof(&model, at, &cell(0)).unwrap().is_some());
        }
    }
}

#[test]
fn conditional_variable_rows_need_independent_guards() {
    let model = fixture();
    let q = card(
        "SUMX(Dispatch,VAR x=Dispatch[Units]+7 RETURN IF(Dispatch[Fee]>0,x,IF(Dispatch[Rate]>10,x,0)))",
    );
    let a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "Dispatch[Units]+7").path).unwrap();
    let proof = a.proof(&model, at, &cell(0)).unwrap().unwrap();
    assert!(proof.plan.dax.contains(r#"(IF(Dispatch[Fee]>0,"Y","U"))=="Y" || (IF(Dispatch[Fee]>0,"U",IF(Dispatch[Rate]>10,"Y","U")))=="Y""#));
}

#[test]
fn proof_and_plan_bound_conditional_uses_and_refuse_unsupported_guards() {
    let model = fixture();
    let uses = |n| vec!["IF(Dispatch[Fee]>0,x,0)"; n].join("+");
    for (usage, planned, proven) in [
        (format!("RETURN {}", uses(16)), true, true),
        (format!("RETURN {}", uses(17)), false, false),
        ("VAR y=x RETURN y".into(), true, false),
        ("RETURN Dispatch[Fee]>0 && x>0".into(), true, true),
        ("RETURN COALESCE(Dispatch[Fee],x)".into(), true, false),
        ("RETURN SWITCH(Dispatch[Fee],1,x,0)".into(), true, false),
    ] {
        let q = card(&format!(
            "SUMX(VALUES(Dispatch[Sku]),MAXX(Dispatch,VAR x=Dispatch[Units]+7 {usage}))"
        ));
        let a = analyze(&model, &q, &cell(0)).unwrap();
        let at = a.occurrence(&node(&a, "Dispatch[Units]+7").path).unwrap();
        let plan = a.plan(&a.nodes[at].path);
        assert_eq!(plan.is_ok(), planned, "{q}: {:?}", plan.err());
        let proof = a.proof(&model, at, &cell(0));
        if proven {
            assert!(proof.unwrap().is_some(), "{q}");
        } else {
            assert_eq!(proof.err().expect(&q).code, "probe-row-proof");
        }
    }
}

#[test]
fn row_checks_bind_calculation_filters_before_transition_and_eager_initializers() {
    let model = fixture();
    for (body, step, projection) in [
        (
            "VAR x = SUMX(VALUES(Dispatch[Sku]), IF(TRUE(), [Total Units], 0)) RETURN x",
            "[Total Units]",
            "CONCATENATEX(VALUES(Dispatch[Sku])",
        ),
        (
            "CALCULATE(1,KEEPFILTERS(IF(Dispatch[Rate]>0,Dispatch[Units],0)>1))",
            "Dispatch[Units]",
            "CONCATENATEX(ALL(",
        ),
        (
            "CALCULATE(1,FILTER(Dispatch,IF(Dispatch[Rate]>0,Dispatch[Units],0)>1))",
            "Dispatch[Units]",
            "CONCATENATEX(Dispatch,",
        ),
    ] {
        let a = analyze(&model, &card(body), &cell(0)).unwrap();
        let at = a.occurrence(&node(&a, step).path).unwrap();
        a.plan(&a.nodes[at].path).unwrap();
        let proof = a.proof(&model, at, &cell(0)).unwrap().expect(body);
        assert!(proof.plan.dax.contains(projection), "{body}");
    }
    let mut c = cell(0);
    c.row.insert("Dispatch[Depot]".into(), Blank);
    c.row.insert("[d]".into(), Boolean(true));
    let q = r#"EVALUATE SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d"),
        TREATAS({"East"},Dispatch[Depot]),"v",CALCULATE([Total Units],VALUES(Dispatch[Sku])))"#;
    let a = analyze(&model, q, &c).unwrap();
    let at = a
        .occurrence(&node(&a, "VALUES(Dispatch[Sku])").path)
        .unwrap();
    a.plan(&a.nodes[at].path).unwrap();
    let proof = a.proof(&model, at, &c).unwrap().unwrap();
    assert!(
        proof
            .plan
            .dax
            .contains("CONCATENATEX(VALUES(Dispatch[Sku])")
    );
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
fn constructor_selection_is_not_the_first_row_or_a_coerced_value() {
    let model = fixture();
    let mut c = cell(0);
    c.column = "[Value]".into();
    let q = "EVALUATE {[Total Units],0}";
    let mut a = analyze(&model, q, &c).unwrap();
    let base = [set(&["[Value]"], vec![vec![Integer(0)], vec![Integer(21)]])];
    let mut evidence = base.to_vec();
    evidence.push(set(&["[__dwmember]"], vec![vec![Integer(21)]]));
    a.check_address(&base, &evidence).unwrap();
    assert_eq!(a.locate(&base, &c).unwrap(), 1);
    let plan = a.plan(&node(&a, "SUM ( Dispatch[Units] )").path).unwrap();
    assert!(plan.dax.contains("CROSSJOIN({[Total Units],0},ROW("));
    let mut actual = [set(
        &[
            "[Value]",
            "[__dwvalue]",
            "[__dwreached]",
            "[__dwroot]",
            "[__dwsentinel]",
            "[__dwrebuilt]",
        ],
        [0, 21]
            .into_iter()
            .map(|v| vec![v, 21, 1, 21, 7, 21].into_iter().map(Integer).collect())
            .collect(),
    )];
    assert_eq!(
        plan.compare(&base, &actual, &c, 1).unwrap(),
        Scalar(Integer(21))
    );
    actual[0].rows[0][0] = Integer(1);
    assert_eq!(
        plan.compare(&base, &actual, &c, 1).unwrap_err().code,
        "probe-changed"
    );
    let mut damaged = base.clone();
    damaged[0].rows[1][0] = String("21".into());
    assert_eq!(
        a.locate(&damaged, &c).unwrap_err().code,
        "probe-constructor"
    );
    damaged[0].rows[1][0] = Integer(21);
    damaged[0].rows[0][0] = Integer(21);
    assert_eq!(a.locate(&damaged, &c).unwrap_err().code, "probe-ambiguous");
    assert!(analyze(&model, "EVALUATE {[Total Units],[Billed]}", &c).is_err());
    c.column = "[Value2]".into();
    let tuple = analyze(&model, "EVALUATE {(1,0),(2,[Total Units])}", &c).unwrap();
    assert!(
        tuple
            .address_query()
            .unwrap()
            .contains("\"__dwmember\",[Total Units]")
    );
    c.column = "[Value]".into();
    let rows = analyze(&model, "EVALUATE {MAXX(Dispatch,Dispatch[Rate]),0}", &c).unwrap();
    let at = rows
        .occurrence(&node(&rows, "Dispatch[Rate]").path)
        .unwrap();
    assert!(rows.proof(&model, at, &c).unwrap().is_some());
}

#[test]
fn unordered_headers_need_an_independent_bijection_even_when_cells_tie() {
    let q = r#"DEFINE
VAR CoreRows = SUMMARIZECOLUMNS(Dispatch[Depot],Dispatch[Sku],"v",[Total Units])
VAR H = SUMMARIZE(CoreRows,Dispatch[Sku])
VAR R = SUMMARIZE(CoreRows,Dispatch[Depot])
EVALUATE H
EVALUATE NATURALLEFTOUTERJOIN(R,SUBSTITUTEWITHINDEX(CoreRows,"Col",H,Dispatch[Sku],DESC))"#;
    let mut c = cell(1);
    c.row
        .insert("Dispatch[Depot]".into(), String("East".into()));
    c.row.insert("Dispatch[Sku]".into(), String("Kit".into()));
    let mut a = analyze(&fixture(), q, &c).unwrap();
    let check = a.address_query().unwrap();
    assert!(check.contains("EVALUATE H ORDER BY Dispatch[Sku] DESC"));
    let headers = set(
        &["Dispatch[Sku]"],
        vec![vec![String("Box".into())], vec![String("Kit".into())]],
    );
    let base = [
        headers.clone(),
        set(
            &["Dispatch[Depot]", "[Col]", "[v]"],
            vec![
                vec![String("East".into()), Integer(0), Integer(5)],
                vec![String("East".into()), Integer(1), Integer(5)],
            ],
        ),
    ];
    assert_eq!(a.locate(&base, &c).unwrap_err().code, "probe-matrix");
    let mut sorted = headers;
    sorted.rows.reverse();
    let mut evidence = base.to_vec();
    evidence.push(sorted);
    evidence.push(set(
        &["[__dwkey0]", "[__dwindex]"],
        vec![
            vec![String("Kit".into()), Integer(0)],
            vec![String("Box".into()), Integer(1)],
        ],
    ));
    for (s, column, value) in [
        (3, 0, String("Box".into())),
        (3, 1, Integer(1)),
        (2, 0, String("Box".into())),
        (0, 0, Blank),
    ] {
        let mut damaged = evidence.clone();
        damaged[s].rows[0][column] = value;
        assert!(a.check_address(&base, &damaged).is_err());
    }
    a.check_address(&base, &evidence).unwrap();
    assert_eq!(a.locate(&base, &c).unwrap(), 0);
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
fn complete_row_packets_bound_nested_counts_and_charge_every_result() {
    let model = fixture();
    let q = card("MAXX(VALUES(Dispatch[Depot]),CALCULATE(SUMX(VALUES(Dispatch[Sku]),1)))");
    let a = analyze(&model, &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "1").path).unwrap();
    let plan = a.build_bounded(&[at], false, 1, 6).unwrap();
    let proof = a
        .proof_bounded(&model, at, &cell(0), 12, 2)
        .unwrap()
        .unwrap();
    for query in [&plan.dax, &proof.plan.dax] {
        assert!(
            query.contains(
                "SUMX(VALUES(Dispatch[Depot]),1+(CALCULATE(COALESCE(COUNTROWS(VALUES(Dispatch[Sku])"
            ),
            "{query}"
        );
        assert!(query.contains("<= 6"));
        dax_live::Query::prepare(dax_live::Dax::Query(query), &dax_live::Edits::default()).unwrap();
    }
    assert_eq!(plan.dax.matches(r#",6,"|",FALSE())"#).count(), 2);
    assert!(plan.dax.contains("__dwfits)"));
    let sets = [set(
        &["[__dwvalue]", "[__dwproof]"],
        vec![
            vec![
                String("YI2|I1|1:YI1^I1^!|!".into()),
                String("1:YI2|I1|1:YI1^I1^!|!".into()),
            ],
            vec![String("YI3|B|0:Y|!".into()), String("1:YI3|B|0:Y|!".into())],
        ],
    )];
    assert_eq!(plan.packet_rows(&sets), 3);
    assert_eq!(proof.packet_rows(&sets), 3);
    let base = [set(&["[v]"], vec![vec![Integer(1)]])];
    let overflow = [set(
        &["[v]", "[__dwproof]"],
        vec![vec![Integer(1), String(replay::OVERFLOW.into())]],
    )];
    assert_eq!(
        proof.evidence(&base, &overflow, 0).unwrap_err().code,
        "probe-row-limit"
    );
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
fn iterator_initializer_needs_a_direct_eager_use_in_its_own_scope() {
    let model = fixture();
    let init = "SUMX(VALUES(Dispatch[Depot]),CALCULATE(MAXX(VALUES(Dispatch[Sku]),[Total Units])))";
    for (usage, verified) in [("n+1", true), ("n", true), ("IF([Billed]>0,n,0)", false)] {
        let q = card(&format!("VAR n={init} RETURN {usage}"));
        let a = analyze(&model, &q, &cell(0)).unwrap();
        let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
        let proof = a.proof(&model, at, &cell(0));
        if verified {
            let dax = proof.unwrap().unwrap().plan.dax;
            assert!(dax.contains("CONCATENATEX(VALUES(Dispatch[Depot])"));
            assert!(dax.contains("CALCULATE(FORMAT(COALESCE(COUNTROWS(VALUES(Dispatch[Sku])"));
        } else {
            assert_eq!(proof.err().unwrap().code, "probe-row-proof");
        }
    }
}

#[test]
fn third_level_preserves_ancestry_even_when_every_maximum_is_unchanged() {
    let model = fixture();
    let body = "MAXX(VALUES(Dispatch[Units]),CALCULATE(SUMX(VALUES(Dispatch[Depot]),CALCULATE(MAXX(VALUES(Dispatch[Rate]),[Total Units])))))";
    let a = analyze(&model, &card(body), &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    let plan = a.build(&[at], false, 2).unwrap();
    let base = [set(&["[v]"], vec![vec![Integer(4)]])];
    let packet = "YI1|I4|2:YS1:65~I4~2:YI5^I4^!;I8^B^!~!#S1:66~B~0:Y~!|!";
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
            Integer(4),
            String(packet.into()),
            Integer(1),
            Integer(4),
            Integer(7),
            Integer(4),
            Integer(1),
        ]],
    )];
    let reference = "1:YI1|I4|2:YS1:66~B~0:Y~!#S1:65~I4~2:YI8^B^!;I5^I4^!~!|!";
    let run = |other: &str| plan.compare_with(&base, &actual, &cell(0), 0, Some(other));
    let replay::Answer::Rows(_, info, _) = run(reference).unwrap().pop().unwrap().value.unwrap()
    else {
        panic!()
    };
    assert!(!info.truncated);
    let clipped = a.build(&[at], false, 1).unwrap();
    assert_eq!(
        clipped
            .single(&base, &actual, &cell(0), 0, Some(reference))
            .unwrap_err()
            .code,
        "probe-row-limit"
    );
    assert_eq!(rows::proof_size(reference), 5);
    let mut empty = actual.clone();
    empty[0].rows[0][1] = String("YI1|B|0:Y|!".into());
    let answer = plan
        .single(&base, &empty, &cell(0), 0, Some("1:YI1|B|0:Y|!"))
        .unwrap();
    let mut selected = a.nodes[at].clone();
    answer.publish(&mut empty[0], &mut selected, 0, 0, "[v]".into());
    assert_eq!(
        selected.replay.unwrap().column.as_deref(),
        Some("[__dwvalue]")
    );
    let ProbeChildren::Reached { rows, .. } = &info.children.unwrap()[0] else {
        panic!()
    };
    assert_eq!(rows.row_count, 2);
    let ProbeChildren::Reached { data, rows } = &rows.children.as_ref().unwrap()[0] else {
        panic!()
    };
    assert_eq!(rows.row_count, 2);
    assert_eq!(
        data.rows,
        [vec![Integer(5), Integer(4)], vec![Integer(8), Blank]]
    );
    for (from, to) in [
        ("I8^B", "I5^B"),
        ("I8^B", "I8^I0"),
        ("I8^B", "I8^U"),
        ("S1:66", "S1:65"),
        ("0:Y", "U"),
        ("I8^B^!;", ""),
        ("I1|I4", "I2|I4"),
    ] {
        assert!(run(&reference.replace(from, to)).is_err());
    }
    for (invalid, code) in [
        (
            body.replace("VALUES(Dispatch[Depot])", "Dispatch"),
            "probe-iterator",
        ),
        (
            format!("MAXX(VALUES(Dispatch[Fee]),{body})"),
            "probe-iterator",
        ),
        (
            body.replace(
                "VALUES(Dispatch[Depot])",
                "ALL(Dispatch[Depot],Dispatch[Sku])",
            ),
            "probe-partial-group",
        ),
    ] {
        let q = card(&invalid).replace("TREATAS", "Dispatch[Depot],TREATAS");
        let other = analyze(&model, &q, &cell(0)).unwrap();
        assert_eq!(
            node(&other, "[Total Units]").refusal.as_ref().unwrap().code,
            code
        );
    }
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
    let replay::Answer::Rows(set, info, column) =
        run(reference).unwrap().pop().unwrap().value.unwrap()
    else {
        panic!()
    };
    assert!(info.truncated && set.rows.len() == 1);
    assert_eq!(column.as_deref(), Some("[__dwvalue]"));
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

const EVIDENCE: &str = "3:YI2|I1|!\nI4|I1|!\nI2|I1|!";

fn verify_rows(
    queries: u32,
    rows: u32,
    evidence: Value,
    changed: bool,
) -> (
    std::result::Result<replay::Answer, verify::Failure>,
    (u32, u32),
) {
    use dax_contract::Budget;
    use dax_live::{Edits, Runner};
    let model = fixture();
    let cell = cell(0);
    let q = card(r#"SUMX(SELECTCOLUMNS(Dispatch,"@u",Dispatch[Units]),1)"#);
    let a = analyze(&model, &q, &cell).unwrap();
    let at = a.occurrence(&node(&a, "1").path).unwrap();
    let base = [set(&["[v]"], vec![vec![Integer(3)]])];
    let proof = set(&["[v]", "[__dwproof]"], vec![vec![Integer(3), evidence]]);
    let names = ["value", "reached", "root", "sentinel", "rebuilt", "count"]
        .map(|label| format!("[__dwp{at}_{label}]"));
    let labels: Vec<_> = std::iter::once("[v]")
        .chain(names.iter().map(|s| s.as_str()))
        .collect();
    let probe = set(
        &labels,
        vec![vec![
            Integer(3),
            String("YI4|I1|!\nI2|I1|!\nI2|I1|!".into()),
            Integer(1),
            Integer(3),
            Integer(7),
            Integer(3),
            Integer(3),
        ]],
    );
    let budget = Budget {
        queries,
        rows,
        ..EXPLAIN_BUDGET
    };
    let mut runner = Runner::new(budget);
    let subject = verify::Subject {
        analysis: a,
        model: &model,
        edited: false,
        edits: Edits::default(),
    };
    let limits = Limits {
        budget,
        row_limit: 1,
    };
    let step = verify::Step::Explain(&[at], &base);
    let result = subject
        .verify(&mut runner, limits, &cell, 0, step, &mut |r, query, _| {
            r.charge_usage(Budget {
                queries: 1,
                rows: 1,
                time_ms: 0,
            })
            .unwrap();
            if changed && r.report().used.queries == 2 {
                return Err(error("probe-snapshot", "The model changed during replay."));
            }
            let reply = if query.dax().contains("__dwproof") {
                &proof
            } else {
                &probe
            };
            Ok(vec![reply.clone()])
        })
        .map(|(_, mut samples)| samples.pop().unwrap().value.unwrap());
    let used = runner.report().used;
    (result, (used.queries, used.rows))
}

#[test]
fn verification_limits_and_charges_packets_on_unselected_visual_rows() {
    use dax_contract::Budget;
    use dax_live::{Edits, Runner};
    let model = fixture();
    let mut c = cell(0);
    c.row
        .insert("Dispatch[Depot]".into(), String("East".into()));
    let base = [set(
        &["Dispatch[Depot]", "[v]"],
        vec![
            vec![String("East".into()), Integer(2)],
            vec![String("West".into()), Integer(2)],
        ],
    )];
    for (body, copies) in [("1", 1), ("IF(TRUE(),1,0)", 2)] {
        let q = format!(
            r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],"v",SUMX(VALUES(Dispatch[Units]),{body}))"#
        );
        let analysis = analyze(&model, &q, &c).unwrap();
        let at = analysis.occurrence(&node(&analysis, "1").path).unwrap();
        let subject = verify::Subject {
            analysis,
            model: &model,
            edited: false,
            edits: Edits::default(),
        };
        let budget = Budget {
            queries: copies,
            rows: 6 * copies,
            ..EXPLAIN_BUDGET
        };
        let mut runner = Runner::new(budget);
        let (_, samples) = subject
            .verify(
                &mut runner,
                budget.into(),
                &c,
                0,
                verify::Step::Explain(&[at], &base),
                &mut |r, query, _| {
                    let mut reply = base[0].clone();
                    let packet = "YI1|I1|!\nI2|I1|!";
                    let fields = if query.dax().contains("__dwproof") {
                        assert!(query.dax().contains("<= 2"));
                        vec![("[__dwproof]".to_string(), String(format!("2:{packet}")))]
                    } else {
                        assert!(query.dax().contains(r#",2,"|",FALSE())"#));
                        [
                            ("value", String(packet.into())),
                            ("reached", Integer(1)),
                            ("root", Integer(2)),
                            ("sentinel", Integer(7)),
                            ("rebuilt", Integer(2)),
                            ("count", Integer(2)),
                        ]
                        .into_iter()
                        .map(|(name, value)| (format!("[__dwp{at}_{name}]"), value))
                        .collect()
                    };
                    for (name, value) in fields {
                        reply.columns.push(Column {
                            name,
                            node_id: None,
                        });
                        for row in &mut reply.rows {
                            row.push(value.clone());
                        }
                    }
                    r.charge_usage(Budget {
                        queries: 1,
                        rows: 2,
                        time_ms: 0,
                    })
                    .unwrap();
                    Ok(vec![reply])
                },
            )
            .unwrap();
        assert!(samples[0].value.is_ok());
        assert_eq!(runner.report().used.rows, budget.rows);
    }
}

#[test]
fn verification_charges_both_complete_bags_and_checks_duplicates_before_clipping() {
    let (answer, used) = verify_rows(2, 8, String(EVIDENCE.into()), false);
    let replay::Answer::Rows(set, info, _) = answer.unwrap() else {
        panic!()
    };
    assert!(info.truncated && set.rows.len() == 1);
    assert_eq!(used, (2, 8));

    let changed = String(EVIDENCE.replacen("I2", "I4", 1));
    let (answer, used) = verify_rows(2, 8, changed, false);
    assert!(matches!(answer, Err(verify::Failure::Comparison(d)) if d.code == "probe-row-proof"));
    assert_eq!(used, (2, 8));
    let (answer, used) = verify_rows(2, 8, Blank, false);
    assert!(matches!(answer, Err(verify::Failure::Failed(d)) if d.code == "probe-row-count"));
    assert_eq!(used, (1, 1));
}

#[test]
fn verification_distinguishes_exhaustion_from_a_bag_that_does_not_fit() {
    use verify::Failure::*;
    let (answer, used) = verify_rows(2, 8, String(replay::OVERFLOW.into()), false);
    assert!(matches!(answer, Err(Failed(d)) if d.code == "explain-budget"));
    assert_eq!(used, (1, 1));
    for (queries, rows) in [(1, 8), (2, 2)] {
        let (answer, used) = verify_rows(queries, rows, String(EVIDENCE.into()), false);
        assert!(matches!(answer, Err(Exhausted(d)) if d.code == "explain-budget"));
        assert_eq!(used, (0, 0));
    }
    for (rows, charged) in [(3, 1), (7, 4)] {
        let (answer, used) = verify_rows(2, rows, String(EVIDENCE.into()), false);
        assert!(matches!(answer, Err(Failed(d)) if d.code == "explain-budget"));
        assert_eq!(used, (1, charged));
    }
}

#[test]
fn model_change_after_proof_aborts_instead_of_refusing_one_step() {
    let (answer, used) = verify_rows(2, 8, String(EVIDENCE.into()), true);
    assert!(matches!(answer, Err(verify::Failure::Abort(d)) if d.code == "probe-snapshot"));
    assert_eq!(used, (2, 5));
}

#[cfg(feature = "live-tests")]
mod live;
