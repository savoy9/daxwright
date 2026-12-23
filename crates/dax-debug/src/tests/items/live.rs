//! Kind: live. Only the disposable calculation-item DispatchLab described in the README.
use super::*;
use dax_contract::{Budget, EngineReport, Outcome};
use dax_live::{Dax, Edits, Runner};

fn target() -> dax_live::Target<'static> {
    dax_live::Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap())
}

fn ok(outcome: Outcome) -> EngineReport {
    match outcome {
        Outcome::Ok {
            engine: Some(report),
        } => report,
        Outcome::Refused { reason, .. } | Outcome::Degraded { reason, .. } => {
            panic!("expected checked steps: {reason}")
        }
        _ => panic!("missing report"),
    }
}

fn read<'a>(report: &'a EngineReport, node: &ProbeNode) -> &'a Value {
    let replay = node.replay.as_ref().expect("missing checked step");
    let set = &report.queries[replay.query].result_sets[replay.result_set];
    let col = set
        .columns
        .iter()
        .position(|c| Some(&c.name) == replay.column.as_ref())
        .unwrap();
    &set.rows[0][col]
}

fn check(report: &EngineReport, expected: &[&Value]) -> usize {
    let nodes = report.nodes.as_ref().unwrap();
    assert_eq!(nodes.len(), expected.len());
    for (i, (n, v)) in nodes.iter().zip(expected).enumerate() {
        assert!(read(report, n) == *v, "typed mismatch at step {i}");
    }
    expected.iter().filter(|v| ***v == Blank).count()
}

