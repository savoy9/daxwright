//! Kind: fixture. Handwritten Desktop controls, independent of the frame builder.
use super::*;
use dax_contract::Budget;
use dax_live::{Dax, Edits, Runner, Target};

fn desktop() -> Target<'static> {
    Target::Desktop(std::env::var("DAX_PORT").unwrap().parse().unwrap())
}

#[test]
#[ignore = "requires DispatchLab on DAX_PORT"]
fn desktop_everyday_outcomes() {
    use dax_contract::Outcome;
    for body in [
        "VAR a=[Total Units] VAR b=SUM(Dispatch[Rate]) RETURN DIVIDE(a,b)",
        r#"CALCULATE([Total Units],Dispatch[Depot]="West")"#,
    ] {
        let q = card(body);
        let result = explain(desktop(), &q, &cell(0), None, None, EXPLAIN_BUDGET);
        assert!(
            matches!(result.outcome, Outcome::Ok { .. }),
            "{q}: {:?}",
            result.diagnostics
        );
    }
    for (body, step) in [
        ("VAR Weak=42 RETURN IF(FALSE(),Weak,1)", "42"),
        (
            r#"CALCULATE([Total Units],Dispatch[Depot]="West" && Dispatch[Sku]="Box")"#,
            "Dispatch[Sku]",
        ),
    ] {
        let q = card(body);
        let a = analyze(&fixture(), &q, &cell(0)).unwrap();
        let path = &node(&a, step).path;
        let result = probe(desktop(), &q, &cell(0), Some(path), None, DEFAULT_BUDGET);
        assert!(matches!(result.outcome, Outcome::Refused { .. }));
        assert_eq!(result.diagnostics[0].code, "probe-unreached");
    }
}

