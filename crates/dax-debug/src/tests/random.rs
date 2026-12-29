//! Synthetic DispatchLab only. The oracle never reads the replay or its context analysis.
use super::*;
use dax_contract::{CommandResult, EngineReport, Outcome, ProbeChildren, ProbeRows};
use dax_live::{Dax, Target as Live};
use std::string::String as Text;

struct Seed(u64);

impl Seed {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.0 >> 32) % n
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.next(items.len() as u64) as usize]
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Shape {
    Scalar,
    Conditional,
    Nested,
    Matrix,
    Wide,
}

struct Trial {
    query: Text,
    cell: Cell,
    step: Text,
    oracle: Text,
    shape: Shape,
}

fn generate(seed: &mut Seed, family: u64) -> Trial {
    const AGGREGATES: &[&str] = &["SUMX", "MAXX", "AVERAGEX", "MINX", "MEDIANX"];
    let depot = seed.pick(&["East", "North", "West", "Absent"]);
    let k = seed.next(19);
    let mut selected = cell(0);
    let mut filters = format!(r#"TREATAS({{"{depot}"}},Dispatch[Depot]),"#);
    let step = format!("[Total Units]+{k}");
    let (body, step, oracle, shape) = match family {
        0 | 1 => {
            let limit = seed.next(23);
            let other = seed.pick(&["East", "West", "North", "Absent"]);
            let cond =
                format!(r#"CALCULATE(SUM(Dispatch[Units]),Dispatch[Depot]="{other}")>{limit}"#);
            let guard = format!(
                r#"CALCULATE(IF(SUM(Dispatch[Units])>{limit},x,0),Dispatch[Depot]="{other}")"#
            );
            let (uses, demand) = if family == 0 {
                (guard, cond)
            } else {
                (
                    format!("{guard}+IF(COUNTROWS(Dispatch)>2,x*2,1)"),
                    format!("({cond}) || COUNTROWS(Dispatch)>2"),
                )
            };
            (
                format!("VAR x={step} RETURN {uses}"),
                step,
                format!(
                    r#"EVALUATE SUMMARIZECOLUMNS({filters}"ran",{demand},"n",SUM(Dispatch[Units])+{k})"#
                ),
                Shape::Scalar,
            )
        }
        2 | 7 | 8 => {
            let token = seed.pick(&["BLANK()", "0", "1", "2", "3"]);
            let step = seed
                .pick(&[
                    "Sample[Weight]/3",
                    r#"IF(ISBLANK(Sample[Token]),"",IF(Sample[Weight]==2,"x",BLANK()))"#,
                    "CURRENCY(Sample[Weight]/7)",
                    "Sample[Weight]",
                ])
                .to_owned();
            let test = format!("Sample[Token]=={token}");
            let body = match family {
                2 => format!("SUMX(Sample,VAR x={step} RETURN IF({test},0,LEN(x)+{k}))"),
                7 => format!("SUMX(Sample,IF({test},0,LEN({step})+{k}))"),
                _ => format!("SUMX(Sample,VAR x={step} RETURN LEN(x)+{k})"),
            };
            let demand = if family == 8 {
                "TRUE()".into()
            } else {
                format!("NOT({test})")
            };
            let oracle = format!(
                r#"EVALUATE SELECTCOLUMNS(Sample,"t",Sample[Token],"w",Sample[Weight],"ran",{demand},"child",{step})"#
            );
            (body, step, oracle, Shape::Conditional)
        }
        3 | 4 => {
            let outer = seed.pick(&[
                "VALUES(Sample[Token])",
                "DISTINCT(Sample[Token])",
                "FILTER(VALUES(Sample[Token]),Sample[Token]<>1)",
            ]);
            let item = if family == 4 {
                seed.pick(&["Triple", "Plus", "Overall"])
            } else {
                "Same"
            };
            filters.push_str(&format!(r#"TREATAS({{"{item}"}},Scenario[Choice]),"#));
            let bound = seed.next(6);
            let inner = seed.pick(&["MAXX", "MINX", "MEDIANX"]);
            let step = format!("SUM(Dispatch[Units])+{k}");
            let body = format!(
                "SUMX({outer},{inner}(VALUES(Dispatch[Sku]),CALCULATE({step})+Sample[Token]))"
            );
            let oracle_filter = if item == "Overall" {
                Text::new()
            } else {
                format!(r#"TREATAS({{"{depot}"}},Dispatch[Depot]),"#)
            };
            filters.push_str(&format!("TREATAS({{{bound},1,BLANK()}},Sample[Token]),"));
            let exclude = if outer.starts_with("FILTER") {
                ",KEEPFILTERS(Sample[Token]<>1)"
            } else {
                ""
            };
            let keys = format!(
                "CALCULATETABLE(VALUES(Sample[Token]),TREATAS({{{bound},1,BLANK()}},Sample[Token]){exclude})"
            );
            let oracle = format!(
                r#"DEFINE VAR BySku=SUMMARIZECOLUMNS(Dispatch[Sku],{oracle_filter}"qty",[Total Units]+{k})
                EVALUATE SELECTCOLUMNS({keys},"t",Sample[Token],"best",IF(NOT(ISEMPTY(BySku)),{inner}(BySku,[qty])+Sample[Token]))
                EVALUATE CROSSJOIN({keys},BySku)"#
            );
            (body, step, oracle, Shape::Nested)
        }
        5 => {
            let flag = seed.next(2) == 1;
            selected = cell(1);
            let sku = seed.pick(&["Box", "Kit", "Bag"]);
            selected.row.insert(
                "Dispatch[Sku]".into(),
                if flag { Blank } else { String(sku.into()) },
            );
            selected.row.insert("[s]".into(), Boolean(flag));
            selected.row.insert("Dispatch[Depot]".into(), Blank);
            selected.row.insert("[d]".into(), Boolean(true));
            let function = seed.pick(AGGREGATES);
            let query = format!(
                r#"DEFINE MEASURE Dispatch[Look]={function}(VALUES(Dispatch[Depot]),{step})
                VAR CoreRows=SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d"),ROLLUPADDISSUBTOTAL(Dispatch[Sku],"s"),"v",[Look])
                VAR Heads=SUMMARIZE(CoreRows,Dispatch[Sku],[s])
                VAR AxisRows=SUMMARIZE(CoreRows,Dispatch[Depot],[d])
                EVALUATE Heads ORDER BY [s],Dispatch[Sku]
                EVALUATE NATURALLEFTOUTERJOIN(AxisRows,SUBSTITUTEWITHINDEX(CoreRows,"ColumnIndex",Heads,[s],ASC,Dispatch[Sku],ASC))
                ORDER BY [d],Dispatch[Depot],[ColumnIndex]"#
            );
            let filter = if flag {
                Text::new()
            } else {
                format!(r#"TREATAS({{"{sku}"}},Dispatch[Sku]),"#)
            };
            return Trial {
                query,
                cell: selected,
                step,
                oracle: format!(
                    r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],{filter}"u",SUM(Dispatch[Units])+{k})"#
                ),
                shape: Shape::Matrix,
            };
        }
        9 => {
            let op = seed.pick(AGGREGATES);
            let body = format!(
                r#"{op}(VALUES(Dispatch[Sku]),CALCULATE(IF(SUM(Dispatch[Units])>{k},[Total Units],0),REMOVEFILTERS(Dispatch[Depot])))"#
            );
            (
                body,
                "[Total Units]".into(),
                format!(
                    r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Sku],{filters}"ran",CALCULATE(SUM(Dispatch[Units]),ALL(Dispatch[Depot]))>{k},"u",CALCULATE(SUM(Dispatch[Units]),ALL(Dispatch[Depot])))"#
                ),
                Shape::Conditional,
            )
        }
        10 | 11 => {
            let high = seed.pick(&[
                "10000000000000000",
                "9007199254740992",
                "1000000000000000000",
                "1000000000000000",
            ]);
            let val = if family == 10 {
                format!("{high}+{k}+Sample[Token]")
            } else {
                format!("CURRENCY({high}/10000)+CURRENCY(({k}+Sample[Token])/10000)")
            };
            (
                format!("MAXX(Sample,INT({val})*0)"),
                val.clone(),
                format!(
                    r#"EVALUATE SELECTCOLUMNS(Sample,"t",Sample[Token],"w",Sample[Weight],"value",{val})"#
                ),
                Shape::Wide,
            )
        }
        _ => {
            let item = seed.pick(&["Plus", "Triple", "Same"]);
            filters.push_str(&format!(r#"TREATAS({{"{item}"}},Scenario[Choice]),"#));
            let op = seed.pick(AGGREGATES);
            let body = format!(
                r#"{op}(VALUES(Dispatch[Sku]),VAR x={step} RETURN IF(Dispatch[Sku]=="Box",x,0))"#
            );
            (
                body,
                step,
                format!(
                    r#"EVALUATE SUMMARIZECOLUMNS(Dispatch[Sku],TREATAS({{"{depot}"}},Dispatch[Depot]),"ran",MAX(Dispatch[Sku])=="Box","u",SUM(Dispatch[Units])+{k})"#
                ),
                Shape::Conditional,
            )
        }
    };
    Trial {
        query: format!(
            r#"DEFINE MEASURE Dispatch[Look]={body} EVALUATE SUMMARIZECOLUMNS({filters}"v",IGNORE([Look]))"#
        ),
        cell: selected,
        step,
        oracle,
        shape,
    }
}

fn same(mut actual: Vec<Vec<Value>>, expected: &[Vec<Value>]) -> bool {
    for entry in expected {
        let Some(i) = actual.iter().position(|v| v == entry) else {
            return false;
        };
        actual.swap_remove(i);
    }
    actual.is_empty()
}

fn complete(data: &ResultSet, rows: &ProbeRows) -> bool {
    !rows.truncated && data.rows.len() + rows.skipped.len() == rows.row_count as usize
}

fn matches_oracle(report: &EngineReport, truth: &[ResultSet], shape: Shape) -> bool {
    let expected = &truth[0].rows;
    if shape == Shape::Scalar {
        assert_eq!(expected.len(), 1);
        let data = &report.queries.last().unwrap().result_sets[0];
        return data.rows.len() == 1
            && expected[0][0] == Boolean(true)
            && data.rows[0] == expected[0][1..];
    }
    let replay = report.nodes.as_ref().unwrap()[0].replay.as_ref().unwrap();
    let data = &report.queries[replay.query].result_sets[replay.result_set];
    let rows = replay.rows.as_ref().unwrap();
    if !complete(data, rows) {
        return false;
    }
    if shape == Shape::Conditional {
        let mut reached = vec![];
        let mut skipped = vec![];
        for row in expected {
            let mut entry = row.clone();
            let value = entry.pop().unwrap();
            match entry.pop().unwrap() {
                Boolean(true) => {
                    entry.push(value);
                    reached.push(entry)
                }
                Boolean(false) => skipped.push(entry),
                _ => panic!("missing guard"),
            }
        }
        return rows.children.is_none()
            && same(data.rows.clone(), &reached)
            && same(rows.skipped.clone(), &skipped);
    }
    if !rows.skipped.is_empty() || !same(data.rows.clone(), expected) {
        return false;
    }
    if shape == Shape::Nested {
        let children = rows.children.as_ref().unwrap();
        let mut all = vec![];
        if children.len() != data.rows.len() {
            return false;
        }
        for (parent, bag) in data.rows.iter().zip(children) {
            let ProbeChildren::Reached { data, rows } = bag else {
                return false;
            };
            if !complete(data, rows) || rows.children.is_some() || !rows.skipped.is_empty() {
                return false;
            }
            for row in &data.rows {
                let mut keyed = row.clone();
                keyed.insert(0, parent[0].clone());
                all.push(keyed);
            }
        }
        return same(all, &truth[1].rows);
    }
    rows.children.is_none()
}

fn desktop() -> Live<'static> {
    Live::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap())
}

fn select(query: &str, cell: &Cell, step: &str) -> CommandResult {
    let Outcome::Ok { engine: Some(list) } =
        probe(desktop(), query, cell, None, None, DEFAULT_BUDGET).outcome
    else {
        panic!("analysis failed")
    };
    let steps: Vec<_> = list
        .nodes
        .unwrap()
        .into_iter()
        .filter(|n| n.expression == step)
        .collect();
    assert_eq!(steps.len(), 1, "ambiguous occurrence");
    probe(
        desktop(),
        query,
        cell,
        Some(&steps[0].path),
        None,
        DEFAULT_BUDGET,
    )
}

fn independent(query: &str) -> Vec<ResultSet> {
    let result = dax_live::run(desktop(), Dax::Query(query), None, DEFAULT_BUDGET);
    assert!(!result.truncated);
    let Outcome::Ok {
        engine: Some(mut oracle),
    } = result.outcome
    else {
        panic!("oracle failed")
    };
    oracle.queries.remove(0).result_sets
}

// Replay an altered source against the original oracle. All variants keep the
// same MAXX root: a lost duplicate, a wrong type, or a wrong non-max row.
fn negative_controls() {
    // Dropping the child's filter still passes reconstruction under *0.
    let q = card("CALCULATE([Total Units]+2,REMOVEFILTERS(Dispatch[Depot]))*0");
    let a = analyze(&fixture(), &q, &cell(0)).unwrap();
    let plan = a.plan(&node(&a, "[Total Units]").path).unwrap();
    let broken = plan.dax.replacen(
        "CALCULATE([Total Units],REMOVEFILTERS(Dispatch[Depot]))",
        "[Total Units]",
        1,
    );
    assert_ne!(broken, plan.dax);
    let original = independent(&q);
    let control = independent(r#"EVALUATE ROW("n",SUM(Dispatch[Units]))"#);
    for (replay, correct) in [(&plan.dax, true), (&broken, false)] {
        let answer = plan
            .compare(&original, &independent(replay), &cell(0), 0)
            .unwrap();
        let Scalar(value) = answer else {
            panic!("expected scalar")
        };
        assert_eq!(value == control[0].rows[0][0], correct);
    }

    let expected = independent(
        r#"EVALUATE SELECTCOLUMNS(Sample,"t",Sample[Token],"w",Sample[Weight],"v",Sample[Weight])"#,
    );
    assert_eq!(expected[0].rows.len(), 6, "wrong synthetic fixture");
    for (table, step, correct) in [
        ("Sample", "Sample[Weight]", true),
        ("DISTINCT(Sample)", "Sample[Weight]", false),
        ("Sample", "CURRENCY(Sample[Weight])", false),
        ("Sample", "COALESCE(Sample[Weight],0)", false),
    ] {
        let query = card(&format!("MAXX({table},INT({step})*0)"));
        let Outcome::Ok {
            engine: Some(report),
        } = select(&query, &cell(0), step).outcome
        else {
            panic!("control did not replay")
        };
        assert_eq!(matches_oracle(&report, &expected, Shape::Wide), correct);
    }

    // DISTINCT drops a duplicate without changing the median. Neither
    // the original scalar nor a successful reconstruction proves the bag.
    let medians = independent(
        r#"EVALUATE ROW("full",MEDIANX(Sample,Sample[Weight]),
                         "short",MEDIANX(DISTINCT(Sample),Sample[Weight]))"#,
    );
    assert_eq!(medians[0].rows[0], [Integer(1), Integer(1)]);
    let damaged = card("MEDIANX(DISTINCT(Sample),Sample[Weight])");
    let Outcome::Ok {
        engine: Some(report),
    } = select(&damaged, &cell(0), "Sample[Weight]").outcome
    else {
        panic!("short median control did not replay")
    };
    assert!(!matches_oracle(&report, &expected, Shape::Wide));
}

#[test]
#[ignore = "requires the synthetic random DispatchLab on DAX_PORT"]
fn repeated_row_uses() {
    let step = "prev+Sample[Weight]";
    let q = card(&format!(
        r#"SUMX(Sample,VAR prev=SUM(Dispatch[Units]) VAR x={step} VAR cutoff=2
            RETURN IF(Sample[Token]==1,x,0)+CALCULATE(IF(MAX(Sample[Token])>cutoff && [Total Units]<4,x,0),Dispatch[Depot]="West"))"#
    ));
    let oracle = independent(
        r#"EVALUATE SELECTCOLUMNS(Sample,"t",Sample[Token],"w",Sample[Weight],
            "ran",Sample[Token] IN {1,3},"v",CALCULATE(SUM(Dispatch[Units]),Dispatch[Depot]="East")+Sample[Weight])"#,
    );
    let result = select(&q, &cell(0), step);
    let Outcome::Ok {
        engine: Some(report),
    } = result.outcome
    else {
        panic!(
            "conditional row replay failed: {}",
            result.diagnostics[0].code
        )
    };
    assert!(matches_oracle(&report, &oracle, Shape::Conditional));
}

