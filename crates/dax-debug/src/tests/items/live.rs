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
        .with_model(target(), false, "Model changed.", |r, c, live, _| {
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

fn checked_rows(report: &EngineReport, node: &ProbeNode, expected: &[Vec<Value>], column: usize) {
    let replay = node.replay.as_ref().unwrap();
    let rows = replay.rows.as_ref().unwrap();
    let data = &report.queries[replay.query].result_sets[replay.result_set];
    assert!(!rows.truncated && rows.skipped.is_empty() && rows.children.is_none());
    assert_eq!(rows.row_count as usize, expected.len());
    let mut actual = data.rows.clone();
    for row in expected {
        let wanted = [&row[0], &row[column]];
        let pos = actual
            .iter()
            .position(|r| r.iter().eq(wanted))
            .unwrap_or_else(|| panic!("missing {wanted:?} at {}: {actual:?}", node.expression));
        actual.swap_remove(pos);
    }
    assert!(actual.is_empty());
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn iterator_items_apply_once_at_the_selected_call() {
    // Group independently by SKU, with no active items or debugger projections.
    let expected = ok(dax_live::run(
        target(),
        Dax::Query(
            r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Sku],"u",[Total Units],"w",[Wrapped],
            "lower",[Wrapped]+5,"stack",3*([Wrapped]+5),"triple",[Wrapped]*3,"one",1,"two",2)"#,
        ),
        None,
        DEFAULT_BUDGET,
    )
    .outcome);
    let rows = &expected.queries[0].result_sets[0].rows;
    assert_eq!(rows.len(), 3);
    for (outer, stack, root) in [
        (true, true, 150),
        (false, true, 174),
        (true, false, 135),
        (false, false, 129),
    ] {
        let (outer_filters, child) = if outer {
            (
                if stack {
                    r#"TREATAS({"Triple"},Scenario[Choice]),TREATAS({"Add"},'Offset'[Choice]),"#
                } else {
                    r#"TREATAS({"Triple"},Scenario[Choice]),"#
                },
                "[Wrapped]",
            )
        } else {
            (
                "",
                if stack {
                    r#"CALCULATE([Wrapped],Scenario[Choice]="Triple",'Offset'[Choice]="Add")"#
                } else {
                    r#"CALCULATE([Wrapped],Scenario[Choice]="Triple")"#
                },
            )
        };
        let q = format!(
            r#"DEFINE MEASURE Dispatch[Score]=SUMX(VALUES(Dispatch[Sku]),{child}+1)
            EVALUATE SUMMARIZECOLUMNS({outer_filters}"v",IGNORE([Score]))"#
        );
        let result = explain(target(), &q, &cell(0), None, None, EXPLAIN_BUDGET);
        let report = match result.outcome {
            Outcome::Ok { engine: Some(r) } => r,
            Outcome::Degraded {
                engine: Some(r), ..
            } if !outer => r,
            _ => panic!("outer={outer}, stack={stack}: {:?}", result.diagnostics),
        };
        let nodes = report.nodes.as_ref().unwrap();
        assert_eq!(*read(&report, &nodes[0]), Integer(root));
        let get = |expr: &str| {
            nodes
                .iter()
                .find(|n| n.expression == expr)
                .unwrap_or_else(|| panic!("missing {expr} in {nodes:?}"))
        };
        for (expr, col) in [
            ("[Total Units]", 1),
            ("SUM ( Dispatch[Units] )", 1),
            ("[Total Units] * 2", 2),
            ("2", 7),
            ("1", 6),
        ] {
            let n = get(expr);
            assert!(
                n.refusal.is_none(),
                "{outer} {stack} {expr} {:?}",
                n.refusal
            );
            checked_rows(&report, n, rows, col);
        }
        if !outer {
            checked_rows(
                &report,
                get("SELECTEDMEASURE()*3"),
                rows,
                if stack { 4 } else { 5 },
            );
            if stack {
                checked_rows(&report, get("SELECTEDMEASURE()+5"), rows, 3);
            }
        }
        let path = &get("[Total Units]").path;
        let single = ok(probe(target(), &q, &cell(0), Some(path), None, DEFAULT_BUDGET).outcome);
        checked_rows(&single, &single.nodes.as_ref().unwrap()[0], rows, 1);
        assert_eq!(single.used.queries, 4);
    }
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn iterator_items_reject_damaged_rows_even_when_the_root_cancels() {
    let mut runner = Runner::new(EXPLAIN_BUDGET);
    runner
        .with_model(target(), false, "Model changed.", |r, c, live, _| {
            let q = r#"DEFINE MEASURE Dispatch[Score]=SUMX(VALUES(Dispatch[Sku]),[Total Units]*0)
            EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple"},Scenario[Choice]),"v",IGNORE([Score]))"#;
            let mut a = analyze_query(&live.model, q, &cell(0)).unwrap();
            let mut run = |text: &str| {
                let prepared = r.prepare(Dax::Query(text), &Edits::default()).unwrap();
                let sets = r.execute_replay(c, prepared).unwrap();
                assert!(!sets.is_empty() && !r.truncated());
                sets
            };
            let base = run(q);
            let plan = a.selection_plan(&live.model).unwrap();
            let selections = run(&plan.dax);
            let names = a.selections(&base, &selections, 0, &plan).unwrap();
            a.apply_items(&live.model, &names, false);
            let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
            let proof = a.proof(&live.model, at, &cell(0)).unwrap().unwrap();
            let evidence = run(&proof.plan.dax);
            let packet = proof.evidence(&base, &evidence, 0).unwrap();
            let p = a.build(&[at], false, 100).unwrap();
            let check = |sets: &[ResultSet]| p.single(&base, sets, &cell(0), 0, Some(packet));
            assert!(check(&run(&p.dax)).is_ok());
            for (from, to, code) in [
                (
                    "CALCULATE(SUM ( Dispatch[Units] ))",
                    "[Total Units]",
                    "probe-row-proof",
                ),
                (
                    "CALCULATE(SUM ( Dispatch[Units] ))",
                    "SUM ( Dispatch[Units] )",
                    "probe-row-proof",
                ),
                ("__dwseed] =\n7", "__dwseed] =\n8", "probe-sentinel"),
                (",\"Triple\")", ",\"Plus\")", "probe-calculation-context"),
            ] {
                let damaged = p.dax.replace(from, to);
                assert_ne!(damaged, p.dax);
                assert_eq!(check(&run(&damaged)).unwrap_err().code, code);
            }
            let short = a.build(&[at], false, 1).unwrap();
            assert_eq!(
                short
                    .single(&base, &run(&short.dax), &cell(0), 0, Some(packet))
                    .unwrap_err()
                    .code,
                "probe-row-limit"
            );

            let q = r#"DEFINE MEASURE Dispatch[Score]=SUMX(VALUES(Dispatch[Sku]),
                CALCULATE([Wrapped],Scenario[Choice]="Triple")*0)
                EVALUATE SUMMARIZECOLUMNS("v",IGNORE([Score]))"#;
            let mut a = analyze_query(&live.model, q, &cell(0)).unwrap();
            let base = run(q);
            let selection = a.selection_plan(&live.model).unwrap();
            let sets = run(&selection.dax);
            let names = a.selections(&base, &sets, 0, &selection).unwrap();
            a.apply_items(&live.model, &names, false);
            let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
            let proof = a.proof(&live.model, at, &cell(0)).unwrap().unwrap();
            let evidence = run(&proof.plan.dax);
            let packet = proof.evidence(&base, &evidence, 0).unwrap();
            let p = a.build(&[at], false, 100).unwrap();
            assert!(
                p.single(&base, &run(&p.dax), &cell(0), 0, Some(packet))
                    .is_ok()
            );
            let context::Frame::Applied(item) = a.frames[at].last_mut().unwrap() else {
                panic!()
            };
            let item = std::rc::Rc::get_mut(item).unwrap();
            item.root = format!("CURRENCY({})", item.root);
            let p = a.build(&[at], false, 100).unwrap();
            assert_eq!(
                p.single(&base, &run(&p.dax), &cell(0), 0, Some(packet))
                    .unwrap_err()
                    .code,
                "probe-calculation-context"
            );
            Ok(())
        })
        .unwrap();
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn inline_measure_call_checks_the_item_in_its_own_context() {
    let q = r#"EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple"},Scenario[Choice]),"v",IGNORE([Wrapped]+2))"#;
    let report = ok(explain(target(), q, &cell(0), None, None, EXPLAIN_BUDGET).outcome);
    let steps = report.nodes.as_ref().unwrap();
    for (expr, expected) in [("SELECTEDMEASURE()*3", 126), ("[Total Units]", 21)] {
        let n = steps.iter().find(|n| n.expression == expr).unwrap();
        assert_eq!(*read(&report, n), Integer(expected));
    }
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn iterator_items_empty_average_uses_the_engines_item_type() {
    let q = r#"DEFINE MEASURE Dispatch[Score]=AVERAGEX(VALUES(Dispatch[Sku]),[Total Units]+12)
        EVALUATE SUMMARIZECOLUMNS(TREATAS({"Absent"},Dispatch[Depot]),
        TREATAS({"Plus"},Scenario[Choice]),"v",IGNORE([Score]))"#;
    let report = ok(explain(target(), q, &cell(0), None, None, EXPLAIN_BUDGET).outcome);
    let nodes = report.nodes.as_ref().unwrap();
    assert_eq!(*read(&report, &nodes[0]), Integer(5));
    assert_eq!(*read(&report, &nodes[1]), Blank);
    for n in &nodes[2..] {
        checked_rows(&report, n, &[], 1);
    }
    let stacked = q.replace(
        r#"TREATAS({"Plus"},Scenario[Choice])"#,
        r#"TREATAS({"Triple"},Scenario[Choice]),TREATAS({"Add"},'Offset'[Choice])"#,
    );
    let native = |q: &str| {
        let report = ok(dax_live::run(target(), Dax::Query(q), None, DEFAULT_BUDGET).outcome);
        report.queries[0].result_sets[0].rows[0][0].clone()
    };
    let lower = stacked.replace(r#"TREATAS({"Triple"},Scenario[Choice]),"#, "");
    let report = ok(explain(target(), &stacked, &cell(0), None, None, EXPLAIN_BUDGET).outcome);
    let nodes = report.nodes.as_ref().unwrap();
    assert_eq!(*read(&report, &nodes[0]), native(&stacked));
    assert_eq!(*read(&report, &nodes[1]), native(&lower));
    assert_eq!(*read(&report, &nodes[2]), Blank);
    for n in &nodes[3..] {
        checked_rows(&report, n, &[], 1);
    }
}

#[test]
#[ignore = "needs the calculation-item DispatchLab on DAX_PORT"]
fn iterator_items_check_the_transitioned_selection_on_every_row() {
    let oracle = ok(dax_live::run(
        target(),
        Dax::Query(r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Sku],"units",SUM(Dispatch[Units]))"#),
        None,
        DEFAULT_BUDGET,
    )
    .outcome);
    let check = |q: &str| {
        let list = ok(probe(target(), q, &cell(0), None, None, DEFAULT_BUDGET).outcome);
        let path = &list
            .nodes
            .as_ref()
            .unwrap()
            .iter()
            .find(|n| n.expression == "[Total Units]" && n.path.len() == 2)
            .unwrap()
            .path;
        probe(target(), q, &cell(0), Some(path), None, DEFAULT_BUDGET)
    };
    let inline = r#"EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple"},Scenario[Choice]),
        "v",IGNORE(SUMX(VALUES(Dispatch[Sku]),[Wrapped]+1)))"#;
    let report = ok(check(inline).outcome);
    checked_rows(
        &report,
        &report.nodes.as_ref().unwrap()[0],
        &oracle.queries[0].result_sets[0].rows,
        1,
    );
    let changed = inline.replace(
        "[Wrapped]",
        r#"CALCULATE([Wrapped],Scenario[Choice]="Plus")"#,
    );
    let report = ok(check(&changed).outcome);
    checked_rows(
        &report,
        &report.nodes.as_ref().unwrap()[0],
        &oracle.queries[0].result_sets[0].rows,
        1,
    );
    let mixed = r#"EVALUATE SUMMARIZECOLUMNS(TREATAS({"Triple","Plus"},Scenario[Choice]),
        "v",IGNORE(SUMX(VALUES(Scenario[Choice]),[Wrapped]*0)))"#;
    let result = check(mixed);
    assert!(matches!(result.outcome, Outcome::Refused { .. }));
    assert_eq!(result.diagnostics[0].code, "probe-calculation-context");
}
