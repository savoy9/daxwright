//! Kind: fixture. Invented dispatch calendar, projections and rowsets only.
use super::*;
use dax_contract::{
    Column, ResultSet,
    Value::{self, *},
};
use dax_model::{CalculationGroup, CalculationItem, DataType, Measure, Mode, Table};
use replay::Answer::Scalar;

#[cfg(feature = "live-tests")]
mod everyday;
mod items;
mod iteration;
#[cfg(feature = "live-tests")]
mod random;

pub(super) fn fixture() -> Model {
    let table = std::fs::read_to_string(
        "../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition/tables/Dispatch.tmdl",
    )
    .unwrap();
    let load = dax_model::load_tmdl([("Dispatch.tmdl", table.as_str())]);
    assert!(!load.has_errors());
    let mut m = load.model;
    let dispatch = &mut m.tables[0];
    dispatch.measures.push(Measure {
        name: "Boxes".into(),
        expression: Some("COUNTROWS(Dispatch)".into()),
        ..Default::default()
    });
    let columns = [
        ("Month", DataType::String),
        ("Sequence", DataType::Int64),
        ("Day", DataType::DateTime),
        ("Closed", DataType::Boolean),
    ]
    .into_iter()
    .map(|(name, typ)| dax_model::Column {
        name: name.into(),
        data_type: Some(typ),
        sort_by_column: (name == "Month").then(|| "Sequence".into()),
        ..Default::default()
    })
    .collect();
    let partitions = dispatch.partitions.clone();
    m.tables.push(Table {
        name: "Period".into(),
        columns,
        partitions,
        ..Default::default()
    });
    m
}

pub(super) fn cell(result_set: u32) -> Cell {
    Cell {
        result_set,
        column: "[v]".into(),
        row: Default::default(),
    }
}
pub(super) fn card(body: &str) -> std::string::String {
    format!(
        r#"DEFINE MEASURE Dispatch[Look] = {body}
EVALUATE SUMMARIZECOLUMNS(TREATAS({{"East"}},Dispatch[Depot]),"v",IGNORE([Look]))"#
    )
}
fn refused(m: &Model, q: &str, code: &str) {
    let d = analyze(m, q, &cell(0)).err().expect("unexpected admission");
    assert_eq!(d.code, code, "{d:?}");
}

#[test]
fn visible_schema_can_explain_inline_dax_but_not_unreadable_bodies() {
    let mut live = dax_live::LiveModel {
        model: fixture(),
        unavailable: vec!["TMSCHEMA_MODEL"],
    };
    for table in &mut live.model.tables {
        table.partitions.clear();
        for column in &mut table.columns {
            column.data_type = None;
        }
        for measure in &mut table.measures {
            measure.expression = None;
        }
    }
    let inline = "EVALUATE ROW(\"v\", SUM(Dispatch[Units]) + 1)";
    assert!(execute::setup(&live, inline, &cell(0), None).is_ok());
    let missing = execute::setup(&live, "EVALUATE ROW(\"v\", [Total Units])", &cell(0), None)
        .err()
        .unwrap();
    assert!(missing.message.contains("Measure expression unavailable"));
    let partial = execute::setup(&live, &card("[Total Units]+1"), &cell(0), None).unwrap();
    for expression in ["[Total Units]+1", "IF([Total Units]>0,1,0)"] {
        let subject = execute::setup(&live, &card(expression), &cell(0), None).unwrap();
        let root = node(&subject.analysis, expression)
            .refusal
            .as_ref()
            .unwrap();
        assert!(root.message.contains("Write"), "{root:?}");
        if expression.starts_with("IF") {
            assert!(
                node(&subject.analysis, "1")
                    .refusal
                    .as_ref()
                    .unwrap()
                    .message
                    .contains("Write")
            );
        }
    }
    assert!(
        node(&partial.analysis, "[Total Units]")
            .refusal
            .as_ref()
            .unwrap()
            .message
            .contains("Write")
    );
    assert!(node(&partial.analysis, "1").refusal.is_none());
    live.model.tables[1].calculation_group = Some(Default::default());
    let group = execute::setup(&live, inline, &cell(0), None).err().unwrap();
    assert!(group.message.contains("calculation item"));
}

fn node<'a>(a: &'a Analysis, expression: &str) -> &'a ProbeNode {
    a.nodes()
        .iter()
        .find(|n| n.expression == expression)
        .expect("missing node")
}

#[test]
fn computed_query_columns_follow_only_their_own_value_dependencies() {
    for q in [
        r#"EVALUATE SELECTCOLUMNS(ROW("noise",RAND(),"x",7),"v",[noise]*0+[x])"#,
        r#"EVALUATE SELECTCOLUMNS(SELECTCOLUMNS(ROW("n",RAND()),"noise",[n],"x",7),"v",[noise]*0+[x])"#,
    ] {
        let a = analyze(&fixture(), q, &cell(0)).unwrap();
        assert_eq!(
            node(&a, "[noise]").refusal.as_ref().unwrap().code,
            "probe-volatile"
        );
        assert!(a.plan(&node(&a, "[x]").path).is_ok());
    }
}

#[test]
fn branch_guards_follow_model_and_query_functions() {
    let mut m = fixture();
    m.functions.push(dax_model::Function {
        name: "M.Random".into(),
        expression: Some("(x) => RANDBETWEEN(0,1)".into()),
        ..Default::default()
    });
    let mut stable_model = m.clone();
    stable_model.functions[0].expression = Some("(x) => x+1".into());
    for q in [
        card("M.Random(0)=0 && [Total Units]>1000"),
        r#"DEFINE FUNCTION M.Noise = (x) => RANDBETWEEN(0,1)
        EVALUATE ROW("v",M.Noise(0)=0 && [Total Units]>1000)"#
            .to_string(),
    ] {
        let a = analyze(&m, &q, &cell(0)).unwrap();
        assert_eq!(
            node(&a, "[Total Units]").refusal.as_ref().unwrap().code,
            "probe-volatile"
        );
        let stable = analyze(
            &stable_model,
            &q.replace("RANDBETWEEN(0,1)", "x+1"),
            &cell(0),
        )
        .unwrap();
        assert!(node(&stable, "[Total Units]").refusal.is_none());
        let measure = stable
            .occurrence(&node(&stable, "[Total Units]").path)
            .unwrap();
        assert!(!stable.unclassified.contains(&measure), "{q}");
    }
}

#[test]
fn function_steps_keep_their_source_and_each_calls_bindings() {
    let text = "function 'Lab.Inner' = (amount : INT64 VAL) => amount * 0";
    let mut model = fixture();
    model.functions = dax_model::load_tmdl([("functions.tmdl", text)])
        .model
        .functions;
    let q = r#"DEFINE FUNCTION Lab.Wrap = (n : NUMERIC EXPR) => Lab.Inner(n)
            EVALUATE ROW("v",Lab.Wrap(2.8)+Lab.Wrap(7))"#;
    let a = analyze(&model, q, &cell(0)).unwrap();
    let calls: Vec<_> = a
        .nodes
        .iter()
        .filter(|n| n.expression == "Lab.Inner(n)")
        .collect();
    let uses: Vec<_> = a
        .nodes
        .iter()
        .filter(|n| n.expression == "amount")
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(uses.len(), 2);
    assert_ne!(uses[0].path, uses[1].path);
    for (i, arg) in ["2.8", "7"].into_iter().enumerate() {
        let call = calls[i];
        assert_eq!(call.span.source, Source::Dax);
        assert_eq!(
            &q[call.span.start as usize..call.span.end as usize],
            "Lab.Inner(n)"
        );
        assert_eq!(a.nodes[call.parent.unwrap()].bindings[0].argument, arg);
        assert_eq!(call.bindings[0].argument, "n");
        let step = uses[i];
        assert_eq!(step.bindings[0].parameter, "amount : INT64 VAL");
        assert_eq!(
            step.span.source,
            Source::Tmdl {
                path: "functions.tmdl".into()
            }
        );
        assert_eq!(
            &text[step.span.start as usize..step.span.end as usize],
            "amount"
        );
        let p = a.plan(&step.path).unwrap();
        assert!(p.dax.contains("(amount : INT64 VAL) =>\namount\n"));
        assert!(p.dax.contains("(n : NUMERIC EXPR) =>"));
        assert!(p.dax.contains(&format!("value({arg})")));
    }
}

#[test]
fn functions_do_not_coerce_singleton_tables_to_scalars() {
    for hint in ["", ":VAL", ":EXPR", ":ANYVAL"] {
        let q = format!(
            r#"DEFINE FUNCTION Lab.Size = (t{hint}) => COUNTROWS(t)
            EVALUATE ROW("v",Lab.Size({{7}}))"#
        );
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        assert!(a.nodes[0].refusal.is_none());
        assert_eq!(
            node(&a, "t").refusal.as_ref().unwrap().code,
            "probe-function"
        );
    }
    for body in ["() => {7}", "() => VALUES(Dispatch[Rate])"] {
        let q = format!(
            r#"DEFINE FUNCTION Lab.ValuesOf = {body}
            EVALUATE ROW("v",COUNTROWS(VAR t = Lab.ValuesOf() RETURN t))"#
        );
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        for text in ["VAR t = Lab.ValuesOf() RETURN t", "Lab.ValuesOf()", "t"] {
            assert!(node(&a, text).refusal.is_some(), "{text}");
        }
    }
}