#[test]
#[ignore = "requires the synthetic random DispatchLab on DAX_PORT"]
fn seeded_probes() {
    negative_controls();
    let number =
        |key: &str, default: u64| std::env::var(key).map_or(default, |v| v.parse().unwrap());
    let initial = number("DAX_SEED", 4107);
    let mut seed = Seed(initial);
    let mut counts = std::collections::BTreeMap::new();
    let mut failures = 0;
    let mut seen = HashSet::new();
    let mut matches = 0;
    let mut rows = 0;
    let mut skips = 0;
    let cases = number("DAX_CASES", 480);
    for i in 0..cases {
        let trial = generate(&mut seed, i % 12);
        if !seen.insert((trial.query.clone(), format!("{:?}", trial.cell))) {
            continue;
        }
        let result = select(&trial.query, &trial.cell, &trial.step);
        let truth = independent(&trial.oracle);
        let label = match result.outcome {
            Outcome::Refused { .. } => {
                let code = result.diagnostics[0].code.as_str();
                if trial.shape == Shape::Scalar && code == "probe-unreached" {
                    assert!(
                        truth[0].rows[0][0] == Boolean(false),
                        "false skip {initial}:{i}"
                    );
                    skips += 1;
                } else {
                    panic!("unexpected refusal {code} at {initial}:{i}");
                }
                code
            }
            Outcome::Ok {
                engine: Some(report),
            } if !result.truncated && matches_oracle(&report, &truth, trial.shape) => {
                matches += 1;
                if trial.shape != Shape::Scalar {
                    rows += truth.iter().map(|s| s.rows.len()).sum::<usize>()
                }
                "match"
            }
            _ => {
                eprintln!(
                    "Mismatch seed {initial} case {i}: {:?} {}",
                    trial.shape, trial.query
                );
                failures += 1;
                "wrong"
            }
        };
        *counts.entry((i % 12, label.to_owned())).or_insert(0) += 1;
    }
    eprintln!(
        "seed {initial}; {} unique of {cases}, {matches} matches ({rows} rows), {skips} scalar skips; {counts:?}",
        seen.len()
    );
    assert_eq!(failures, 0);
    assert!(!seen.is_empty());
}