fn card_for(item: &str, name: &str, filters: &str) -> std::string::String {
    format!(
        r#"EVALUATE SUMMARIZECOLUMNS({filters},TREATAS({{"{item}"}},Scenario[Choice]),"v",IGNORE([{name}]))"#
    )
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn checked_item_values() {
    let mut count = 0;
    let mut blanks = 0;
    for (year, day, depot) in [
        (2025, 4, None),
        (2025, 4, Some("East")),
        (2025, 5, None),
        (2025, 8, None),
        (2026, 4, None),
    ] {
        let mut filters = format!("TREATAS({{DATE({year},1,{day})}},Dates[Date])");
        if let Some(key) = depot {
            filters.push_str(&format!(r#",TREATAS({{"{key}"}},Dispatch[Depot])"#));
        }
        // No active group. Original objects, explicit bounds and previous
        // dates instead of any of the debugger's time functions or copies.
        let query = format!(
            r##"EVALUATE SUMMARIZECOLUMNS({filters},
            "u",IGNORE([Total Units]),"w",IGNORE([Wrapped]),"t",IGNORE([Wrapped]*3),"a",IGNORE([Wrapped]+5),
            "periodU",IGNORE(CALCULATE([Total Units],DATESBETWEEN(Dates[Date],DATE({year},1,1),DATE({year},1,{day})))),
            "periodW",IGNORE(CALCULATE([Wrapped],DATESBETWEEN(Dates[Date],DATE({year},1,1),DATE({year},1,{day})))),
            "prevU",IGNORE(CALCULATE([Total Units],Dates[Date]=DATE({year},1,{day}-1))),
            "prevW",IGNORE(CALCULATE([Wrapped],Dates[Date]=DATE({year},1,{day}-1))),
            "lastU",IGNORE(CALCULATE([Total Units],Dates[Date]=DATE({year}-1,1,{day}))),
            "lastW",IGNORE(CALCULATE([Wrapped],Dates[Date]=DATE({year}-1,1,{day}))),
            "growth",IGNORE(VAR d=CALCULATE([Wrapped],Dates[Date]=DATE({year},1,{day}-1)) RETURN DIVIDE([Wrapped]-d,d)),
            "stack",IGNORE(([Wrapped]+5)*3),"pattern",IGNORE(IF(HASONEVALUE(Dispatch[Depot]) && MAX(Dispatch[Depot])="East","0.00","0.000")),
            "two",2,"special",99,"byname",77,"label","Wrapped","static","#,0")"##
        );
        let oracle =
            ok(dax_live::run(target(), Dax::Query(&query), None, dax_live::DEFAULT_BUDGET).outcome);
        let [
            u,
            w,
            t,
            a,
            pu,
            pw,
            prev_u,
            prev_w,
            ly_u,
            ly_w,
            delta,
            stack,
            fmt,
            two,
            special,
            byname,
            label,
            pattern,
        ] = oracle.queries[0].result_sets[0].rows[0].as_slice()
        else {
            panic!("oracle schema")
        };
        let mut cases = vec![
            ("Triple", "Wrapped", vec![t, w, u, u, two]),
            ("Plus", "Wrapped", vec![a, w, u, u, two]),
            ("Stack", "Wrapped", vec![stack, a, w, u, u, two]),
            ("YTD", "Wrapped", vec![pw, pw, pu, pu, two]),
            ("MTD", "Wrapped", vec![pw, pw, pu, pu, two]),
            ("QTD", "Wrapped", vec![pw, pw, pu, pu, two]),
            (
                "Previous",
                "Wrapped",
                vec![prev_w, prev_w, prev_u, prev_u, two],
            ),
            ("LY", "Wrapped", vec![ly_w, ly_w, ly_u, ly_u, two]),
            ("Special", "Wrapped", vec![w, w, u, u, two]),
            ("Special", "Total Units", vec![special]),
            ("ByName", "Wrapped", vec![byname]),
            ("ByName", "Total Units", vec![u, u]),
            ("Label", "Wrapped", vec![label]),
            ("Pattern", "Total Units", vec![pattern]),
            ("Pattern", "Wrapped", vec![fmt]),
        ];
        if !matches!(prev_w, Blank | Integer(0)) {
            cases.push((
                "Delta",
                "Wrapped",
                vec![delta, w, w, u, u, two, prev_w, prev_w, prev_u, prev_u, two],
            ));
        }
        for (item, name, expected) in cases {
            let q = if item == "Stack" {
                card_for(
                    "Triple",
                    name,
                    &format!(r#"{filters},TREATAS({{"Add"}},'Offset'[Choice])"#),
                )
            } else {
                card_for(item, name, &filters)
            };
            let report = ok(explain(target(), &q, &cell(0), None, None, EXPLAIN_BUDGET).outcome);
            blanks += check(&report, &expected);
            count += expected.len();
            let at = if item == "Delta" {
                8
            } else {
                expected.len().saturating_sub(2)
            };
            let path = &report.nodes.as_ref().unwrap()[at].path;
            let single =
                ok(probe(target(), &q, &cell(0), Some(path), None, DEFAULT_BUDGET).outcome);
            assert_eq!(single.used.queries, 3);
            assert!(single.queries[2].result_sets[0].rows[0][0] == *expected[at]);
            count += 1;
            blanks += usize::from(*expected[at] == Blank);
        }
    }
    eprintln!("{count} typed item comparisons, including {blanks} blanks");
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn checked_item_paths_and_stops() {
    let date = "TREATAS({DATE(2025,1,4)},Dates[Date])";
    let q = card_for("Delta", "Wrapped", date);
    let list = ok(probe(target(), &q, &cell(0), None, None, DEFAULT_BUDGET).outcome);
    assert_eq!(list.used.queries, 0);
    let tree = ok(explain(target(), &q, &cell(0), None, None, EXPLAIN_BUDGET).outcome);
    let nodes = tree.nodes.as_ref().unwrap();
    for n in nodes {
        assert_eq!(
            list.nodes
                .as_ref()
                .unwrap()
                .iter()
                .filter(|p| p.path == n.path)
                .count(),
            1
        );
    }
    let short = Budget {
        queries: 2,
        ..DEFAULT_BUDGET
    };
    let Outcome::Refused {
        engine: Some(usage),
        ..
    } = probe(target(), &q, &cell(0), Some(&nodes[8].path), None, short).outcome
    else {
        panic!("exceeded budget")
    };
    assert_eq!(usage.used.queries, 2);
    assert_eq!(usage.queries.unwrap().len(), 2);
    for (item, name, day) in [
        ("Delta", "Wrapped", 2),
        ("Delta", "Wrapped", 1),
        ("Trap", "Wrapped", 4),
        ("Triple", "Masked", 4),
        ("Side", "Wrapped", 4),
        ("Triple", "Shift", 4),
    ] {
        let q = card_for(
            item,
            name,
            &format!("TREATAS({{DATE(2025,1,{day})}},Dates[Date])"),
        );
        let Outcome::Refused {
            engine: Some(usage),
            ..
        } = explain(target(), &q, &cell(0), None, None, EXPLAIN_BUDGET).outcome
        else {
            panic!("unexpected answer for {item} on {name}")
        };
        assert!(usage.nodes.unwrap().iter().all(|n| n.replay.is_none()));
    }
    let local = format!(
        r#"DEFINE MEASURE Dispatch[Caller] = CALCULATE([Wrapped],Scenario[Choice]="Trap")+CALCULATE([Wrapped],Scenario[Choice]="Triple")
        EVALUATE SUMMARIZECOLUMNS({date},"v",IGNORE([Caller]))"#
    );
    let Outcome::Degraded {
        engine: Some(report),
        ..
    } = explain(target(), &local, &cell(0), None, None, EXPLAIN_BUDGET).outcome
    else {
        panic!("expected local refusal")
    };
    let children: Vec<_> = report
        .nodes
        .as_ref()
        .unwrap()
        .iter()
        .filter(|n| n.expression == "[Total Units]")
        .collect();
    assert_eq!(
        children[0].refusal.as_ref().unwrap().code,
        "probe-calculation-context"
    );
    assert!(read(&report, children[1]) == read(&tree, &nodes[3]));
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn damaged_item_replays() {
    let mut runner = Runner::new(Budget {
        queries: 12,
        ..EXPLAIN_BUDGET
    });
    runner
        .with_catalog(target(), |r, c, catalog| {
            let live = r.load(c, catalog)?;
            let q = card_for("YTD", "Wrapped", "TREATAS({DATE(2025,1,4)},Dates[Date])");
            let mut a = analyze_query(&live.model, &q, &cell(0)).unwrap();
            let mut run = |text: &str| {
                let prepared = r.prepare(Dax::Query(text), &Edits::default()).unwrap();
                let sets = r.execute_replay(c, prepared).unwrap();
                assert!(!sets.is_empty() && !r.truncated());
                sets
            };
            let base = run(&q);
            let plan = a.selection_plan(&live.model).unwrap();
            let selections = run(&plan.dax);
            let names = a.selections(&base, &selections, 0, &plan).unwrap();
            a.apply_items(&live.model, &names, false);
            let p = a.plan(&node(&a, "[Total Units]").path).unwrap();
            assert!(p.compare(&base, &run(&p.dax), &cell(0), 0).is_ok());
            for (from, to, code) in [
                ("DATESYTD(Dates[Date])", "VALUES(Dates[Date])", "probe-root"),
                ("__dwseed] =\n7", "__dwseed] =\n8", "probe-sentinel"),
                (",\"YTD\")", ",\"MTD\")", "probe-calculation-context"),
                (
                    "VAR __dwcaptured = ",
                    "VAR __dwcaptured = 1+",
                    "probe-recombination",
                ),
            ] {
                let damaged = p.dax.replace(from, to);
                assert_ne!(p.dax, damaged);
                assert_eq!(
                    p.compare(&base, &run(&damaged), &cell(0), 0)
                        .expect_err("damage not detected")
                        .code,
                    code
                );
            }
            Ok(())
        })
        .unwrap();
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn grouped_items_and_period_boundaries() {
    let mut count = 0;
    let mut blanks = 0;
    for (month, quarter) in [(1, 1), (2, 1), (4, 4)] {
        let date = format!("TREATAS({{DATE(2025,{month},4)}},Dates[Date])");
        let q = format!(
            r#"EVALUATE SUMMARIZECOLUMNS(
            ROLLUPADDISSUBTOTAL(Scenario[Choice],"total"),{date},
            TREATAS({{"Triple","MTD","QTD","YTD"}},Scenario[Choice]),"v",IGNORE([Wrapped]))
            ORDER BY [total],Scenario[Choice]"#
        );
        for (item, first) in [
            ("MTD", month),
            ("QTD", quarter),
            ("YTD", 1),
            ("Triple", month),
            ("", month),
        ] {
            let mut cell = cell(0);
            cell.row.insert(
                "Scenario[Choice]".into(),
                if item.is_empty() {
                    Blank
                } else {
                    String(item.into())
                },
            );
            cell.row.insert("[total]".into(), Boolean(item.is_empty()));
            let from = if matches!(item, "Triple" | "") { 4 } else { 1 };
            let oracle = format!(
                r#"EVALUATE CALCULATETABLE(
                ROW("body",[Wrapped],"child",[Total Units],"triple",3*[Wrapped],"literal",2),
                DATESBETWEEN(Dates[Date],DATE(2025,{first},{from}),DATE(2025,{month},4)))"#
            );
            let control = ok(dax_live::run(
                target(),
                Dax::Query(&oracle),
                None,
                dax_live::DEFAULT_BUDGET,
            )
            .outcome);
            let [body, child, triple, two] = control.queries[0].result_sets[0].rows[0].as_slice()
            else {
                panic!("oracle schema")
            };
            let mut expected = vec![body, child, child, two];
            if !item.is_empty() {
                expected.insert(0, if item == "Triple" { triple } else { body })
            }
            let report = ok(explain(target(), &q, &cell, None, None, EXPLAIN_BUDGET).outcome);
            blanks += check(&report, &expected);
            count += expected.len();
        }
    }
    eprintln!("{count} grouped comparisons, including {blanks} blanks");
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn item_selection_stays_visible_in_the_body() {
    let q = r#"DEFINE MEASURE Dispatch[SeenLength]=LEN(SELECTEDVALUE(Scenario[Choice]))
        EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple"},Scenario[Choice]),"v",IGNORE([SeenLength]))"#;
    let oracle = r#"EVALUATE ROW("root",3*LEN("Triple"),"body",LEN("Triple"),"choice","Triple")"#;
    let control =
        ok(dax_live::run(target(), Dax::Query(oracle), None, dax_live::DEFAULT_BUDGET).outcome);
    let report = ok(explain(target(), q, &cell(0), None, None, EXPLAIN_BUDGET).outcome);
    let expected = control.queries[0].result_sets[0].rows[0]
        .iter()
        .collect::<Vec<_>>();
    check(&report, &expected);
}
