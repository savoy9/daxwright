//! Requires the synthetic Desktop model described in the crate README.
use super::*;
use dax_contract::{Budget, Outcome, ProbeRows};
use dax_live::{Dax, Edits, Runner, Sessions, Target};

fn desktop() -> Target<'static> {
    Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap())
}

fn query(body: &str) -> std::string::String {
    format!(r#"DEFINE MEASURE Flow[Score]={body} EVALUATE SUMMARIZECOLUMNS("v",IGNORE([Score]))"#)
}

fn run(r: &mut Runner, c: &mut Sessions, dax: &str) -> Vec<ResultSet> {
    let q = r.prepare(Dax::Query(dax), &Edits::default()).unwrap();
    let sets = r.execute_replay(c, q).unwrap();
    assert!(
        !r.truncated() && !sets.is_empty(),
        "missing engine evidence"
    );
    sets
}

fn lab(mut check: impl FnMut(&mut Runner, &mut Sessions, &Model)) {
    let mut runner = Runner::new(Budget {
        queries: 1000,
        rows: 100_000,
        time_ms: 180_000,
    });
    runner
        .with_model(desktop(), false, "Model changed.", |r, c, live, _| {
            check(r, c, &live.model);
            Ok(())
        })
        .unwrap();
}

fn checked(
    r: &mut Runner,
    c: &mut Sessions,
    model: &Model,
    a: &Analysis,
    step: &str,
    cell: &Cell,
) -> (ResultSet, ProbeRows) {
    let at = a.occurrence(&node(a, step).path).unwrap();
    let plan = a.build(&[at], false, 100).unwrap();
    let base = run(r, c, &a.query);
    let row = a.locate(&base, cell).unwrap();
    let proof = a.proof(model, at, cell).unwrap().unwrap();
    let evidence = run(r, c, &proof.plan.dax);
    let packet = proof.evidence(&base, &evidence, row).unwrap();
    let actual = run(r, c, &plan.dax);
    let replay::Answer::Rows(data, rows, _) = plan
        .compare_with(&base, &actual, cell, row, Some(packet))
        .unwrap()
        .pop()
        .unwrap()
        .value
        .unwrap()
    else {
        panic!()
    };
    assert!(!rows.truncated);
    (data, rows)
}

fn same(mut rows: Vec<Vec<Value>>, expected: &[Vec<Value>]) {
    assert_eq!(rows.len(), expected.len());
    for row in expected {
        let pos = rows
            .iter()
            .position(|v| v == row)
            .expect("independent typed row missing");
        rows.swap_remove(pos);
    }
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_measure_boundary_and_budgets() {
    let q = r#"DEFINE MEASURE Flow[ByItem]=MAXX(VALUES(Flow[Item]),[Units])
        MEASURE Flow[Score]=SUMX(VALUES(Outlet[Shop]),IF(Outlet[Shop]<>2,[ByItem],-1))
        EVALUATE SUMMARIZECOLUMNS("v",IGNORE([Score]))"#;
    let Outcome::Ok { engine: Some(list) } =
        probe(desktop(), q, &cell(0), None, None, DEFAULT_BUDGET).outcome
    else {
        panic!()
    };
    let nodes = list.nodes.unwrap();
    let path = &nodes
        .iter()
        .find(|n| n.expression == "[Units]")
        .unwrap()
        .path;
    assert_eq!(path.len(), 2);
    let select = |budget| probe(desktop(), q, &cell(0), Some(path), None, budget);
    let result = select(DEFAULT_BUDGET);
    let Outcome::Ok {
        engine: Some(report),
    } = result.outcome
    else {
        panic!("{:?}", result.diagnostics)
    };
    let playback = report.nodes.as_ref().unwrap()[0].replay.as_ref().unwrap();
    let rows = playback.rows.as_ref().unwrap();
    let data = &report.queries[playback.query].result_sets[playback.result_set];
    let mut actual = vec![];
    let mut skipped = 0;
    for (row, bag) in data.rows.iter().zip(rows.children.as_ref().unwrap()) {
        match bag {
            ProbeChildren::Reached { data, .. } => {
                for inner in &data.rows {
                    actual.push(vec![row[0].clone(), inner[0].clone(), inner[1].clone()]);
                }
            }
            ProbeChildren::Skipped => {
                assert!(row[0] == Integer(2));
                skipped += 1;
            }
        }
    }
    assert_eq!(skipped, 1);
    let truth = r#"EVALUATE FILTER(SUMMARIZECOLUMNS(Outlet[Shop],Flow[Item],"qty",SUM(Flow[Qty])),Outlet[Shop]<>2)"#;
    let Outcome::Ok {
        engine: Some(oracle),
    } = dax_live::run(desktop(), Dax::Query(truth), None, DEFAULT_BUDGET).outcome
    else {
        panic!()
    };
    same(actual, &oracle.queries[0].result_sets[0].rows);
    for budget in [
        Budget {
            queries: 2,
            ..DEFAULT_BUDGET
        },
        Budget {
            rows: report.used.rows - 1,
            ..DEFAULT_BUDGET
        },
    ] {
        let Outcome::Refused {
            engine: Some(usage),
            ..
        } = select(budget).outcome
        else {
            panic!()
        };
        assert!(usage.used.queries <= budget.queries && usage.used.rows <= budget.rows);
        assert_eq!(usage.queries.unwrap().len(), usage.used.queries as usize);
    }
}

const GRID: &str = r#"SUMMARIZECOLUMNS(Outlet[Shop],Ink[Item],"qty",SUM(Flow[Qty]),"keep",1)"#;
const TOPS: &str = r#"SUMMARIZECOLUMNS(Outlet[Shop],"best",MAX(Flow[Qty]))"#;

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_verification_limits() {
    let q = query("SUMX(DISTINCT(Outlet[Shop]),1)");
    let Outcome::Ok { engine: Some(list) } =
        probe(desktop(), &q, &cell(0), None, None, DEFAULT_BUDGET).outcome
    else {
        panic!()
    };
    let nodes = list.nodes.unwrap();
    let path = &nodes.iter().find(|n| n.expression == "1").unwrap().path;
    for explain_step in [false, true] {
        let run = |queries, rows| {
            let budget = Budget {
                queries,
                rows,
                ..DEFAULT_BUDGET
            };
            if explain_step {
                explain(desktop(), &q, &cell(0), Some(path), None, budget)
            } else {
                probe(desktop(), &q, &cell(0), Some(path), None, budget)
            }
        };
        let result = run(3, 11);
        let Outcome::Ok {
            engine: Some(report),
        } = result.outcome
        else {
            panic!("{:?}", result.diagnostics);
        };
        assert_eq!((report.used.queries, report.used.rows), (3, 11));
        let replay = report.nodes.as_ref().unwrap()[0].replay.as_ref().unwrap();
        assert_eq!(replay.query, 2);
        for (queries, rows, used, probe_code, message) in [
            (
                2,
                11,
                (1, 1),
                "probe-budget",
                "Need two queries to verify iterator rows.",
            ),
            (
                3,
                3,
                (1, 1),
                "probe-row-limit",
                "Not enough rows left for a complete replay.",
            ),
            (
                3,
                10,
                (2, 6),
                "probe-budget",
                "Not enough rows left for a complete replay.",
            ),
        ] {
            let result = run(queries, rows);
            let Outcome::Refused {
                engine: Some(usage),
                ..
            } = result.outcome
            else {
                panic!("published unverified rows");
            };
            assert_eq!((usage.used.queries, usage.used.rows), used);
            assert_eq!(usage.queries.unwrap().len(), used.0 as usize);
            assert_eq!(result.truncated, explain_step);
            let d = result.diagnostics.last().unwrap();
            if explain_step {
                assert_eq!(d.code, "explain-budget");
                assert_eq!(d.message, message);
                assert!(usage.nodes.unwrap()[0].replay.is_none());
            } else {
                assert_eq!(d.code, probe_code);
                assert_eq!(
                    d.message,
                    match rows {
                        3 => "Row probes need a limit from 1 to 1000 and room in the row budget.",
                        10 => "Insufficient budget for complete iterator rows.",
                        _ => message,
                    }
                );
            }
        }
    }
    let short = Budget {
        queries: 3,
        ..DEFAULT_BUDGET
    };
    let result = explain(desktop(), &q, &cell(0), None, None, short);
    let Outcome::Degraded {
        engine: Some(report),
        ..
    } = result.outcome
    else {
        panic!("expected a partial explanation")
    };
    let nodes = report.nodes.unwrap();
    assert!(nodes[0].replay.is_some());
    let missing = nodes.iter().find(|n| &n.path == path).unwrap();
    assert!(missing.replay.is_none());
    assert_eq!(missing.refusal.as_ref().unwrap().code, "explain-budget");
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_exact_types() {
    lab(|r, c, model| {
        for (body, step, control) in [
            (
                "INT(Outlet[Shop]/3)",
                "Outlet[Shop]/3",
                "DIVIDE(MAX(Outlet[Shop]),3)",
            ),
            (
                "CURRENCY(Outlet[Shop]/10000)",
                "CURRENCY(Outlet[Shop]/10000)",
                "CURRENCY(MAX(Outlet[Shop])*0.0001)",
            ),
            (
                "IF(Outlet[Shop]>2,1,0)",
                "Outlet[Shop]>2",
                r#"SELECTEDVALUE(Outlet[Area])=="B""#,
            ),
        ] {
            let q = query(&format!("SUMX(DISTINCT(Outlet[Shop]),{body})"));
            let a = analyze(model, &q, &cell(0)).unwrap();
            let (data, _) = checked(r, c, model, &a, step, &cell(0));
            let oracle = run(
                r,
                c,
                &format!(r#"EVALUATE SUMMARIZECOLUMNS(Outlet[Shop],"v",{control})"#),
            );
            assert_eq!(oracle[0].rows.len(), 4);
            same(data.rows, &oracle[0].rows);
        }
    });
}

#[test]
#[ignore = "requires the synthetic DispatchLab on DAX_PORT"]
fn desktop_iterator_proof_rejects_a_wrong_nonwinning_row() {
    let q = card("MAXX(VALUES(Dispatch[Rate]),IF(Dispatch[Rate]>5,[Total Units],0))");
    lab(|r, c, model| {
        let mut a = analyze(model, &q, &cell(0)).unwrap();
        let at = a.occurrence(&node(&a, "[Total Units]").path).unwrap();
        let base = run(r, c, &q);
        assert_eq!(base[0].rows[0][0], Integer(4));
        for damaged in [false, true] {
            if damaged {
                // Rate 15 contributes 2, not 1. Rate 12 still wins with 4.
                a.nodes[at].expression = "IF(Dispatch[Rate]=15,1,[Total Units])".into();
            }
            let plan = a.build(&[at], false, 100).unwrap();
            let proof = a.proof(model, at, &cell(0)).unwrap().unwrap();
            let independent = run(r, c, &proof.plan.dax);
            let packet = proof.evidence(&base, &independent, 0).unwrap();
            let actual = run(r, c, &plan.dax);
            plan.verified(&base, &actual).unwrap();
            let result = plan.compare_with(&base, &actual, &cell(0), 0, Some(packet));
            if damaged {
                assert_eq!(result.err().unwrap().code, "probe-row-proof");
            } else {
                result.unwrap().pop().unwrap().value.unwrap();
            }
        }
    });
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_damaged_replays() {
    let nested = "SUMX(VALUES(Outlet[Shop]),MAXX(VALUES(Ink[Item]),[Units]))";
    let numeric = "SUMX(VALUES(Outlet[Shop]),IF(Outlet[Shop]<4,[Units],-1))";
    lab(|r, c, model| {
        for (body, step, from, to) in [
            (
                nested,
                "[Units]",
                "VAR __dwinnerx = ([Units])",
                "VAR __dwinnerx = (COALESCE([Units],0))",
            ),
            (
                nested,
                "[Units]",
                "ADDCOLUMNS(VALUES(Ink[Item]),\"__dwinnerfull\"",
                "ADDCOLUMNS(UNION(FILTER(VALUES(Ink[Item]),Ink[Item]<>5),FILTER(VALUES(Ink[Item]),Ink[Item]==3)),\"__dwinnerfull\"",
            ),
            (
                "SUMX(VALUES(Outlet[Shop]),CALCULATE(MAXX(VALUES(Flow[Item]),CALCULATE(SUM(Flow[Qty])))))",
                "CALCULATE(SUM(Flow[Qty]))",
                "VAR __dwinnerx = (CALCULATE(SUM(Flow[Qty])))",
                "VAR __dwinnerx = (SUM(Flow[Qty]))",
            ),
            (
                numeric,
                "[Units]",
                "VAR __dwx = (IF(Outlet[Shop]<4,[Units]",
                "VAR __dwx = (IF(Outlet[Shop]<4,SUM(Flow[Qty])",
            ),
            (
                "SUMX(VALUES(Outlet[Shop]),IF(Outlet[Shop]<>2,LEN(IF(Outlet[Shop]==1,BLANK(),\"ok\")),0))",
                "IF(Outlet[Shop]==1,BLANK(),\"ok\")",
                "IF(Outlet[Shop]<>2,1,BLANK())",
                "IF(Outlet[Shop]>2,1,BLANK())",
            ),
            (
                r#"SUMX(SELECTCOLUMNS(Dispatch,"@place",Dispatch[Depot]&""),[Total Units])"#,
                "[Total Units]",
                r#"ADDCOLUMNS(FILTER(SELECTCOLUMNS(Dispatch,"@place",Dispatch[Depot]&"")"#,
                r#"ADDCOLUMNS(FILTER(SELECTCOLUMNS(Dispatch,"@place",IF(Dispatch[Depot]="West","East",Dispatch[Depot]))"#,
            ),
            (
                "SUMX(DISTINCT(Outlet[Shop]),Outlet[Shop])",
                "Outlet[Shop]",
                "VAR __dwx = (Outlet[Shop])",
                "VAR __dwx = (5-Outlet[Shop])",
            ),
            (nested, "[Units]", "", "COALESCE([Units],0)"),
        ] {
            let q = query(body);
            let mut a = analyze(model, &q, &cell(0)).unwrap();
            let at = a.occurrence(&node(&a, step).path).unwrap();
            if from.is_empty() {
                // Poison the shared input to *every* companion channel.
                a.nodes[at].expression = to.into();
            }
            let plan = a.build(&[at], false, 1).unwrap();
            let broken = if from.is_empty() {
                plan.dax.clone()
            } else {
                assert!(plan.dax.contains(from), "missing damage site {from}");
                plan.dax.replace(from, to)
            };
            let proof = a.proof(model, at, &cell(0)).unwrap().unwrap();
            let base = run(r, c, &q);
            let independent = run(r, c, &proof.plan.dax);
            let packet = proof.evidence(&base, &independent, 0).unwrap();
            let actual = run(r, c, &broken);
            plan.verified(&base, &actual).unwrap();
            let Err(err) = plan.compare_with(&base, &actual, &cell(0), 0, Some(packet)) else {
                panic!("damaged replay passed");
            };
            assert_eq!(err.code, "probe-row-proof");
        }
    });
}

fn matrix(atomic: bool, function: &str) -> std::string::String {
    let (levels, keys, sort, filter) = if atomic {
        (
            r#"ROLLUPGROUP(Ink[Color],Ink[Grade]),"g""#,
            "Ink[Color],Ink[Grade],[g]",
            "Ink[Color],ASC,Ink[Grade],ASC,[g],ASC",
            r#"TREATAS({("Blue","L"),("Red","H")},Ink[Color],Ink[Grade]),"#,
        )
    } else {
        (
            r#"Ink[Color],"c",Ink[Grade],"g""#,
            "Ink[Color],[c],Ink[Grade],[g]",
            "Ink[Color],ASC,[c],ASC,Ink[Grade],ASC,[g],ASC",
            "",
        )
    };
    format!(
        r#"DEFINE MEASURE Flow[Score]={function}(VALUES(Ink[Color]),[Units])
VAR CoreRows=SUMMARIZECOLUMNS(
 ROLLUPADDISSUBTOTAL(Outlet[Area],"a",Outlet[Shop],"s"),
 ROLLUPADDISSUBTOTAL({levels}),{filter}"v",[Score])
VAR Heads=TOPN(20,SUMMARIZE(CoreRows,{keys}),{sort})
VAR BodyRows=TOPN(20,SUMMARIZE(CoreRows,Outlet[Area],[a],Outlet[Shop],[s]),[a],DESC,Outlet[Area],ASC,[s],DESC,Outlet[Shop],ASC)
EVALUATE Heads ORDER BY {keys}
EVALUATE NATURALLEFTOUTERJOIN(BodyRows,SUBSTITUTEWITHINDEX(CoreRows,"ColumnIndex",Heads,{sort}))
ORDER BY [a] DESC,Outlet[Area],[s] DESC,Outlet[Shop],[ColumnIndex]"#
    )
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_matrix() {
    lab(|r, c, model| {
        for atomic in [false, true] {
            let mut total = (0, 0);
            for function in ["SUMX", "MAXX"] {
                let q = matrix(atomic, function);
                let mut selected = cell(1);
                let a = analyze(model, &q, &selected).unwrap();
                let at = a.occurrence(&node(&a, "[Units]").path).unwrap();
                let plan = a.build(&[at], false, 100).unwrap();
                let base = run(r, c, &q);
                let actual = run(r, c, &plan.dax);
                let (axis, body) = (&base[0], &base[1]);
                for (position, line) in body.rows.iter().enumerate() {
                    let Integer(i) = line[replay::index(body, "[ColumnIndex]").unwrap()] else {
                        panic!()
                    };
                    let head = &axis.rows[i as usize];
                    for (set, row, keys) in [
                        (axis, head, &a.visual.secondary),
                        (body, line, &a.visual.keys),
                    ] {
                        for key in keys {
                            selected
                                .row
                                .insert(key.clone(), row[replay::index(set, key).unwrap()].clone());
                        }
                    }
                    assert_eq!(a.locate(&base, &selected).unwrap(), position);
                    let proof = a.proof(model, at, &selected).unwrap().unwrap();
                    let sets = run(r, c, &proof.plan.dax);
                    let packet = proof.evidence(&base, &sets, position).unwrap();
                    let replay::Answer::Rows(data, info, _) = plan
                        .compare_with(&base, &actual, &selected, position, Some(packet))
                        .unwrap()
                        .pop()
                        .unwrap()
                        .value
                        .unwrap()
                    else {
                        panic!()
                    };
                    // Group native facts by color at the appropriate grain,
                    // without the iterator, tuple filter or matrix machinery.
                    let flag = |k: &str| selected.row[k] == Boolean(true);
                    let mut keys = vec![];
                    if !flag("[a]") {
                        keys.push("Outlet[Area]");
                    }
                    if !flag("[s]") {
                        keys.push("Outlet[Shop]");
                    }
                    if !flag("[g]") {
                        keys.push("Ink[Grade]");
                    }
                    if !flag(if atomic { "[g]" } else { "[c]" }) {
                        keys.push("Ink[Color]");
                    }
                    let mut cols = keys.clone();
                    if !cols.contains(&"Ink[Color]") {
                        cols.push("Ink[Color]");
                    }
                    let oracle = format!(
                        r#"EVALUATE SUMMARIZECOLUMNS({},"qty",SUM(Flow[Qty]),"keep",1)"#,
                        cols.join(",")
                    );
                    let facts = run(r, c, &oracle).remove(0);
                    let expected: Vec<_> = facts
                        .rows
                        .iter()
                        .filter_map(|row| {
                            let read = |key| &row[replay::index(&facts, key).unwrap()];
                            let color = read("Ink[Color]");
                            if keys.iter().any(|&key| read(key) != &selected.row[key])
                                || (atomic && !matches!(color,String(v) if v=="Blue" || v=="Red"))
                            {
                                return None;
                            }
                            Some(vec![color.clone(), read("[qty]").clone()])
                        })
                        .collect();
                    assert_eq!(info.row_count as usize, expected.len());
                    same(data.rows, &expected);
                    total.0 += 1;
                    total.1 += expected.len();
                }
            }
            assert_eq!(total, if atomic { (40, 54) } else { (112, 140) });
        }
    });
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_cards() {
    lab(|r, c, model| {
        let grid = format!(r#"SELECTCOLUMNS({GRID},"s",Outlet[Shop],"i",Ink[Item],"q",[qty])"#);
        let active = r#"SUMMARIZECOLUMNS(Outlet[Shop],Flow[Item],"qty",SUM(Flow[Qty]))"#;
        let boosted =
            r#"SUMMARIZECOLUMNS(Outlet[Shop],"best",MAX(Flow[Qty])+100*MAX(Outlet[Shop]))"#;
        let mut total = 0;
        for (body, step, parents, leaves) in [
            (
                "MAXX(VALUES(Ink[Item]),[Units])",
                "[Units]",
                TOPS,
                grid.as_str(),
            ),
            (
                "MAXX(VALUES(Ink[Item]),[Units]+100*Outlet[Shop])",
                "[Units]",
                boosted,
                &grid,
            ),
            (
                "MAXX(VALUES(Ink[Item]),[Units]+100*Outlet[Shop])",
                "[Units]+100*Outlet[Shop]",
                boosted,
                r#"SUMMARIZECOLUMNS(Outlet[Shop],Ink[Item],"v",SUM(Flow[Qty])+100*MAX(Outlet[Shop]))"#,
            ),
            (
                "CALCULATE(MAXX(VALUES(Flow[Item]),CALCULATE(SUM(Flow[Qty]))))",
                "CALCULATE(SUM(Flow[Qty]))",
                TOPS,
                active,
            ),
            (
                "MAXX(CALCULATETABLE(VALUES(Flow[Item])),[Units]+100*Outlet[Shop])",
                "[Units]",
                boosted,
                active,
            ),
            (
                "MAXX(FILTER(VALUES(Ink[Item]),Ink[Item]<Outlet[Shop]),[Units])",
                "[Units]",
                r#"SELECTCOLUMNS(SUMMARIZECOLUMNS(Outlet[Shop],"best",CALCULATE(MAX(Flow[Qty]),FILTER(Flow,Flow[Item]<Flow[Shop])),"keep",1),"s",Outlet[Shop],"v",[best])"#,
                &format!("FILTER({grid},[i]<[s])"),
            ),
            (
                "MAXX(VALUES(Ink[Item]),[Units])",
                "[Units]",
                &format!("FILTER({TOPS},Outlet[Shop]<3)"),
                &format!("FILTER({grid},[s]<3)"),
            ),
        ] {
            let mut q = query(&format!("SUMX(VALUES(Outlet[Shop]),{body})"));
            if parents.starts_with("FILTER(") {
                q = q.replace(
                    "SUMMARIZECOLUMNS(",
                    r#"SUMMARIZECOLUMNS(TREATAS({"A"},Outlet[Area]),"#,
                );
            }
            let a = analyze(model, &q, &cell(0)).unwrap();
            let (data, rows) = checked(r, c, model, &a, step, &cell(0));
            let oracle = run(r, c, &format!("EVALUATE {parents}\nEVALUATE {leaves}"));
            same(data.rows.clone(), &oracle[0].rows);
            let mut actual = vec![];
            for (parent, bag) in data.rows.iter().zip(rows.children.unwrap()) {
                let ProbeChildren::Reached { data, rows } = bag else {
                    panic!()
                };
                assert_eq!(rows.row_count as usize, data.rows.len());
                for mut row in data.rows {
                    row.insert(0, parent[0].clone());
                    actual.push(row);
                }
            }
            same(actual, &oracle[1].rows);
            total += oracle.iter().map(|s| s.rows.len()).sum::<usize>();
        }
        assert_eq!(total, 144);
    });
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_branches() {
    let text = r#"IF(Outlet[Shop]==2,ERROR("skipped"),IF(Outlet[Shop]==1,BLANK(),IF(Outlet[Shop]==3,"","ok")))"#;
    for (body, step, truth) in [
        (
            format!("IF(Outlet[Shop]<>2,LEN({text}),0)"),
            text,
            r#"SUMMARIZECOLUMNS(Outlet[Shop],"ran",MAX(Outlet[Shop])<>2,"q",SWITCH(MAX(Outlet[Shop]),3,"",4,"ok",BLANK()))"#,
        ),
        (
            "IF(Outlet[Shop]<4,[Units],-1)".into(),
            "[Units]",
            r#"SUMMARIZECOLUMNS(Outlet[Shop],"ran",MAX(Outlet[Shop])<4,"q",IF(MAX(Outlet[Shop])<4,SUM(Flow[Qty])))"#,
        ),
    ] {
        let q = query(&format!("SUMX(VALUES(Outlet[Shop]),{body})"));
        let Outcome::Ok { engine: Some(list) } =
            probe(desktop(), &q, &cell(0), None, None, DEFAULT_BUDGET).outcome
        else {
            panic!()
        };
        let nodes = list.nodes.unwrap();
        let path = &nodes.iter().find(|n| n.expression == step).unwrap().path;
        let result = probe(desktop(), &q, &cell(0), Some(path), None, DEFAULT_BUDGET);
        let Outcome::Ok {
            engine: Some(report),
        } = result.outcome
        else {
            panic!("{:?}", result.diagnostics)
        };
        let playback = report.nodes.as_ref().unwrap()[0].replay.as_ref().unwrap();
        let rows = playback.rows.as_ref().unwrap();
        assert_eq!(rows.row_count, 4);
        assert_eq!(report.used.queries, 3);
        assert_eq!(report.used.rows, 11);
        let data = &report.queries[playback.query].result_sets[playback.result_set];
        let mut combined = data.rows.clone();
        for row in &mut combined {
            row.insert(1, Boolean(true));
        }
        for row in &rows.skipped {
            combined.push(vec![row[0].clone(), Boolean(false), Blank]);
        }
        let oracle = format!("EVALUATE {truth}");
        let Outcome::Ok {
            engine: Some(expected),
        } = dax_live::run(desktop(), Dax::Query(&oracle), None, DEFAULT_BUDGET).outcome
        else {
            panic!()
        };
        same(combined, &expected.queries[0].result_sets[0].rows);
    }
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_inputs() {
    lab(|r, c, model| {
        let grouped = r#"SUMMARIZECOLUMNS(Dispatch[Depot],Dispatch[Sku],"u",SUM(Dispatch[Units]))"#;
        let mut total = 0;
        for (input, step, truth) in [
            (
                "SUMMARIZE(Dispatch,Dispatch[Depot],Dispatch[Sku])",
                "[Total Units]",
                grouped,
            ),
            (
                "ALL(Dispatch[Depot],Dispatch[Sku])",
                "[Total Units]",
                grouped,
            ),
            (
                r#"ADDCOLUMNS(VALUES(Dispatch[Depot]),"@Sales",[Total Units])"#,
                "[@Sales]+1",
                r#"SUMMARIZECOLUMNS(Dispatch[Depot],"sales",SUM(Dispatch[Units]),"val",SUM(Dispatch[Units])+1)"#,
            ),
            (
                r#"SELECTCOLUMNS(Dispatch,"@place",Dispatch[Depot],"@sku",Dispatch[Sku])"#,
                "[Total Units]",
                &format!(
                    r#"SELECTCOLUMNS(NATURALINNERJOIN(Dispatch,{grouped}),"d",Dispatch[Depot],"k",Dispatch[Sku],"q",[u])"#
                ),
            ),
            (
                r#"SELECTCOLUMNS(Dispatch,"@place",Dispatch[Depot]&"")"#,
                "[Total Units]",
                r#"SELECTCOLUMNS(Dispatch,"place",Dispatch[Depot],"all",CALCULATE(SUM(Dispatch[Units]),REMOVEFILTERS(Dispatch)))"#,
            ),
            (
                "CROSSJOIN(VALUES(Outlet[Shop]),VALUES(Ink[Item]))",
                "[Units]",
                r#"SELECTCOLUMNS(SUMMARIZECOLUMNS(Outlet[Shop],Ink[Item],"u",SUM(Flow[Qty]),"present",1),"s",Outlet[Shop],"i",Ink[Item],"q",[u])"#,
            ),
            (
                "TOPN(2,Dispatch,Dispatch[Units],DESC)",
                "Dispatch[Rate]",
                r#"ADDCOLUMNS(FILTER(Dispatch,Dispatch[Units]>=4),"v",Dispatch[Rate])"#,
            ),
            (
                "TOPN(4,Dispatch,Dispatch[Units],DESC)",
                "Dispatch[Rate]",
                r#"ADDCOLUMNS(FILTER(Dispatch,Dispatch[Units]>=2),"v",Dispatch[Rate])"#,
            ),
            (
                r#"CALCULATETABLE(VALUES(Dispatch[Sku]),Dispatch[Depot]="East")"#,
                "[Total Units]",
                r#"SUMMARIZECOLUMNS(Dispatch[Sku],TREATAS({"Box","Kit"},Dispatch[Sku]),"u",SUM(Dispatch[Units]))"#,
            ),
            (
                "DATESBETWEEN(Period[Day],DATE(2025,1,31),DATE(2025,2,2))",
                "DAY(Period[Day])",
                r#"ADDCOLUMNS(FILTER('Period',Period[Day]>DATE(2025,1,30)&&Period[Day]<DATE(2025,2,3)),"v",DAY(Period[Day]))"#,
            ),
            (
                "CALENDAR(DATE(2025,1,30),DATE(2025,2,3))",
                "DAY([Date])",
                r#"ADDCOLUMNS('Period',"v",DAY(Period[Day]))"#,
            ),
            (
                "TOPN(0,VALUES(Dispatch[Depot]),Dispatch[Depot])",
                "[Total Units]",
                r#"FILTER(SUMMARIZECOLUMNS(Dispatch[Depot],"u",SUM(Dispatch[Units])),FALSE())"#,
            ),
        ] {
            let mut q = query(&format!("SUMX({input},{step})"));
            if input.starts_with("ALL(") {
                q = q.replace(
                    "SUMMARIZECOLUMNS(",
                    r#"SUMMARIZECOLUMNS(TREATAS({"East"},Dispatch[Depot]),"#,
                );
            }
            let a = analyze(model, &q, &cell(0)).unwrap();
            let oracle = run(r, c, &format!("EVALUATE {truth}"));
            let (data, _) = checked(r, c, model, &a, step, &cell(0));
            same(data.rows, &oracle[0].rows);
            let (data, _) = checked(r, c, model, &a, input, &cell(0));
            let expected: Vec<_> = oracle[0]
                .rows
                .iter()
                .map(|row| row[..row.len() - 1].to_vec())
                .collect();
            same(data.rows, &expected);
            total += expected.len();
        }
        assert_eq!(total, 73);
    });
}

#[test]
#[ignore = "requires the synthetic iterator lab on DAX_PORT"]
fn iterator_lab_explain() {
    let q = query("SUMX(VALUES(Outlet[Shop]),MAXX(VALUES(Ink[Item]),[Units]))");
    let result = explain(
        desktop(),
        &q,
        &cell(0),
        None,
        None,
        Limits {
            budget: EXPLAIN_BUDGET,
            row_limit: 1,
        },
    );
    let Outcome::Ok {
        engine: Some(report),
    } = result.outcome
    else {
        if let Outcome::Degraded {
            engine: Some(report),
            ..
        } = result.outcome
        {
            for n in report.nodes.unwrap() {
                if let Some(d) = n.refusal {
                    eprintln!("{}: {}", n.expression, d.code);
                }
            }
        }
        panic!("incomplete explanation");
    };
    assert!(result.truncated);
    let nodes = report.nodes.as_ref().unwrap();
    let selected = nodes
        .iter()
        .find(|n| n.expression == "[Units]")
        .unwrap()
        .replay
        .as_ref()
        .unwrap();
    assert!(selected.query > 1);
    let rows = selected.rows.as_ref().unwrap();
    assert!(rows.truncated && rows.row_count == 4);
    let children = rows.children.as_ref().unwrap();
    assert!(
        matches!(&children[..], [ProbeChildren::Reached { data, rows }]
            if data.rows.len() == 1 && rows.truncated && rows.row_count == 6)
    );
}
