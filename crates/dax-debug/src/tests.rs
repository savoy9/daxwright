//! Kind: fixture. Invented dispatch calendar, projections and rowsets only.
use super::*;
use dax_contract::{
    Column, ResultSet,
    Value::{self, *},
};
use dax_model::{CalculationGroup, CalculationItem, DataType, Measure, Mode, Table};
use replay::Answer::Scalar;

pub(super) fn fixture() -> Model {
    let load = dax_model::load_tmdl([(
        "Dispatch.tmdl",
        include_str!(
            "../../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition/tables/Dispatch.tmdl"
        ),
    )]);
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
fn node<'a>(a: &'a Analysis, expression: &str) -> &'a ProbeNode {
    a.nodes()
        .iter()
        .find(|n| n.expression == expression)
        .expect("missing node")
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
    replay[0].columns[4].name = "other".into();
    assert_eq!(compare(&replay).unwrap_err().code, "probe-column");
    replay[0].columns[4].name = replay[0].columns[9].name.clone();
    assert!(compare(&replay).is_err());
}

#[test]
fn checks_dependencies_and_all_untested_contexts() {
    let mut m = fixture();
    for expr in [
        "[Unknown]",
        "USERCULTURE()",
        "COUNTROWS(WINDOW(1,ABS,2,ABS,Dispatch))",
        "COUNTROWS(GROUPBY(Dispatch,Dispatch[Sku]))",
    ] {
        refused(&m, &card(expr), "probe-untested");
    }
    refused(&m, &card("IF(TRUE(),1,RAND())"), "probe-volatile");
    m.tables[0].measures[0].expression = Some("NOW()".into());
    let d = analyze(&m, &card("[Total Units]+1"), &cell(0))
        .err()
        .unwrap();
    assert_eq!(d.code, "probe-volatile");
    assert!(matches!(d.span.source, Source::Model { .. }) && d.span.end == 5);
    m.tables[0].measures[0].expression = None;
    refused(&m, &card("[Total Units]"), "probe-untested");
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
fn identity_and_value_changes_are_distinct() {
    for (body, code) in [
        ("SELECTEDMEASURE()*3", "probe-calculation-value"),
        ("ISSELECTEDMEASURE([Boxes])", "probe-measure-identity"),
        ("SELECTEDMEASURENAME()", "probe-measure-identity"),
        ("SELECTEDMEASURE()", "probe-calculation-context"),
    ] {
        let mut m = fixture();
        m.tables[0].calculation_group = Some(CalculationGroup {
            items: vec![
                CalculationItem {
                    name: "Other".into(),
                    expression: Some("SELECTEDMEASURE()*2".into()),
                    ..Default::default()
                },
                CalculationItem {
                    name: "East".into(),
                    expression: Some(body.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        refused(&m, &card("[Boxes]"), code);
    }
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
    assert_eq!(
        node(&b, "5").refusal.as_ref().unwrap().code,
        "probe-untested"
    );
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
fn row_plans_keep_the_input_and_body_and_never_batch() {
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
    let replay::Answer::Rows(rows, info) = run(packet.clone(), Integer(3), Integer(10)).unwrap()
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
    let replay::Answer::Rows(empty, info) =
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
    let replay::Answer::Rows(wrong, _) = plan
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
        report.queries[predicate.query].result_sets[0].rows[0].last(),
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
fn paired_filter_is_preserved_only_with_known_lineage() {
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
        assert!(analyze(&m, &q, &cell(1)).is_err());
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
    refused(
        &fixture(),
        &q.replace(",Dispatch[Depot],1", ""),
        "probe-untested",
    );
}

#[test]
fn scalar_sibling_survives_partial_grouping_but_not_a_volatile_dependency() {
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
    refused(&fixture(), &volatile, "probe-volatile");
}

#[test]
fn unsupported_table_and_lazy_positions_cannot_be_selected() {
    let q = card(
        "VAR SetX = VALUES(Dispatch[Sku]) VAR Weak = 42 RETURN IF(FALSE(),Weak,COUNTROWS(SetX))",
    );
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    for text in ["VALUES(Dispatch[Sku])", "SetX", "42"] {
        let n = node(&a, text);
        assert!(n.refusal.is_some() && a.plan(&n.path).is_err())
    }
    assert!(a.plan(&node(&a, "Weak").path).is_ok());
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
