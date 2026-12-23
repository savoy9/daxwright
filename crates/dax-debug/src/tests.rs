//! Kind: fixture. Invented dispatch calendar, projections and rowsets only.
use super::*;
use dax_contract::{
    Column, ResultSet,
    Value::{self, *},
};
use dax_model::{CalculationGroup, CalculationItem, DataType, Measure, Mode, Table};

fn fixture() -> Model {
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

fn cell(result_set: u32) -> Cell {
    Cell {
        result_set,
        column: "[v]".into(),
        row: Default::default(),
    }
}
fn card(body: &str) -> std::string::String {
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
    m.roles.push(Default::default());
    refused(&m, &card("1"), "probe-rls-untested");
    let mut m = fixture();
    m.tables[0].partitions.clear();
    refused(&m, &card("1"), "probe-metadata");
}

#[test]
fn storage_does_not_change_the_probe_or_bypass_security() {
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
        refused(&m, &query, "probe-rls-untested");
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
        "probe-iterator"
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
    assert_eq!(p.compare(&base, &replay, &c, row).unwrap(), Blank);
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
        ("SUMX(Dispatch,Dispatch[Units]+5)", "probe-iterator"),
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