#[test]
fn copied_function_bodies_reject_query_shadowing_and_isolate_syntax_errors() {
    let mut model = fixture();
    for (name, body) in [
        ("Lab.Size", "() => COUNTROWS(Dispatch)"),
        ("Lab.Wrap", "() => Lab.Size()*0"),
        ("Lab.Invalid", "() => 2+"),
    ] {
        model.functions.push(dax_model::Function {
            name: name.into(),
            expression: Some(body.into()),
            ..Default::default()
        });
    }
    for definition in [
        "VAR Dispatch = {7}",
        "TABLE 'Dispatch' = {7}",
        "FUNCTION Lab /* gap */ . Size = () => 1",
    ] {
        let q = format!(r#"DEFINE {definition} EVALUATE ROW("v",Lab.Wrap()+9)"#);
        let a = analyze(&model, &q, &cell(0)).unwrap();
        assert_eq!(
            node(&a, "COUNTROWS(Dispatch)")
                .refusal
                .as_ref()
                .unwrap()
                .code,
            "probe-function",
            "{q}"
        );
        assert!(a.plan(&node(&a, "9").path).is_ok());
    }
    let a = analyze(&model, &card("Lab.Invalid()+9"), &cell(0)).unwrap();
    assert_eq!(
        node(&a, "Lab.Invalid()").refusal.as_ref().unwrap().code,
        "probe-syntax"
    );
    assert_eq!(node(&a, "9").parent, Some(0));
    assert!(a.plan(&node(&a, "9").path).is_ok());
}

#[test]
fn unproved_function_steps_do_not_leak_values() {
    for (body, argument, code) in [
        ("(x : SCALAR VAL) => x*0", "RAND()", "probe-volatile"),
        (
            "(x : MEASUREREF EXPR) => x*0",
            "[Total Units]",
            "probe-function",
        ),
    ] {
        let q = format!(
            r#"DEFINE FUNCTION Lab.Mask = {body} EVALUATE ROW("v",Lab.Mask({argument})+7)"#
        );
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        assert_eq!(node(&a, "x").refusal.as_ref().unwrap().code, code);
        assert!(a.plan(&node(&a, "7").path).is_ok());
    }
    let q = r#"DEFINE FUNCTION Lab.Apply = (x : SCALAR EXPR) => IF(FALSE(),x,0)
            EVALUATE ROW("v",Lab.Apply(Lab.Apply(2)))"#;
    let a = analyze(&fixture(), q, &cell(0)).unwrap();
    assert!(node(&a, "Lab.Apply(2)").refusal.is_some());
    let a = analyze(&fixture(), &q.replace("IF(FALSE(),x,0)", "x+1"), &cell(0)).unwrap();
    assert!(a.nodes.iter().all(|n| n.refusal.is_none()));
    assert_eq!(a.nodes.iter().filter(|n| n.expression == "x").count(), 2);
}

#[test]
fn unclassified_calls_follow_value_dependencies_but_not_siblings() {
    let mut m = fixture();
    m.tables[0].measures.push(Measure {
        name: "Who".into(),
        expression: Some("USERNAME()".into()),
        ..Default::default()
    });
    let a = analyze(&m, &card("VAR u=[Who] RETURN LEN(u)+7"), &cell(0)).unwrap();
    for step in ["[Who]", "u", "LEN(u)"] {
        assert!(
            a.unclassified
                .contains(&a.occurrence(&node(&a, step).path).unwrap()),
            "{step}"
        );
    }
    assert!(
        !a.unclassified
            .contains(&a.occurrence(&node(&a, "7").path).unwrap())
    );
}

#[test]
fn divide_skips_the_alternate_result_for_a_blank_numerator() {
    let a = analyze(&fixture(), &card("DIVIDE(BLANK(),0,7)"), &cell(0)).unwrap();
    let plan = a.plan(&node(&a, "7").path).unwrap();
    assert!(plan.dax.contains("NOT ISBLANK(BLANK()) && (0)=0"));
    assert!(
        plan.dax
            .contains("IF(([__dwran0]) == 1, ([__dwchild0]) == __dwcaptured, TRUE())")
    );
}

#[test]
fn conditional_initializer_checks_the_filter_context_of_its_use() {
    let q = r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],"v",
        SUMX(Dispatch,VAR a=7 RETURN CALCULATE(IF([Total Units]>0,a,0),
            TREATAS({("East","Kit")},Dispatch[Depot],Dispatch[Sku]))))"#;
    let a = analyze(&fixture(), q, &cell(0)).unwrap();
    assert_eq!(
        node(&a, "7").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
}

#[test]
fn keepfilters_shows_visible_tuples_not_the_predicate_domain() {
    let m = fixture();
    let predicate = r#"Dispatch[Depot]="West" && Dispatch[Sku]="Box""#;
    for input in [
        predicate.to_string(),
        format!("FILTER(ALL(Dispatch[Depot],Dispatch[Sku]),{predicate})"),
    ] {
        let keep = format!("KEEPFILTERS({input})");
        for body in [
            format!("CALCULATE([Total Units],{keep},Dispatch[Units]>1)"),
            format!("COUNTROWS(CALCULATETABLE(Dispatch,{keep},Dispatch[Units]>1))"),
        ] {
            let a = analyze(&m, &card(&body), &cell(0)).unwrap();
            let plan = a.plan(&node(&a, &keep).path).unwrap();
            assert!(plan.dax.contains(&format!(
                "CALCULATETABLE(SUMMARIZE(VALUES('Dispatch'),'Dispatch'[Depot],'Dispatch'[Sku]),{keep},Dispatch[Units]>1)"
            )));
            assert!(a.plan(&node(&a, predicate).path).is_ok());
        }
    }
}

#[test]
fn modifier_refusals_name_the_construct_and_alternative() {
    for (body, modifier) in [
        (
            "SUMX(KEEPFILTERS(VALUES(Dispatch[Depot])),[Total Units])",
            "KEEPFILTERS",
        ),
        (
            "CALCULATE([Total Units],REMOVEFILTERS(Dispatch))",
            "REMOVEFILTERS",
        ),
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        let n = a
            .nodes()
            .iter()
            .find(|n| n.expression.starts_with(modifier))
            .unwrap();
        let message = &n.refusal.as_ref().unwrap().message;
        assert!(
            message.contains(modifier) && message.contains("Probe"),
            "{message}"
        );
    }
}

#[test]
fn paths_keep_call_sites_scope_and_filters() {
    let q = card(
        "VAR __dw = [Total Units] RETURN IF(__dw > 0, CALCULATE([Boxes] + __dw, REMOVEFILTERS(Dispatch[Depot])), [Boxes])",
    );
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    let calls = a
        .nodes()
        .iter()
        .filter(|n| n.expression == "COUNTROWS(Dispatch)")
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].path, calls[1].path);
    assert_eq!(calls[0].path[1], calls[1].path[1]);
    let plan = a.plan(&calls[0].path).unwrap();
    assert!(
        plan.dax
            .contains("RETURN IF(__dw > 0,CALCULATE([__dw_child")
    );
    assert!(
        plan.dax
            .contains("REMOVEFILTERS(Dispatch[Depot])),BLANK())")
    );
    assert!(
        plan.dax
            .contains(r#""v",IGNORE([Look]), "__dw_value", IGNORE("#)
    );
    let again = analyze(&fixture(), &q, &cell(0)).unwrap();
    assert_eq!(again.nodes(), a.nodes());
    let stale = analyze(&fixture(), &(q + " "), &cell(0)).unwrap();
    assert_eq!(stale.plan(&calls[0].path).err().unwrap().code, "probe-node");
}