#[test]
#[ignore = "requires DispatchLab on DAX_PORT"]
fn desktop_boolean_filters() {
    let mut runner = Runner::new(Budget {
        queries: 300,
        rows: 5000,
        time_ms: 120_000,
    });
    let (mut selections, mut rows, mut detected) = (0, 0, 0);
    let depots = "Dispatch[Depot]";
    let pairs = "Dispatch[Depot],Dispatch[Sku]";
    let west = r#"Dispatch[Depot]="West""#;
    let member = r#"Dispatch[Depot] IN {"West","East"}"#;
    let either = r#"Dispatch[Depot]="West" || Dispatch[Sku]="Box""#;
    let both = r#"Dispatch[Depot]="West" && Dispatch[Sku]="Box""#;
    let cases = [
        (west, depots, depots, depots),
        (west, west, depots, r#"EXACT(Dispatch[Depot],"West")"#),
        (member, r#""West""#, depots, r#""West""#),
        (member, member, depots, r#"Dispatch[Depot]<>"North""#),
        (
            either,
            either,
            pairs,
            r#"IF(Dispatch[Depot]="West",TRUE(),Dispatch[Sku]="Box")"#,
        ),
        (
            both,
            both,
            pairs,
            r#"IF(Dispatch[Depot]="West",Dispatch[Sku]="Box",FALSE())"#,
        ),
        (
            "Dispatch[Units]>AVERAGE(Dispatch[Units])",
            "AVERAGE(Dispatch[Units])",
            "Dispatch[Units]",
            "DIVIDE(SUMX(Dispatch,Dispatch[Units]),COUNTROWS(Dispatch))",
        ),
    ];
    runner.with_catalog(desktop(), |r,c,catalog| {
        let live = r.load(c,catalog)?;
        for (predicate, step, domain, expected) in cases {
            let control = format!(r#"ADDCOLUMNS(SUMMARIZE(ALL(Dispatch),{domain}),"expected",{expected})"#);
            for filter in [predicate.to_owned(),format!("KEEPFILTERS({predicate})")] {
                for body in [format!("CALCULATE([Total Units],{filter})"),format!("COUNTROWS(CALCULATETABLE(Dispatch,{filter}))")] {
                    for depot in [None,Some("East"),Some("Absent")] {
                        let (q,oracle) = match depot {
                            Some(key) => (card(&body).replace(r#"TREATAS({"East"}"#,&format!(r#"TREATAS({{"{key}"}}"#)),format!(r#"EVALUATE CALCULATETABLE({control},Dispatch[Depot]="{key}")"#)),
                            None => (format!(r#"DEFINE MEASURE Dispatch[Look]={body} EVALUATE ROW("v",[Look])"#),format!("EVALUATE {control}")),
                        };
                        let a = analyze(&live.model,&q,&cell(0)).unwrap();
                        let damage = depot == Some("East");
                        rows += check_predicate(r,c,&live.model,&a,step,&oracle,damage);
                        selections+=1;
                        detected+=usize::from(damage);
                    }
                }
            }
        }
        Ok(())
    }).unwrap();
    assert!(detected > 0);
    eprintln!(
        "{selections} predicate selections ({rows} rows), {detected} damaged replays detected"
    );
}

fn check_predicate(
    r: &mut Runner,
    c: &mut dax_live::Sessions,
    model: &Model,
    a: &Analysis,
    step: &str,
    oracle: &str,
    damage: bool,
) -> usize {
    let path = &node(a, step).path;
    let p = a.plan(path).unwrap();
    let at = a.occurrence(path).unwrap();
    assert!(!a.unclassified.contains(&at));
    let proof = a.proof(model, at, &cell(0)).unwrap();
    let first = r.report().queries.len();
    // A visible-only domain can still reproduce the parent.
    let broken = p
        .dax
        .replace("ALL('Dispatch'[Depot])", "VALUES('Dispatch'[Depot])")
        .replace("ALL('Dispatch'[Units])", "VALUES('Dispatch'[Units])")
        .replace(
            "ALL('Dispatch'[Depot],'Dispatch'[Sku])",
            "SUMMARIZE(Dispatch,Dispatch[Depot],Dispatch[Sku])",
        );
    assert_ne!(broken, p.dax);
    for text in [a.query.as_str(), &p.dax, oracle]
        .into_iter()
        .chain(damage.then_some(broken.as_str()))
        .chain(proof.as_ref().map(|p| p.plan.dax.as_str()))
    {
        let query = r.prepare(Dax::Query(text), &Edits::default()).unwrap();
        r.execute(c, query)
            .unwrap_or_else(|e| panic!("{e}: {text}"));
    }
    assert!(!r.truncated() && !r.has_engine_warnings());
    let sets = &r.report().queries[first..];
    let base = &sets[0].result_sets;
    let evidence = proof.as_ref().map(|p| {
        p.evidence(base, &sets.last().unwrap().result_sets, 0)
            .unwrap()
    });
    let compare = |j: usize| p.single(base, &sets[j].result_sets, &cell(0), 0, evidence);
    let mut control = sets[2].result_sets[0].rows.clone();
    let replay::Answer::Rows(mut set, info, _) =
        compare(1).unwrap_or_else(|e| panic!("{}: {e:?}", a.query))
    else {
        panic!()
    };
    assert!(!info.truncated && !control.is_empty());
    assert_eq!(info.row_count, control.len() as u64, "{}: {step}", a.query);
    control.sort_by_key(|row| format!("{row:?}"));
    set.rows.sort_by_key(|row| format!("{row:?}"));
    assert_eq!(set.rows, control, "{}: {step}", a.query);
    if damage {
        match compare(3) {
            Ok(replay::Answer::Rows(wrong, ..)) => assert_ne!(wrong.rows.len(), control.len()),
            Err(e) if evidence.is_some() => assert_eq!(e.code, "probe-row-proof"),
            Err(e) => assert_eq!(e.code, "probe-recombination"),
            _ => panic!(),
        }
    }
    control.len()
}

fn scalars(cases: impl IntoIterator<Item = (std::string::String, &'static str)>) {
    let mut runner = Runner::new(Budget {
        queries: 500,
        rows: 5000,
        time_ms: 120_000,
    });
    let (mut values, mut blanks, mut skipped, mut detected) = (0, 0, 0, 0);
    runner
        .with_catalog(desktop(), |r, c, catalog| {
            let live = r.load(c, catalog)?;
            for (q, step) in cases {
                let mut cell = cell(0);
                let a = analyze(&live.model, &q, &cell).unwrap();
                let path = &node(&a, step).path;
                let p = a.plan(path).unwrap_or_else(|e| panic!("{q}: {e:?}"));
                assert!(
                    !a.unclassified.contains(&a.occurrence(path).unwrap()),
                    "{q}"
                );
                // Lose the branch marker and report the step in a wrong
                // context, leaving root, sentinel and reconstruction intact.
                let start = p.dax.find(r#""__dwvalue","#).unwrap();
                let end = p.dax.find(r#""__dwroot","#).unwrap();
                let wrong = match step {
                    s if s.starts_with("IS") => format!("NOT {step}"),
                    "7" => "0".to_owned(),
                    "-1" => "1".to_owned(),
                    "SUM(Dispatch[Units])" => format!("CALCULATE({step})"),
                    _ if q.contains("DATESINPERIOD") => {
                        format!("CALCULATE({step},REMOVEFILTERS('Period'))")
                    }
                    _ if q.contains("ALLCROSSFILTERED") || q.contains("'Period'") => {
                        step.to_owned()
                    }
                    _ => format!("CALCULATE({step},REMOVEFILTERS(Dispatch))"),
                };
                let mut broken = p.dax.clone();
                broken.replace_range(
                    start..end,
                    &format!(r#""__dwvalue", {wrong}, "__dwreached", 1, "#),
                );
                let first = r.report().queries.len();
                for text in [&q, &p.dax, &broken] {
                    let query = r.prepare(Dax::Query(text), &Edits::default()).unwrap();
                    r.execute(c, query)
                        .unwrap_or_else(|e| panic!("{e}: {text}"));
                }
                assert!(!r.truncated() && !r.has_engine_warnings());
                let results = &r.report().queries[first..];
                let base = &results[0].result_sets;
                let set = &base[0];
                assert!(!set.rows.is_empty());
                let col = |name: &str| set.columns.iter().position(|c| c.name == name).unwrap();
                for (i, row) in set.rows.iter().enumerate() {
                    cell.row = a
                        .visual
                        .keys
                        .iter()
                        .map(|k| (k.clone(), row[col(k)].clone()))
                        .collect();
                    assert_eq!(p.locate(base, &cell).unwrap(), i);
                    let compare = |j: usize| {
                        p.compare(base, &results[j].result_sets, &cell, i)
                            .map_err(|e| e.code)
                    };
                    let expected = match row[col("[ran]")] {
                        Boolean(true) => {
                            values += 1;
                            let value = row[col("[control]")].clone();
                            blanks += usize::from(value == Blank);
                            Ok(Scalar(value))
                        }
                        Boolean(false) => {
                            skipped += 1;
                            Err("probe-unreached".into())
                        }
                        _ => panic!("missing control: {q}"),
                    };
                    assert_eq!(compare(1), expected, "{q}: {step} {row:?}");
                    let damaged = compare(2).unwrap();
                    if Ok(damaged) != expected {
                        detected += 1;
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    assert!(detected > skipped);
    eprintln!(
        "{values} values ({blanks} blanks), {skipped} skipped, {detected} damaged cells detected"
    );
}

#[test]
#[ignore = "requires DispatchLab on DAX_PORT"]
fn desktop_everyday_scalars() {
    let mut cases = vec![];
    let sum = "SUMX(Dispatch,Dispatch[Units])";
    let units = "[Total Units]";
    let yes = "TRUE()";
    let big = "SUMX(Dispatch,Dispatch[Units])>4";
    let small = "SUMX(Dispatch,Dispatch[Units])<=4";
    for (body, step, control, ran) in [
        (
            "VAR a=[Total Units] VAR b=COUNTROWS(Dispatch) RETURN DIVIDE(a,b)",
            units,
            sum,
            yes,
        ),
        (
            "VAR a=[Total Units] VAR b=COUNTROWS(Dispatch) RETURN DIVIDE(a,b)",
            "COUNTROWS(Dispatch)",
            "SUMX(Dispatch,1)",
            yes,
        ),
        (
            "VAR a=[Total Units] VAR b=ABS(a) RETURN IF(b>0,b,0)",
            units,
            sum,
            yes,
        ),
        (
            "VAR a=[Total Units] RETURN CALCULATE(a,REMOVEFILTERS(Dispatch))",
            units,
            sum,
            yes,
        ),
        ("VAR a=[Total Units] RETURN ROUNDUP(a,0)", units, sum, yes),
        ("ISAFTER([Total Units],5,ASC)", units, sum, yes),
        ("CONTAINSROW({3,5},[Total Units])", units, sum, yes),
        (
            "CONTAINSROW(VALUES(Dispatch[Units]),[Total Units])",
            units,
            sum,
            "COUNTROWS(Dispatch)>0",
        ),
        (
            "NETWORKDAYS(DATE(2025,1,1),DATE(2025,1,1)+[Total Units])",
            units,
            sum,
            yes,
        ),
        (
            "VAR a=[Total Units] RETURN IF(SUM(Dispatch[Units])>4,a+1,0)",
            units,
            sum,
            big,
        ),
        (
            "VAR a=[Total Units] VAR b=SUM(Dispatch[Units]) RETURN IF(b>4,0,a)",
            units,
            sum,
            small,
        ),
        (
            "VAR a=[Total Units] RETURN CALCULATE(IF([Total Units]>4,a,0),REMOVEFILTERS(Dispatch))",
            units,
            sum,
            yes,
        ),
        ("SUM(Dispatch[Units])>4 && [Total Units]>0", units, sum, big),
        (
            "SUM(Dispatch[Units])>4 || [Total Units]>0",
            units,
            sum,
            small,
        ),
        (
            "AND(SUM(Dispatch[Units])>4,[Total Units]>0)",
            units,
            sum,
            big,
        ),
        (
            "OR(SUM(Dispatch[Units])>4,[Total Units]>0)",
            units,
            sum,
            small,
        ),
        (
            "DIVIDE(1,SUM(Dispatch[Units]),7)",
            "7",
            "7",
            "COALESCE(SUMX(Dispatch,Dispatch[Units]),0)=0",
        ),
        (
            "SELECTEDVALUE(Dispatch[Units],[Total Units])",
            units,
            sum,
            "COUNTROWS(DISTINCT(Dispatch[Units]))<>1",
        ),
        (
            "SWITCH(TRUE(),SUM(Dispatch[Units])>4,2,[Total Units]>0,3,4)",
            units,
            sum,
            small,
        ),
        (
            "SWITCH(SUM(Dispatch[Units]),[Total Units],2,3)",
            units,
            sum,
            yes,
        ),
        (
            "IFERROR(VALUE(IF(SUM(Dispatch[Units])>4,\"bad\",\"9\")),[Total Units])",
            units,
            sum,
            big,
        ),
        ("IFERROR([Total Units],9)", units, sum, yes),
        (
            "VAR a=[Total Units] RETURN SWITCH(TRUE(),FALSE(),9,FALSE(),8,SUM(Dispatch[Units])>4,a,0)",
            units,
            sum,
            big,
        ),
        (
            "IF.EAGER(SUM(Dispatch[Units])>4,0,[Total Units])",
            units,
            sum,
            yes,
        ),
        (
            "LOOKUPVALUE(Dispatch[Fee],Dispatch[Units],[Total Units],42)",
            units,
            sum,
            yes,
        ),
        (
            "LOOKUPVALUE(Dispatch[Fee],Dispatch[Units],7,Dispatch[Sku],\"Box\",[Total Units])",
            units,
            sum,
            yes,
        ),
        (
            "CALCULATE([Total Units],ALLCROSSFILTERED(Dispatch))",
            units,
            "SUMX(ALL(Dispatch),Dispatch[Units])",
            yes,
        ),
    ] {
        for context in [
            r#"ROLLUPADDISSUBTOTAL(Dispatch[Depot],"total")"#,
            r#"TREATAS({"Absent"},Dispatch[Depot])"#,
            r#"TREATAS({"West"},Dispatch[Depot]),TREATAS({"Bag"},Dispatch[Sku])"#,
        ] {
            cases.push((
                format!(
                    r#"DEFINE MEASURE Dispatch[Look]={body}
EVALUATE SUMMARIZECOLUMNS({context},"v",[Look],"control",{control},"ran",{ran})"#
                ),
                step,
            ));
        }
    }
    for (step, control) in [
        ("ISBOOLEAN([Total Units])", "FALSE()"),
        ("ISDATETIME([Total Units])", "FALSE()"),
        ("ISCURRENCY([Total Units])", "FALSE()"),
        ("ISDECIMAL([Total Units])", "FALSE()"),
        ("ISDOUBLE([Total Units])", "FALSE()"),
        (
            "ISINT64([Total Units])",
            "NOT ISBLANK(SUMX(Dispatch,Dispatch[Units]))",
        ),
        (
            "ISINTEGER([Total Units])",
            "NOT ISBLANK(SUMX(Dispatch,Dispatch[Units]))",
        ),
        (
            "ISNUMERIC([Total Units])",
            "NOT ISBLANK(SUMX(Dispatch,Dispatch[Units]))",
        ),
        ("ISSTRING([Total Units])", "FALSE()"),
    ] {
        for filter in ["East", "Absent"] {
            cases.push((format!(r#"DEFINE MEASURE Dispatch[Look]=NOT {step}
EVALUATE SUMMARIZECOLUMNS(TREATAS({{"{filter}"}},Dispatch[Depot]),"v",[Look],"control",{control},"ran",TRUE())"#),step));
        }
    }
    for (step, control) in [
        ("SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Units])"),
        (units, "CALCULATE(SUMX(Dispatch,Dispatch[Units]))"),
    ] {
        for body in [
            format!("VAR a={step} RETURN DIVIDE(a,2)"),
            format!("TRUE() && {step}>0"),
            format!("LOOKUPVALUE(Dispatch[Fee],Dispatch[Units],{step},99)"),
        ] {
            cases.push((format!(r#"EVALUATE ADDCOLUMNS(VALUES(Dispatch[Depot]),"v",{body},"control",{control},"ran",TRUE())"#),step));
        }
    }
    scalars(cases);
}

#[test]
#[ignore = "requires DispatchLab plus the synthetic Period table on DAX_PORT"]
fn calendar_steps() {
    let mut cases = vec![];
    for (period, start) in [("MTD", 5), ("QTD", 4), ("YTD", 1)] {
        for body in [
            format!("TOTAL{period}(COUNTROWS('Period')+1,'Period'[Day])"),
            format!("CALCULATE(COUNTROWS('Period')+1,DATES{period}('Period'[Day]))"),
        ] {
            cases.push((format!(r#"DEFINE MEASURE Dispatch[Look]={body}
EVALUATE CALCULATETABLE(ROW("v",[Look],"control",DATEDIFF(DATE(2025,{start},1),DATE(2025,5,15),DAY)+1,"ran",TRUE()),'Period'[Day]=DATE(2025,5,15))"#), "COUNTROWS('Period')"));
        }
    }
    for (filter, step, control) in [
        ("DATEADD('Period'[Day],-1,MONTH)", "-1", "-1"),
        ("PARALLELPERIOD('Period'[Day],-1,MONTH)", "-1", "-1"),
        (
            "DATESINPERIOD('Period'[Day],MAX('Period'[Day]),-7,DAY)",
            "MAX('Period'[Day])",
            "DATE(2025,5,15)",
        ),
    ] {
        cases.push((format!(r#"DEFINE MEASURE Dispatch[Look]=CALCULATE(COUNTROWS('Period'),{filter})
EVALUATE CALCULATETABLE(ROW("v",[Look],"control",{control},"ran",TRUE()),'Period'[Day]=DATE(2025,5,15))"#),step));
    }
    for (function, control) in [
        ("OPENINGBALANCEMONTH", "DATE(2025,4,30)"),
        ("CLOSINGBALANCEQUARTER", "DATE(2025,6,30)"),
    ] {
        cases.push((format!(r#"DEFINE MEASURE Dispatch[Look]={function}(MAX('Period'[Day]),'Period'[Day])
EVALUATE CALCULATETABLE(ROW("v",[Look],"control",{control},"ran",TRUE()),'Period'[Day]=DATE(2025,5,15))"#),"MAX('Period'[Day])"));
    }
    scalars(cases);
}