#[test]
fn batch_binds_each_path_to_its_own_native_columns_in_any_order() {
    let q = card("[Total Units] + CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot]))");
    let mut model = fixture();
    let plain = analyze(&model, &q, &cell(0)).unwrap();
    model.roles.push(dax_model::Role {
        tables: vec![dax_model::TablePermission {
            table: "Dispatch".into(),
            filter: Some("Dispatch[Units] > 0".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    let a = analyze(&model, &q, &cell(0)).unwrap();
    assert_eq!(a.nodes(), plain.nodes());
    let calls = a
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.expression == "SUM ( Dispatch[Units] )")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let [east, all] = calls[..] else {
        panic!("expected two measure bodies")
    };
    assert_eq!(a.nodes[east].path.last(), a.nodes[all].path.last());
    assert_ne!(a.nodes[east].path, a.nodes[all].path);
    let p = a.batch(&[all, east]).unwrap();
    assert_eq!(p.dax, plain.batch(&[all, east]).unwrap().dax);
    assert!(a.batch(&[east, east]).is_err());
    for (at, body) in [
        (east, format!("[__dwp{east}_child1]")),
        (
            all,
            format!("CALCULATE([__dwp{all}_child2],REMOVEFILTERS(Dispatch[Depot]))"),
        ),
    ] {
        assert!(p.dax.contains(&format!("[__dwp{at}_child0] =\n{body}\n")));
        assert!(
            p.dax
                .contains(&format!(r#""__dwp{at}_value", IGNORE([__dwp{at}_child0])"#))
        );
    }
    let base = vec![set(&["[v]"], vec![vec![Integer(34)]])];
    let mut replay = base.clone();
    for (at, value) in [(east, 13), (all, 21)] {
        for (name, n) in [
            ("root", 34),
            ("sentinel", 7),
            ("rebuilt", 34),
            ("value", value),
            ("reached", 1),
        ] {
            replay[0].columns.push(Column {
                name: format!("[__dwp{at}_{name}]"),
                node_id: None,
            });
            replay[0].rows[0].push(Integer(n));
        }
    }
    let compare = |sets: &[ResultSet]| p.compare_all(&base, sets, &cell(0), 0);
    let values = compare(&replay).unwrap();
    for (at, expected) in [(east, 13), (all, 21)] {
        let sample = values.iter().find(|s| s.at == at).unwrap();
        assert_eq!(sample.column, format!("[__dwp{at}_value]"));
        assert_eq!(sample.value, Ok(Scalar(Integer(expected))));
    }
    for col in [0, 3, 7] {
        let mut bad = replay.clone();
        bad[0].rows[0][col] = Integer(0);
        assert!(
            compare(&bad).is_err(),
            "one failed check invalidates both values"
        );
    }
    replay[0].rows[0][5] = Blank;
    let samples = compare(&replay).unwrap();
    assert_eq!(
        samples[1].value.as_ref().unwrap_err().code,
        "probe-unreached"
    );
    assert_eq!(samples[0].value, Ok(Scalar(Integer(21))));
    replay[0].rows[0][5] = Integer(-1);
    let samples = compare(&replay).unwrap();
    assert_eq!(
        samples[1].value.as_ref().unwrap_err().code,
        "probe-calculation-context"
    );
    assert_eq!(samples[0].value, Ok(Scalar(Integer(21))));
    replay[0].columns[4].name = "other".into();
    assert_eq!(compare(&replay).unwrap_err().code, "probe-column");
    replay[0].columns[4].name = replay[0].columns[9].name.clone();
    assert!(compare(&replay).is_err());
}

#[test]
fn unchanged_nan_is_not_evidence_of_drift() {
    let a = analyze(&fixture(), &card("0/0"), &cell(0)).unwrap();
    let plan = a.plan(&a.nodes[0].path).unwrap();
    let nan = Double(f64::NAN);
    let original = [set(&["[v]"], vec![vec![nan.clone()]])];
    let actual = [set(
        &[
            "[v]",
            "[__dwvalue]",
            "[__dwreached]",
            "[__dwroot]",
            "[__dwsentinel]",
            "[__dwrebuilt]",
        ],
        vec![vec![
            nan.clone(),
            nan.clone(),
            Integer(1),
            nan.clone(),
            Integer(7),
            nan,
        ]],
    )];
    assert_eq!(
        plan.compare(&original, &actual, &cell(0), 0)
            .unwrap_err()
            .code,
        "probe-nan"
    );
}

#[test]
fn unfamiliar_steps_do_not_block_siblings_or_their_parent() {
    let mut m = fixture();
    for expr in [
        "[Unknown]",
        "USERCULTURE()",
        "COUNTROWS(WINDOW(1,ABS,2,ABS,Dispatch))",
        "COUNTROWS(GROUPBY(Dispatch,Dispatch[Sku]))",
    ] {
        let a = analyze(&m, &card(&format!("({expr})+7")), &cell(0)).unwrap();
        assert!(node(&a, "7").refusal.is_none());
        assert!(a.nodes[0].refusal.is_none());
    }
    let a = analyze(&m, &card("IF(TRUE(),1,RAND())"), &cell(0)).unwrap();
    assert!(node(&a, "1").refusal.is_none());
    assert_eq!(
        node(&a, "RAND()").refusal.as_ref().unwrap().code,
        "probe-volatile"
    );
    let a = analyze(
        &m,
        &card("VAR Noise = RAND() RETURN IF(Noise>0,15,20)+7"),
        &cell(0),
    )
    .unwrap();
    assert_eq!(
        node(&a, "15").refusal.as_ref().unwrap().code,
        "probe-volatile"
    );
    assert!(node(&a, "7").refusal.is_none());
    m.tables[0].measures[0].expression = Some("NOW()".into());
    let a = analyze(&m, &card("[Total Units]+1"), &cell(0)).unwrap();
    let d = node(&a, "NOW()").refusal.as_ref().unwrap();
    assert_eq!(d.code, "probe-volatile");
    assert!(matches!(d.span.source, Source::Model { .. }) && d.span.end == 5);
    m.tables[0].measures[0].expression = Some("SUM(".into());
    let a = analyze(&m, &card("[Total Units]+1"), &cell(0)).unwrap();
    assert_eq!(
        node(&a, "[Total Units]").refusal.as_ref().unwrap().code,
        "probe-syntax"
    );
    assert!(node(&a, "1").refusal.is_none());
    m.tables[0].measures[0].expression = None;
    let a = analyze(&m, &card("[Total Units]+1"), &cell(0)).unwrap();
    assert_eq!(
        node(&a, "[Total Units]").refusal.as_ref().unwrap().code,
        "probe-untested"
    );
    assert!(node(&a, "1").refusal.is_none());
    let mut m = fixture();
    m.roles.push(Default::default());
    m.tables[0].partitions.clear();
    refused(&m, &card("1"), "probe-metadata");
}

#[test]
fn storage_and_roles_do_not_change_the_probe() {
    let query = card("[Total Units]+1");
    let plan = |model: &Model| {
        let a = analyze(model, &query, &cell(0)).unwrap();
        a.plan(&node(&a, "[Total Units]").path).unwrap().dax
    };
    let expected = plan(&fixture());
    for mode in [Mode::DirectLake, Mode::DirectQuery, Mode::Dual] {
        let mut m = fixture();
        m.tables[0].partitions[0].mode = mode;
        assert_eq!(plan(&m), expected);
        m.default_mode = mode;
        m.tables[1].partitions[0].mode = Mode::Default;
        assert_eq!(plan(&m), expected);
        m.roles.push(Default::default());
        assert_eq!(plan(&m), expected);
    }
}

#[test]
fn dynamic_format_does_not_change_a_native_value_probe() {
    let mut m = fixture();
    let q = "EVALUATE { [Total Units] }";
    let c = Cell {
        column: "[Value]".into(),
        ..cell(0)
    };
    let plain = analyze(&m, q, &c).unwrap();
    m.tables[0].measures[0].format_string_definition =
        Some(r#"IF(ISFILTERED(Dispatch[Depot]),"000","0")"#.into());
    let formatted = analyze(&m, q, &c).unwrap();
    assert_eq!(plain.nodes, formatted.nodes);
    assert_eq!(
        plain.batch(&[0]).unwrap().dax,
        formatted.batch(&[0]).unwrap().dax
    );
}

#[test]
fn unknown_call_does_not_downgrade_a_verified_sibling() {
    let a = analyze(
        &fixture(),
        &card("OpaqueExpression(4)+ROUND([Total Units],0)"),
        &cell(0),
    )
    .unwrap();
    let opaque = a.occurrence(&node(&a, "OpaqueExpression(4)").path).unwrap();
    let known = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    assert!(a.unclassified.contains(&opaque));
    assert!(!a.unclassified.contains(&known));
    assert!(a.batch(&[known]).is_ok());
    assert!(node(&a, "4").refusal.is_some());
}

#[test]
fn selection_is_checked_at_each_measure_boundary_not_guessed_from_the_query() {
    let mut m = fixture();
    m.tables[1].partitions.clear();
    m.tables[1].columns[0].source_column = Some("Name".into());
    m.tables[1].calculation_group = Some(CalculationGroup {
        items: vec![
            CalculationItem {
                name: "Other".into(),
                expression: Some("SELECTEDMEASURE()*2".into()),
                ..Default::default()
            },
            CalculationItem {
                name: "East".into(),
                expression: Some("SELECTEDMEASURE()".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let a = analyze(
        &m,
        &card("CALCULATE([Boxes],Period[Month]=\"East\")"),
        &cell(0),
    )
    .unwrap();
    let p = a.plan(&node(&a, "COUNTROWS(Dispatch)").path).unwrap();
    assert_eq!(p.dax.matches("IN {\"East\"}").count(), 2);
    assert!(!p.dax.contains("\"Other\""));
    let base = [set(&["[v]"], vec![vec![Integer(1)]])];
    let actual = [set(
        &[
            "[v]",
            "[__dwvalue]",
            "[__dwreached]",
            "[__dwroot]",
            "[__dwsentinel]",
            "[__dwrebuilt]",
        ],
        vec![vec![1, 1, -1, 1, 7, 1].into_iter().map(Integer).collect()],
    )];
    assert_eq!(
        p.compare(&base, &actual, &cell(0), 0).unwrap_err().code,
        "probe-calculation-context"
    );
}

const MATRIX: &str = r#"DEFINE
MEASURE Dispatch[Look] = SUMX(Dispatch,Dispatch[Units]+5) + [Boxes]
VAR Pairs = TREATAS({("May",4),("June",5)},Period[Month],Period[Sequence])
VAR GroupsOut = SUMMARIZECOLUMNS(
 ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d",Dispatch[Sku],"s",Dispatch[Fee],"f"),
 ROLLUPADDISSUBTOTAL(Period[Month],"m",Period[Sequence],"n"),Pairs,"v",[Look])
VAR Heads = TOPN(9,SUMMARIZE(GroupsOut,Period[Month],[m],Period[Sequence],[n]),[m],1,Period[Month],1,[n],1,Period[Sequence],1)
VAR BodyRows = TOPN(11,SUMMARIZE(GroupsOut,Dispatch[Depot],[d],Dispatch[Sku],[s],Dispatch[Fee],[f]),[d],0,Dispatch[Depot],1,[s],0,Dispatch[Sku],1,[f],0,Dispatch[Fee],1)
EVALUATE Heads ORDER BY [m],Period[Month],[n],Period[Sequence]
EVALUATE NATURALLEFTOUTERJOIN(BodyRows,SUBSTITUTEWITHINDEX(GroupsOut,"ColumnIndex",Heads,[m],ASC,Period[Month],ASC,[n],ASC,Period[Sequence],ASC))
ORDER BY [d] DESC,Dispatch[Depot],[s] DESC,Dispatch[Sku],[f] DESC,Dispatch[Fee],[ColumnIndex]"#;

fn set(names: &[&str], rows: Vec<Vec<Value>>) -> ResultSet {
    ResultSet {
        columns: names
            .iter()
            .map(|name| Column {
                name: (*name).into(),
                node_id: None,
            })
            .collect(),
        rows,
    }
}
#[test]
fn matrix_prefix_refusal_is_node_local_even_for_one_parent() {
    let mut c = cell(1);
    let a = analyze(&fixture(), MATRIX, &c).unwrap();
    assert_eq!(
        node(&a, "Dispatch").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
    assert_eq!(
        node(&a, "5").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
    assert!(node(&a, "[Boxes]").refusal.is_none());
    let free = MATRIX
        .replace(
            "VAR Pairs = TREATAS({(\"May\",4),(\"June\",5)},Period[Month],Period[Sequence])",
            "",
        )
        .replace(",Pairs,", ",");
    let b = analyze(&fixture(), &free, &c).unwrap();
    assert!(node(&b, "5").refusal.is_none());
    let p = a.plan(&node(&a, "[Boxes]").path).unwrap();
    let mut sets = vec![
        set(
            &["Period[Month]", "[m]", "Period[Sequence]", "[n]"],
            vec![
                vec![
                    String("May".into()),
                    Boolean(false),
                    Integer(4),
                    Boolean(false),
                ],
                vec![Blank, Boolean(true), Blank, Boolean(true)],
            ],
        ),
        set(
            &[
                "Dispatch[Depot]",
                "[d]",
                "Dispatch[Sku]",
                "[s]",
                "Dispatch[Fee]",
                "[f]",
                "[ColumnIndex]",
                "[v]",
            ],
            vec![vec![
                Blank,
                Boolean(true),
                Blank,
                Boolean(true),
                Blank,
                Boolean(true),
                Integer(1),
                Integer(9),
            ]],
        ),
    ];
    for k in a.visual.keys.iter().chain(&a.visual.secondary) {
        c.row.insert(
            k.clone(),
            if k.starts_with('[') {
                Boolean(true)
            } else {
                Blank
            },
        );
    }

    assert_eq!(p.locate(&sets, &c).unwrap(), 0);
    sets[1].rows[0][6] = Integer(2);
    assert_eq!(p.locate(&sets, &c).unwrap_err().code, "probe-matrix");
    let duplicate = sets[0].rows[0].clone();
    sets[0].rows.push(duplicate);
    assert_eq!(p.locate(&sets, &c).unwrap_err().code, "probe-matrix");
    assert!(analyze(&fixture(), &MATRIX.replace("[n],ASC", "[n],DESC"), &c).is_err());
}

#[test]
fn row_plans_keep_the_input_and_body_and_never_share_a_projection() {
    let body = "VAR Cost=Dispatch[Units]*2 RETURN Cost+Dispatch[Fee]";
    let q = card(&format!("SUMX(Dispatch,{body})+1"));
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    let at = a.occurrence(&node(&a, "Cost").path).unwrap();
    let single = a.build(&[at], false, 2).unwrap();
    assert!(
        single
            .dax
            .contains(&format!(r#"ADDCOLUMNS(Dispatch,"__dwfull",{body},"__dwv""#))
    );
    assert!(
        single
            .dax
            .contains("VAR Cost=Dispatch[Units]*2 RETURN Cost")
    );
    assert!(single.dax.contains("RETURN __dwcaptured+Dispatch[Fee]"));
    assert!(
        single
            .dax
            .contains(r#""v",IGNORE([Look]), "__dwvalue", IGNORE("#)
    );
    assert!(single.dax.contains(r#",2,"|",FALSE())"#));
    assert!(!single.dax.contains("TOPN("));
    assert!(a.batch(&[0, at]).is_err());
    for expr in [
        "SUMX(Dispatch,SUMX(Dispatch,Dispatch[Units]+5))",
        "SUMX({1,2},5)",
    ] {
        let nested = analyze(&fixture(), &card(expr), &cell(0)).unwrap();
        assert_eq!(
            node(&nested, "5").refusal.as_ref().unwrap().code,
            "probe-iterator"
        );
    }
}

#[test]
fn row_packets_need_a_separate_count_and_full_reconstruction() {
    let a = analyze(
        &fixture(),
        &card("SUMX(VALUES(Dispatch[Sku]),[Total Units])"),
        &cell(0),
    )
    .unwrap();
    let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
    let p = a.build(&[at], false, 2).unwrap();
    let base = [set(&["[v]"], vec![vec![Integer(10)]])];
    let run = |packet: Value, count: Value, rebuilt: Value| {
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
                Integer(10),
                packet,
                Integer(1),
                Integer(10),
                Integer(7),
                rebuilt,
                count,
            ]],
        )];
        p.compare(&base, &actual, &cell(0), 0)
    };
    let packet = String("YS1:65|B|!\nS1:65|B|!".into());
    let replay::Answer::Rows(rows, info, _) = run(packet.clone(), Integer(3), Integer(10)).unwrap()
    else {
        panic!()
    };
    assert!(info.truncated && info.row_count == 3 && info.limit == 2);
    assert_eq!(rows.rows, vec![vec![String("A".into()), Blank]; 2]);
    assert_eq!(rows.columns[1].node_id.as_ref(), a.nodes[at].path.last());
    assert_eq!(
        run(packet.clone(), Integer(1), Integer(10))
            .unwrap_err()
            .code,
        "probe-row-count"
    );
    assert!(run(packet, Blank, Integer(10)).is_err());
    let partial = String("YS1:65|I3|!".into());
    assert_eq!(
        run(partial.clone(), Integer(2), Integer(10))
            .unwrap_err()
            .code,
        "probe-row-count"
    );
    // Even the separately evaluated count can agree with a missing subtotal row.
    assert_eq!(
        run(partial, Integer(1), Integer(3)).unwrap_err().code,
        "probe-recombination"
    );
    for (raw, code) in [
        ("XS1:65|I3|!", "probe-recombination"),
        ("YI1|I3|!", "probe-encoding"),
        ("YS1:65|X|!", "probe-encoding"),
        ("YS1:65|U|!", "probe-unreached"),
        ("YS1:65|I3", "probe-row-count"),
        ("YS1:65|!", "probe-row-count"),
    ] {
        assert_eq!(
            run(String(raw.into()), Integer(1), Integer(10))
                .unwrap_err()
                .code,
            code
        );
    }
    let replay::Answer::Rows(empty, info, _) =
        run(String("Y".into()), Integer(0), Integer(10)).unwrap()
    else {
        panic!()
    };
    assert!(empty.rows.is_empty() && !info.truncated);
    assert_eq!(empty.columns.len(), 2);
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
fn desktop_row_types() {
    use dax_contract::Outcome;
    let target = dax_live::Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
    let run = |child: &str| {
        let q = card(&format!("MAXX(Dispatch,{child})"));
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        let path = &node(&a, child).path;
        probe(target, &q, &cell(0), Some(path), None, DEFAULT_BUDGET)
    };
    for (child, expected) in [
        (r#"IF(Dispatch[Units]>2,"",BLANK())"#, String("".into())),
        (
            "DATE(2025,5,3)+3661/86400",
            DateTime("2025-05-03T01:01:01".into()),
        ),
        ("9007199254740993", Integer(9007199254740993)),
        ("\"x,\"\"y\"\"\nz\"", String("x,\"y\"\nz".into())),
    ] {
        let result = run(child);
        let Outcome::Ok {
            engine: Some(report),
        } = result.outcome
        else {
            panic!("{result:?}")
        };
        let rows = &report.queries[1].result_sets[0].rows;
        assert_eq!(rows.len(), 3);
        for row in rows {
            let blank = child.starts_with("IF") && row[2] == Integer(2);
            assert_eq!(row.last(), Some(if blank { &Blank } else { &expected }));
        }
    }
    let result = run("DATE(2025,5,3)+0.25/86400");
    assert!(matches!(result.outcome, Outcome::Refused { .. }));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "probe-encoding")
    );
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
fn desktop_rows() {
    use dax_contract::Outcome;
    let target = dax_live::Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
    let q = card(
        "SUMX(VALUES(Dispatch[Sku]),DIVIDE([Total Units],CALCULATE([Total Units],ALLSELECTED(Dispatch[Sku]))))",
    );
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    let child = &a
        .nodes
        .iter()
        .find(|n| n.expression.starts_with("DIVIDE"))
        .unwrap()
        .path;
    let run = |limit| {
        probe(
            target,
            &q,
            &cell(0),
            Some(child),
            None,
            Limits {
                budget: DEFAULT_BUDGET,
                row_limit: limit,
            },
        )
    };
    let full = run(2);
    assert!(!full.truncated);
    let Outcome::Ok {
        engine: Some(report),
    } = full.outcome
    else {
        panic!("{full:?}")
    };
    let rows = &report.queries[1].result_sets[0].rows;
    assert_eq!(rows.len(), 2);
    // Hand-computed fixture amounts, not the companion's aggregate or a
    // second copy of the generated ADDCOLUMNS.
    assert!(rows.contains(&vec![String("Kit".into()), Double(6.0 / 13.0)]));
    assert!(rows.contains(&vec![String("Box".into()), Double(7.0 / 13.0)]));
    // A broken serializer can report the numerator even though all checks
    // on the original results, reconstructed body and count still pass.
    let plan = a.plan(child).unwrap();
    let broken = plan.dax.replacen(
        "VAR __dwx = (DIVIDE([Total Units],CALCULATE([Total Units],ALLSELECTED(Dispatch[Sku]))))",
        "VAR __dwx = ([Total Units])",
        1,
    );
    assert_ne!(broken, plan.dax);
    let mut runner = dax_live::Runner::new(DEFAULT_BUDGET);
    runner
        .with_connection(target, |r, c| {
            for text in [&q, &broken] {
                let query = r.prepare(dax_live::Dax::Query(text), &dax_live::Edits::default())?;
                r.execute(c, query)?;
            }
            Ok(())
        })
        .unwrap();
    let queries = &runner.report().queries;
    let replay::Answer::Rows(wrong, ..) = plan
        .compare(
            &queries[0].result_sets,
            &queries[1].result_sets,
            &cell(0),
            0,
        )
        .unwrap()
    else {
        panic!()
    };
    assert!(wrong.rows.contains(&vec![String("Kit".into()), Integer(6)]));
    assert_ne!(wrong.rows, *rows);
    let short = run(1);
    assert!(short.truncated);
    let Outcome::Ok {
        engine: Some(report),
    } = short.outcome
    else {
        panic!("{short:?}")
    };
    assert_eq!(report.used.rows, 3);
    assert_eq!(report.queries[1].result_sets[0].rows.len(), 1);
    let info = report
        .nodes
        .unwrap()
        .remove(0)
        .replay
        .unwrap()
        .rows
        .unwrap();
    assert!(info.truncated && info.row_count == 2);

    let q = card("COUNTROWS(FILTER(Dispatch,Dispatch[Units]>100))+1");
    let output = explain(
        target,
        &q,
        &cell(0),
        None,
        None,
        Limits {
            budget: EXPLAIN_BUDGET,
            row_limit: 1,
        },
    );
    assert!(output.truncated);
    let Outcome::Ok {
        engine: Some(report),
    } = output.outcome
    else {
        panic!("{output:?}")
    };
    let replay = |s: &str| {
        report
            .nodes
            .as_ref()
            .unwrap()
            .iter()
            .find(|n| n.expression == s)
            .unwrap()
            .replay
            .as_ref()
            .unwrap()
    };
    assert_eq!(replay("1").query, 1);
    assert_eq!(
        replay("FILTER(Dispatch,Dispatch[Units]>100)")
            .rows
            .as_ref()
            .unwrap()
            .row_count,
        0
    );
    let predicate = replay("Dispatch[Units]>100");
    assert_eq!(predicate.rows.as_ref().unwrap().row_count, 3);
    assert_eq!(
        report.queries[predicate.query].result_sets[predicate.result_set].rows[0].last(),
        Some(&Boolean(false))
    );
}

const TREND: &str = r#"DEFINE
VAR MonthsOut = FILTER(KEEPFILTERS(SUMMARIZECOLUMNS(Period[Month],Period[Sequence],"show",IGNORE([Boxes]))),[show]=1)
VAR BaseRows = SUMMARIZECOLUMNS(Period[Month],Period[Sequence],MonthsOut,"v",[Total Units])
VAR AxisOut = ADDMISSINGITEMS(Period[Month],Period[Sequence],BaseRows,Period[Month],Period[Sequence],MonthsOut)
EVALUATE SUMMARIZECOLUMNS(MonthsOut,"v",IGNORE([Boxes]))
EVALUATE TOPN(8,AxisOut,Period[Sequence],1,Period[Month],1)
ORDER BY Period[Sequence],Period[Month]"#;

#[test]
fn paired_filters_order_and_padding_survive_without_name_or_type_heuristics() {
    let m = fixture();
    for i in 0..=1 {
        let a = analyze(&m, TREND, &cell(i)).unwrap();
        let p = a.plan(&a.nodes[0].path).unwrap();
        assert!(p.dax.contains(r#""show",IGNORE([Boxes]))),[show]=1)"#));
        assert_eq!(p.dax.contains("IGNORE(1)"), i == 1);
    }
    for q in [
        TREND.replace("Period[Sequence],MonthsOut", "MonthsOut"),
        TREND.replace("[show]=1", "[show]=2"),
        TREND.replace("Period[Sequence]", "Dispatch[Fee]"),
        TREND.replace("Period[Sequence],1", "Period[Sequence],0"),
    ] {
        let a = analyze(&m, &q, &cell(1)).unwrap();
        assert!(a.plan(&a.nodes[0].path).unwrap().dax.contains("IGNORE(1)"));
    }
}

#[test]
fn complete_comparison_precedes_reading_a_child() {
    let mut c = cell(1);
    c.row.insert("Period[Month]".into(), String("May".into()));
    c.row.insert("Period[Sequence]".into(), Integer(4));
    let a = analyze(&fixture(), TREND, &c).unwrap();
    let p = a.plan(&a.nodes[0].path).unwrap();
    let base = vec![
        set(&["[v]"], vec![vec![Integer(1)]]),
        set(
            &["Period[Month]", "Period[Sequence]", "[v]"],
            vec![
                vec![String("May".into()), Integer(4), Blank],
                vec![String("June".into()), Integer(5), Blank],
            ],
        ),
    ];
    let mut replay = base.clone();
    replay[1].columns.extend(
        ["value", "reached", "root", "sentinel", "rebuilt", "present"].map(|suffix| Column {
            name: format!("[__dw{suffix}]"),
            node_id: None,
        }),
    );
    for row in &mut replay[1].rows {
        row.extend([Blank, Integer(1), Blank, Integer(7), Blank, Integer(1)])
    }
    let row = p.locate(&base, &c).unwrap();
    assert_eq!(p.compare(&base, &replay, &c, row).unwrap(), Scalar(Blank));
    for (i, value, code) in [
        (8, Blank, "probe-padded"),
        (4, Blank, "probe-unreached"),
        (5, Integer(4), "probe-root"),
        (6, Integer(0), "probe-sentinel"),
        (7, Integer(4), "probe-recombination"),
    ] {
        let mut bad = replay.clone();
        bad[1].rows[0][i] = value;
        assert_eq!(p.compare(&base, &bad, &c, row).unwrap_err().code, code)
    }
    for change in 0..6 {
        let mut bad = replay.clone();
        match change {
            0 => bad[0].rows[0][0] = Integer(8),
            1 => bad[1].rows.swap(0, 1),
            2 => bad[1].rows.truncate(1),
            3 => bad[1].columns[2].name = "other".into(),
            4 => bad[1].rows[1][2] = String("".into()),
            _ => bad.truncate(1),
        }
        let q = TREND
            .replace("DEFINE", "DEFINE MEASURE Dispatch[Look] = [Total Units]+1")
            .replace(r#""v",[Total Units]"#, r#""v",[Look]"#);
        let a = analyze(&fixture(), &q, &c).unwrap();
        let batch = a.batch(&[0, 1]).unwrap();
        let mut padded = base.clone();
        for at in 0..2 {
            padded[1].columns.extend(
                ["value", "reached", "root", "sentinel", "rebuilt", "present"].map(|suffix| {
                    Column {
                        name: format!("[__dwp{at}_{suffix}]"),
                        node_id: None,
                    }
                }),
            );
            for row in &mut padded[1].rows {
                row.extend(vec![Blank; 6]);
            }
        }
        let samples = batch.compare_all(&base, &padded, &c, row).unwrap();
        assert!(
            samples
                .iter()
                .all(|s| s.value.as_ref().unwrap_err().code == "probe-padded")
        );
        padded[1].rows[0][14] = Integer(1);
        assert_eq!(
            batch.compare_all(&base, &padded, &c, row).unwrap_err().code,
            "probe-context"
        );
        assert_eq!(
            p.compare(&base, &bad, &c, row).unwrap_err().code,
            "probe-changed"
        )
    }
    let mut duplicate = base.clone();
    duplicate[1].rows[1] = base[1].rows[0].clone();
    assert_eq!(
        p.locate(&duplicate, &c).unwrap_err().code,
        "probe-ambiguous"
    );
    c.row.remove("Period[Sequence]");
    assert_eq!(p.locate(&base, &c).unwrap_err().code, "probe-key");
}

#[test]
fn list_windows_keep_the_numeric_predicate_and_use_no_ignore() {
    for q in [
        r#"DEFINE VAR FlagsOut=FILTER(KEEPFILTERS(VALUES(Period[Closed])),Period[Closed]=TRUE)
VAR Eligible=FILTER(KEEPFILTERS(CALCULATETABLE(ADDCOLUMNS(KEEPFILTERS(VALUES(Period[Month])),"v",[Boxes]),KEEPFILTERS(FlagsOut))),[v]>0)
EVALUATE TOPN(3,Eligible,Period[Month],1) ORDER BY Period[Month]"#,
        r#"DEFINE VAR Eligible=FILTER(KEEPFILTERS(ADDCOLUMNS(KEEPFILTERS(SUMMARIZE(VALUES(Period),Period[Month],Period[Sequence])),"v",[Boxes])),[v]>0)
EVALUATE TOPN(3,Eligible,Period[Sequence],1,Period[Month],1) ORDER BY Period[Sequence],Period[Month]"#,
    ] {
        let a = analyze(&fixture(), q, &cell(0)).unwrap();
        assert_eq!(a.width(), 1);
        assert!(!a.can_pack());
        let p = a.plan(&a.nodes[0].path).unwrap();
        assert!(
            p.dax.contains(r#""v",[Boxes], "__dwvalue", [__dwchild0]"#)
                && p.dax.contains("[v]>0")
                && !p.dax.contains("IGNORE")
        );
    }
}

#[test]
fn ranked_window_keeps_the_measure_that_sets_order() {
    let q = r#"DEFINE VAR Allowed=FILTER(KEEPFILTERS(SUMMARIZECOLUMNS(Dispatch[Depot],"n",[Boxes])),[n]>0)
VAR Candidates=SUMMARIZECOLUMNS(Dispatch[Depot],Allowed,"v",[Total Units])
EVALUATE TOPN(2,Candidates,[v],0,Dispatch[Depot],1) ORDER BY [v] DESC,Dispatch[Depot]"#;
    let a = analyze(&fixture(), q, &cell(0)).unwrap();
    let p = a.plan(&a.nodes[0].path).unwrap();
    assert!(
        p.dax
            .contains(r#"Allowed,"v",[Total Units], "__dwvalue", IGNORE("#)
    );
    assert!(p.dax.ends_with(q.split_once("EVALUATE").unwrap().1));
    let shorter = q.replace(",Dispatch[Depot],1", "");
    let a = analyze(&fixture(), &shorter, &cell(0)).unwrap();
    assert!(
        a.plan(&a.nodes[0].path)
            .unwrap()
            .dax
            .ends_with("TOPN(2,Candidates,[v],0) ORDER BY [v] DESC,Dispatch[Depot]")
    );
}

#[test]
fn follows_selected_output_across_renames_and_shared_evaluations() {
    let q = r#"DEFINE VAR Other = 7
VAR CoreRows = SUMMARIZECOLUMNS(Dispatch[Depot],Dispatch[Sku],Dispatch[Rate],
    TREATAS({1},Dispatch[Units]), TREATAS({0},Dispatch[Fee]), "metric",[Total Units])
EVALUATE CoreRows
EVALUATE { 4 }
EVALUATE SELECTCOLUMNS(FILTER(CoreRows,[metric]>0),"place",Dispatch[Depot],"v",[metric])"#;
    let a = analyze(&fixture(), q, &cell(2)).unwrap();
    assert_eq!(a.visual.keys, ["[place]"]);
    assert_eq!(a.nodes[0].expression, "SUM ( Dispatch[Units] )");
    let p = a.plan(&a.nodes[0].path).unwrap();
    assert!(
        p.dax
            .contains(r#""metric",[Total Units], "__dwvalue", IGNORE("#)
    );
    assert!(p.dax.contains(r#""v",[metric], "__dwvalue", [__dwvalue]"#));
    let base = vec![
        set(&["[metric]"], vec![vec![Integer(4)]]),
        set(&["[Value]"], vec![vec![Integer(4)]]),
        set(&["[v]"], vec![vec![Integer(4)]]),
    ];
    let mut actual = base.clone();
    for i in [0, 2] {
        actual[i].columns.extend(
            ["value", "reached", "root", "sentinel", "rebuilt"].map(|name| Column {
                name: format!("[__dw{name}]"),
                node_id: None,
            }),
        );
        actual[i].rows[0].extend([4, 1, 4, 7, 4].map(Integer));
    }
    assert_eq!(
        p.compare(&base, &actual, &cell(2), 0).unwrap(),
        Scalar(Integer(4))
    );
    actual[0].rows[0][0] = Blank;
    assert_eq!(
        p.compare(&base, &actual, &cell(2), 0).unwrap_err().code,
        "probe-changed"
    );
}

#[test]
fn quoted_forward_projection_requires_a_unique_definition() {
    let m = fixture();
    let q = r#"DEFINE VAR ResultRows = 'DataOut'
VAR DataOut = ROW("v",[Total Units])
EVALUATE ResultRows"#;
    let a = analyze(&m, q, &cell(0)).unwrap();
    assert_eq!(a.nodes[0].expression, "SUM ( Dispatch[Units] )");
    assert!(a.plan(&a.nodes[0].path).is_ok());

    let duplicate = q.replace("EVALUATE", r#"VAR DATAOUT = ROW("v",[Boxes]) EVALUATE"#);
    refused(&m, &duplicate, "probe-untested");
}

#[test]
fn handwritten_queries_keep_the_projection_site() {
    for (query, column, expected) in [
        (
            "EVALUATE { [Total Units] }",
            "[Value]",
            r#"ROW("Value", [Total Units] "#,
        ),
        (
            r#"EVALUATE CALCULATETABLE(ROW("v",[Total Units]),Dispatch[Units]>1)"#,
            "[v]",
            r#"ROW("v",[Total Units], "__dwvalue", [__dwchild0]"#,
        ),
        (
            r#"EVALUATE ADDCOLUMNS(VALUES(Dispatch[Depot]),"v",SUM(Dispatch[Units])+1)"#,
            "[v]",
            r#""__dwvalue", SUM(Dispatch[Units])+1"#,
        ),
        (
            r#"EVALUATE VAR DataOut = SUMMARIZECOLUMNS(Dispatch[Sku],"v",[Total Units]) RETURN DataOut"#,
            "[v]",
            r#""v",[Total Units], "__dwvalue", IGNORE("#,
        ),
    ] {
        let c = Cell {
            column: column.into(),
            ..cell(0)
        };
        let a = analyze(&fixture(), query, &c).unwrap();
        let plan = a.plan(&a.nodes[0].path).unwrap();
        assert!(plan.dax.contains(expected), "{}", plan.dax);
        let b = Body {
            text: &plan.dax,
            bindings: bind_query(&fixture(), &plan.dax),
            source: Source::Dax,
            expression: None,
        };
        b.root().unwrap();
    }
}

#[test]
fn outer_tuple_filters_use_the_original_grouping_before_renames() {
    for (filter, partial) in [
        (
            r#"TREATAS({("East","Kit")},Dispatch[Depot],Dispatch[Sku])"#,
            true,
        ),
        (
            r#"(Dispatch[Depot],Dispatch[Sku]) IN {("East","Kit")}"#,
            true,
        ),
        (r#"Dispatch[Depot]="East""#, false),
    ] {
        let q = format!(
            r#"EVALUATE CALCULATETABLE(
            SELECTCOLUMNS(SUMMARIZECOLUMNS(Dispatch[Depot],"units",SUMX(Dispatch,Dispatch[Units]+2)+3),
                "place",Dispatch[Depot],"v",[units]),{filter})"#
        );
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        assert!(node(&a, "3").refusal.is_none());
        assert_eq!(
            node(&a, "2").refusal.as_ref().map(|r| r.code.as_str()),
            partial.then_some("probe-partial-group")
        );
    }
}

#[test]
fn scalar_sibling_survives_partial_grouping_and_a_volatile_dependency() {
    let q = r#"DEFINE MEASURE Dispatch[Out] = SUMX(Dispatch, Dispatch[Fee] * 2) + 3
EVALUATE TOPN(5,SUMMARIZECOLUMNS(Dispatch[Depot],TREATAS({("East","Kit")},Dispatch[Depot],Dispatch[Sku]),"v",[Out]),Dispatch[Depot],1)
ORDER BY Dispatch[Depot]"#;
    let a = analyze(&fixture(), q, &cell(0)).unwrap();
    assert!(node(&a, "3").refusal.is_none());
    assert_eq!(
        a.batch(&[
            a.occurrence(&node(&a, "3").path).unwrap(),
            a.occurrence(&node(&a, "2").path).unwrap()
        ])
        .err()
        .unwrap()
        .code,
        "probe-partial-group"
    );
    assert_eq!(
        node(&a, "2").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
    let volatile = q
        .replace("DEFINE", "DEFINE MEASURE Dispatch[Noise] = RAND()")
        .replace("+ 3", "+ [Noise]");
    let a = analyze(&fixture(), &volatile, &cell(0)).unwrap();
    assert_eq!(
        node(&a, "[Noise]").refusal.as_ref().unwrap().code,
        "probe-volatile"
    );
    assert!(
        node(&a, "SUMX(Dispatch, Dispatch[Fee] * 2)")
            .refusal
            .is_none()
    );
}

#[test]
fn everyday_steps_have_checked_plans() {
    for body in [
        "VAR a = 7 VAR b = 2 RETURN DIVIDE(a,b)",
        "VAR a = 7 VAR b = ABS(a) RETURN IF(b>0,1,2)",
        "VAR a = 7 RETURN CALCULATE(a)",
        "VAR a = 7 RETURN IF([Total Units]>0,a,0)",
        "TRUE() && 7>0",
        "FALSE() || 7>0",
        "AND(TRUE(),7>0)",
        "OR(FALSE(),7>0)",
        "DIVIDE(1,0,7)",
        "SELECTEDVALUE(Dispatch[Units],7)",
        "SWITCH(2,1,3,7,4)",
        "IFERROR(1/2,7)",
        "IF.EAGER(TRUE(),1,7)",
        "LOOKUPVALUE(Dispatch[Fee],Dispatch[Units],7)",
        "CALCULATE([Total Units],Dispatch[Units]=7)",
        "CALCULATE([Total Units],KEEPFILTERS(Dispatch[Units] IN {7,4}))",
        "COUNTROWS(CALCULATETABLE(Dispatch,Dispatch[Units]=7 || Dispatch[Units]=3))",
        "TOTALYTD(7,'Period'[Day])",
        "ISINT64(7)",
        "NETWORKDAYS(DATE(2025,1,1),DATE(2025,1,7))",
        "CONTAINSROW({1,2},7)",
        "ISAFTER(7,1,ASC)",
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        let path = &node(&a, "7").path;
        assert!(!a.unclassified.contains(&a.occurrence(path).unwrap()));
        a.plan(path).unwrap_or_else(|e| panic!("{body}: {e:?}"));
    }
}

#[test]
fn guard_dependencies_and_predicate_lineage_are_required() {
    for body in [
        "RAND()>0 && 7>0",
        "DIVIDE(1,RAND(),7)",
        "DIVIDE(RAND(),0,7)",
        "IFERROR(RAND(),7)",
        "SWITCH(2,RAND(),3,7,4)",
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        assert_eq!(
            node(&a, "7").refusal.as_ref().unwrap().code,
            "probe-volatile"
        );
    }
    for body in [
        "CALCULATE([Total Units],Dispatch[Units]+Period[Sequence]=7)",
        "SUMX(Dispatch,CALCULATE([Total Units],Dispatch[Units]=7))",
        "CALCULATE([Total Units],Opaque(Dispatch[Units])=7)",
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        assert!(node(&a, "7").refusal.is_some(), "{body}");
    }
    let q = card("CALCULATE([Total Units], Dispatch[Units]=7)").replace(
        "TREATAS({\"East\"},Dispatch[Depot])",
        "Dispatch[Depot],TREATAS({(\"East\",\"Kit\")},Dispatch[Depot],Dispatch[Sku])",
    );
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    assert_eq!(
        node(&a, "7").refusal.as_ref().unwrap().code,
        "probe-partial-group"
    );
}

#[test]
fn unsupported_tables_and_unused_definitions_cannot_be_selected() {
    let q = card("VAR SetX = VALUES(Dispatch[Sku]) VAR Weak = 42 RETURN COUNTROWS(SetX)");
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    for text in ["VALUES(Dispatch[Sku])", "SetX", "42"] {
        let n = node(&a, text);
        assert!(n.refusal.is_some() && a.plan(&n.path).is_err())
    }
    for body in [
        "VAR a=42 RETURN IF([Total Units]>1,a,SUMX(Dispatch,a))",
        "VAR a=42 VAR b=a+1 RETURN IF([Total Units]>1,a,IF(FALSE(),b,1))",
        "VAR a=42 RETURN SUMX(Dispatch,a)",
        "CONTAINSROW({(1,2)},3,42)",
    ] {
        let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
        assert!(node(&a, "42").refusal.is_some(), "{body}");
    }
}

#[test]
fn conditional_uses_keep_their_context_but_not_the_initializer() {
    let m = fixture();
    let q = card(
        r#"VAR a=42 RETURN IF([Total Units]>1,a,CALCULATE(IF([Boxes]<2,a,1),Dispatch[Depot]="West"))"#,
    );
    let a = analyze(&m, &q, &cell(0)).unwrap();
    let plan = a.plan(&node(&a, "42").path).unwrap();
    assert!(
        plan.dax
            .contains(r#"CALCULATE(IF([Boxes]<2,1,BLANK()),Dispatch[Depot]="West")"#)
    );
    assert!(plan.dax.contains("IF([Total Units]>1,1,BLANK())"));
    assert!(plan.dax.contains("==1,42,BLANK()"));

    let q = card("VAR a=42 RETURN IF(RAND()>0.5,a,IF([Total Units]>1,a,0))");
    let a = analyze(&m, &q, &cell(0)).unwrap();
    assert_eq!(
        node(&a, "42").refusal.as_ref().unwrap().code,
        "probe-volatile"
    );
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
fn desktop_explain() {
    use dax_contract::{Budget, EngineReport, Outcome};
    use dax_live::{Dax, Target};

    fn value<'a>(report: &'a EngineReport, node: &ProbeNode) -> &'a Value {
        let replay = node.replay.as_ref().unwrap();
        let set = &report.queries[replay.query].result_sets[replay.result_set];
        let i = set
            .columns
            .iter()
            .position(|c| Some(&c.name) == replay.column.as_ref())
            .unwrap();
        assert_eq!(set.columns[i].node_id.as_ref(), node.path.last());
        &set.rows[0][i]
    }

    let target = Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
    // Independent projections, not copies of the probe expressions or their frames.
    let oracle = r#"EVALUATE ROW(
        "east", SUMX(FILTER(Dispatch, Dispatch[Depot]="East"), Dispatch[Units]),
        "all", SUMX(Dispatch, Dispatch[Units]), "ratio", DIVIDE(1,3))"#;
    let Outcome::Ok {
        engine: Some(control),
    } = dax_live::run(target, Dax::Query(oracle), None, dax_live::DEFAULT_BUDGET).outcome
    else {
        panic!("expected control values")
    };
    let expected = &control.queries[0].result_sets[0].rows[0];
    assert_ne!(expected[0], expected[1]);
    let q = card("[Total Units]+CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot]))+1/3");
    let run = |path: Option<&[NodeId]>, budget| explain(target, &q, &cell(0), path, None, budget);
    let full = run(None, EXPLAIN_BUDGET);
    assert!(!full.truncated);
    let Outcome::Degraded {
        engine: Some(report),
        ..
    } = full.outcome
    else {
        panic!()
    };
    let nodes = report.nodes.as_ref().unwrap();
    let calls: Vec<_> = nodes.iter().filter(|n| n.path.len() == 2).collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(report.used.queries, 3);
    for (call, expected) in calls.iter().zip(expected) {
        assert_eq!(value(&report, call), expected);
        assert_eq!(value(&report, &nodes[call.parent.unwrap()]), expected);
    }
    let ratio = nodes.iter().find(|n| n.expression == "1/3").unwrap();
    assert_eq!(value(&report, ratio), &expected[2]);

    // Swap only the aliases, not the independent checks. The replay still
    // passes those checks, but the independent projections catch the error.
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    let mut plan = a
        .batch(&[
            a.occurrence(&calls[0].path).unwrap(),
            a.occurrence(&calls[1].path).unwrap(),
        ])
        .unwrap();
    let alias = |i: usize| {
        calls[i]
            .replay
            .as_ref()
            .unwrap()
            .column
            .as_ref()
            .unwrap()
            .trim_matches(['[', ']'])
    };
    plan.dax = plan
        .dax
        .replace(alias(0), "__swap")
        .replace(alias(1), alias(0))
        .replace("__swap", alias(1));
    let mut runner = dax_live::Runner::new(DEFAULT_BUDGET);
    runner
        .with_connection(target, |r, c| {
            for text in [&q, &plan.dax] {
                let prepared = r.prepare(Dax::Query(text), &dax_live::Edits::default())?;
                r.execute(c, prepared)?;
            }
            Ok(())
        })
        .unwrap();
    let queries = &runner.report().queries;
    let wrong = plan
        .compare_all(
            &queries[0].result_sets,
            &queries[1].result_sets,
            &cell(0),
            0,
        )
        .unwrap();
    assert_eq!(wrong[0].value, Ok(Scalar(expected[1].clone())));
    assert_eq!(wrong[1].value, Ok(Scalar(expected[0].clone())));
    let Outcome::Ok {
        engine: Some(part), ..
    } = run(Some(&calls[1].path), EXPLAIN_BUDGET).outcome
    else {
        panic!()
    };
    let [selected] = part.nodes.as_deref().unwrap() else {
        panic!()
    };
    assert_eq!(selected.parent, None);
    assert_eq!(value(&part, selected), &expected[1]);
    for budget in [
        Budget {
            queries: 2,
            ..EXPLAIN_BUDGET
        },
        Budget {
            rows: 2,
            ..EXPLAIN_BUDGET
        },
    ] {
        let short = run(None, budget);
        assert!(short.truncated);
        let Outcome::Degraded {
            engine: Some(report),
            ..
        } = short.outcome
        else {
            panic!()
        };
        assert_eq!(report.used.queries, 2);
        let nodes = report.nodes.unwrap();
        assert_eq!(nodes.iter().filter(|n| n.replay.is_some()).count(), 8);
        assert_eq!(
            nodes.last().unwrap().refusal.as_ref().unwrap().code,
            "explain-budget"
        );
    }
    let q = card("IF(TRUE(),BLANK(),SUMX(Dispatch,Dispatch[Units]+5))");
    let Outcome::Degraded {
        engine: Some(report),
        ..
    } = explain(target, &q, &cell(0), None, None, EXPLAIN_BUDGET).outcome
    else {
        panic!()
    };
    let find = |s| {
        report
            .nodes
            .as_ref()
            .unwrap()
            .iter()
            .find(|n| n.expression == s)
            .unwrap()
    };
    assert_eq!(value(&report, find("BLANK()")), &Blank);
    for (s, code) in [
        ("SUMX(Dispatch,Dispatch[Units]+5)", "probe-unreached"),
        ("5", "probe-unreached"),
    ] {
        assert_eq!(find(s).refusal.as_ref().unwrap().code, code);
        assert!(find(s).replay.is_none());
    }
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
fn desktop_projections() {
    use dax_contract::Budget;
    use dax_live::{Dax, Edits, Runner, Target};
    let target = Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
    let mut runner = Runner::new(Budget {
        queries: 500,
        rows: 10_000,
        time_ms: 120_000,
    });
    let mut checked = 0;
    runner.with_model(target, false, "Model changed.", |r, c, live, _| {
        let mut check = |q: &str, ordinal, label: &str, child: &str, expected: Option<Value>| {
            let mut cell = Cell { column: label.into(), ..cell(ordinal) };
            let a = analyze(&live.model, q, &cell).unwrap();
            let p = a.plan(&node(&a, child).path).unwrap();
            let first = r.report().queries.len();
            for text in [q, &p.dax] {
                let query = r.prepare(Dax::Query(text), &Edits::default()).unwrap();
                r.execute(c, query).unwrap_or_else(|e| panic!("{e}: {text}"));
            }
            assert!(!r.truncated() && !r.has_engine_warnings());
            let base = &r.report().queries[first].result_sets;
            let replay = &r.report().queries[first + 1].result_sets;
            let set = &base[ordinal as usize];
            assert!(!set.rows.is_empty(), "{q}");
            let col = |key: &str| set.columns.iter().position(|c| c.name == key).unwrap();
            for (i, row) in set.rows.iter().enumerate() {
                cell.row = a.visual.keys.iter().map(|k| (k.clone(), row[col(k)].clone())).collect();
                if !a.visual.secondary.is_empty() {
                    let Integer(n) = row[col("[Col]")] else { panic!() };
                    let axis = &base[1].rows[n as usize];
                    cell.row.insert("Dispatch[Sku]".into(), axis[0].clone());
                    cell.row.insert("[s]".into(), axis[1].clone());
                }
                assert_eq!(p.locate(base, &cell).unwrap(), i);
                let control = expected.clone().unwrap_or_else(|| row[col("[control]")].clone());
                assert_eq!(p.compare(base, replay, &cell, i).unwrap(), Scalar(control), "{q}");
                checked += 1;
            }
        };
        for body in [
            "[Total Units]+2", "ROUND([Total Units],0)", "SEARCH(\"z\",FORMAT([Total Units],\"0\"),,0)",
            "IF(TRUE(),[Total Units],RAND())", "VAR X = [Total Units] RETURN X+1",
            "([Total Units],1) IN {(13,1),(21,1)}",
        ] {
            let define = format!("DEFINE MEASURE Dispatch[Look] = {body}");
            // The control scans the fixture, never the instrumented measure.
            let pair = r#""v",[Look],"control",SUMX(Dispatch,Dispatch[Units])"#;
            let summary = format!("SUMMARIZECOLUMNS(Dispatch[Depot],{pair})");
            for table in [
                format!("ROW({pair})"),
                format!("SUMMARIZECOLUMNS({pair})"),
                format!("SUMMARIZECOLUMNS(Dispatch[Depot],Dispatch[Sku],Dispatch[Fee],{pair})"),
                format!("SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Depot],\"total\"),{pair})"),
                format!("TOPN(2,{summary},Dispatch[Depot],DESC)"),
                format!("SELECTCOLUMNS(KEEPFILTERS({summary}),\"key\",Dispatch[Depot],\"v\",[v],\"control\",[control])"),
                format!("SELECTCOLUMNS({summary},\"'Dispatch'[Depot]\",Dispatch[Depot],\"v\",[v],\"control\",[control])"),
                r#"ADDCOLUMNS(VALUES(Dispatch[Depot]),"v",[Look],"control",CALCULATE(SUMX(Dispatch,Dispatch[Units])))"#.into(),
                format!("CALCULATETABLE(ROW({pair}),Dispatch[Depot]=\"East\")"),
                format!("SUMMARIZECOLUMNS(TREATAS({{\"East\"}},Dispatch[Depot]),TREATAS({{\"Kit\"}},Dispatch[Sku]),{pair})"),
            ] {
                check(&format!("{define} EVALUATE {table}"), 0, "[v]", "[Total Units]", None);
            }
            for (filter, expected) in [("East", Integer(13)), ("West", Integer(3)), ("Absent", Blank)] {
                let q = format!(r#"{define} EVALUATE {{1}} EVALUATE {{2}} EVALUATE CALCULATETABLE({{[Look]}},Dispatch[Depot]="{filter}")"#);
                check(&q, 2, "[Value]", "[Total Units]", Some(expected));
            }
        }
        let matrix = r#"DEFINE MEASURE Dispatch[Look] = [Total Units]+2
            VAR CoreRows = SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d"),
                ROLLUPADDISSUBTOTAL(Dispatch[Sku],"s"),"v",[Look],"control",SUMX(Dispatch,Dispatch[Units]))
            VAR H = SUMMARIZE(CoreRows,Dispatch[Sku],[s])
            VAR R = SUMMARIZE(CoreRows,Dispatch[Depot],[d])
            EVALUATE {1}
            EVALUATE H ORDER BY [s] DESC,Dispatch[Sku]
            EVALUATE NATURALLEFTOUTERJOIN(R,SUBSTITUTEWITHINDEX(CoreRows,"Col",H,[s],DESC,Dispatch[Sku],ASC))
            ORDER BY [d] DESC,Dispatch[Depot],[Col]"#;
        check(matrix, 2, "[v]", "[Total Units]", None);
        let inline = r#"EVALUATE ADDCOLUMNS(VALUES(Dispatch[Depot]),"v",SUM(Dispatch[Units])+[Total Units],"control",CALCULATE(SUMX(Dispatch,Dispatch[Units])))"#;
        check(inline, 0, "[v]", "SUM(Dispatch[Units])", Some(Integer(21)));
        check(inline, 0, "[v]", "[Total Units]", None);
        let tuple = r#"EVALUATE ROW("v",CALCULATE([Total Units],(Dispatch[Depot],Dispatch[Sku]) IN {("East","Kit")}))"#;
        check(tuple, 0, "[v]", "[Total Units]", Some(Integer(6)));
        Ok(())
    }).unwrap();
    assert!(checked > 100);
    eprintln!("{checked} independently checked projection cells");
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "requires DispatchLab with the optional Scenario group on DAX_PORT"]
fn scenario_calculation_items() {
    use dax_contract::Outcome;
    let target = dax_live::Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
    for (item, expected) in [
        ("Same", Some(13)),
        ("Overall", Some(21)),
        ("Triple", Some(13)),
        ("Special", None),
    ] {
        for nested in [false, true] {
            let filter = format!(r#"TREATAS({{"{item}"}},Scenario[Choice])"#);
            let body = if nested {
                format!("CALCULATE([Total Units],{filter})+2")
            } else {
                "[Total Units]+2".into()
            };
            let q = if nested {
                card(&body)
            } else {
                card(&body).replace(",\"v\"", &format!(",{filter},\"v\""))
            };
            let cell = cell(0);
            let a = analyze(&fixture(), &q, &cell).unwrap();
            let path = &node(&a, "SUM ( Dispatch[Units] )").path;
            let r = probe(target, &q, &cell, Some(path), None, DEFAULT_BUDGET);
            match (expected, r.outcome) {
                (
                    Some(n),
                    Outcome::Ok {
                        engine: Some(report),
                    },
                ) => assert!(
                    report.queries.last().unwrap().result_sets[0].rows == [vec![Integer(n)]]
                ),
                (None, Outcome::Refused { .. }) => assert!(
                    r.diagnostics
                        .iter()
                        .any(|d| d.code == "probe-calculation-context")
                ),
                _ => panic!(
                    "unexpected {item} result (nested: {nested}): {:?}",
                    r.diagnostics
                ),
            }
        }
    }
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
fn desktop_probe() {
    use dax_contract::Outcome;
    let target = dax_live::Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap());
    let q = card("CALCULATE([Total Units]+2,REMOVEFILTERS(Dispatch[Depot]))");
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    let path = &node(&a, "[Total Units]").path;
    let run = |budget| probe(target, &q, &cell(0), Some(path), None, budget);
    let Outcome::Ok {
        engine: Some(report),
    } = run(DEFAULT_BUDGET).outcome
    else {
        panic!("expected a scalar")
    };
    assert!(report.queries[1].result_sets[0].rows == [vec![Integer(21)]]);
    let p = a.plan(path).unwrap();
    let broken = p.dax.replacen(
        "CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot]))",
        "[Total Units]",
        1,
    );
    assert_ne!(broken, p.dax);
    let mut runner = dax_live::Runner::new(DEFAULT_BUDGET);
    runner
        .with_connection(target, |runner, c| {
            for text in [&q, &broken] {
                let query =
                    runner.prepare(dax_live::Dax::Query(text), &dax_live::Edits::default())?;
                runner.execute(c, query)?;
            }
            Ok(())
        })
        .unwrap();
    let results = &runner.report().queries;
    let err = p
        .compare(
            &results[0].result_sets,
            &results[1].result_sets,
            &cell(0),
            0,
        )
        .unwrap_err();
    assert_eq!(err.code, "probe-recombination");
    let short = run(dax_contract::Budget {
        rows: 1,
        ..DEFAULT_BUDGET
    });
    assert!(matches!(short.outcome, Outcome::Refused { .. }));
    for (body, code) in [
        (
            "SUMX(Dispatch,SUMX(Dispatch,Dispatch[Units]+5))",
            "probe-iterator",
        ),
        ("IF(FALSE(),5,8)", "probe-unreached"),
    ] {
        let q = card(body);
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        let r = probe(
            target,
            &q,
            &cell(0),
            Some(&node(&a, "5").path),
            None,
            DEFAULT_BUDGET,
        );
        assert_eq!(r.diagnostics[0].code, code);
        let Outcome::Refused {
            engine: Some(usage),
            ..
        } = r.outcome
        else {
            panic!("expected refusal")
        };
        assert_eq!(
            usage.used.queries,
            if code == "probe-iterator" { 0 } else { 2 }
        );
    }
}
