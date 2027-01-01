use dax_model::{Model, load_tmdl};
use dax_semantics::{
    Bindings, Severity, SourceKind, Target, bind, bind_expression, bind_model, bind_query,
};

fn model() -> Model {
    let load = load_tmdl([
        (
            "Dispatch.tmdl",
            include_str!(
                "../../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition/tables/Dispatch.tmdl"
            ),
        ),
        (
            "functions.tmdl",
            "function 'Math.Net' = (amount : SCALAR) => amount + [Billed]\n",
        ),
    ]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    load.model
}

fn refs<'a>(b: &'a Bindings, text: &str, token: &str) -> Vec<&'a Target> {
    b.syntax
        .references(text)
        .filter(|r| b.syntax.trimmed_span(r.node).text(text) == token)
        .map(|r| b.target(r.node).unwrap())
        .collect()
}

fn clean(b: &Bindings, text: &str) {
    assert_eq!(
        b.syntax.diagnostics().len(),
        0,
        "{text}: {:?}",
        b.syntax.diagnostics().collect::<Vec<_>>()
    );
    assert!(b.diagnostics.is_empty(), "{text}: {:?}", b.diagnostics);
    for r in b.syntax.references(text) {
        assert!(
            !matches!(b.target(r.node), None | Some(Target::Unresolved)),
            "{text}: {r:?}"
        );
    }
}

#[test]
fn external_names_are_fallbacks_not_definitions() {
    let mut load = dax_semantics::external::compose(
        load_tmdl([(
            "T.tmdl",
            "table T\n\tcolumn Key\n\tmeasure Real = 1\n\tmeasure Caller = [New PM]\n",
        )]),
        Some((
            "external.json",
            r#"{"tables":["St*_*","T"],"measures":["* PM","Real"]}"#,
        )),
        |load| load,
    )
    .unwrap();
    let mut cache = dax_semantics::BindingCache::default();
    assert_eq!(cache.bind(&load.model)[1].bindings.external.len(), 1);
    let text =
        "DEFINE MEASURE T[New PM] = [Real] EVALUATE { [New PM] + SUM(T[Key]) + COUNTROWS('ST_x') }";
    let b = bind_query(&load.model, text);
    clean(&b, text);
    assert_eq!(b.external.len(), 1);
    assert_eq!(b.external[0].span.text(text), "'ST_x'");
    assert_eq!(b.measures().next().unwrap().name, "Real");
    let bad = bind_expression(
        &load.model,
        "SUM(T[Missing]) + [New PMx] + COUNTROWS('xST_x')",
    );
    assert_eq!(bad.diagnostics.len(), 3);
    assert!(bad.external.is_empty());
    load.model.external = Default::default();
    assert_eq!(
        cache.bind(&load.model)[1].bindings.diagnostics[0].code,
        "unknown-member"
    );
}

#[test]
fn external_measures_still_have_measure_syntax() {
    use dax_semantics::{Input, check};
    let load = dax_semantics::external::compose(
        load_tmdl([("T.tmdl", "table T\n")]),
        Some((
            "external.json",
            r#"{"measures":["Net PM"],"tables":["Stage"]}"#,
        )),
        |load| load,
    )
    .unwrap();
    for (query, code) in [
        ("EVALUATE [Net PM]", "evaluate-table"),
        ("EVALUATE { SUM([Net PM]) }", "argument-type"),
        ("EVALUATE { CALCULATE(1, [Net PM] > 0) }", "measure-filter"),
        ("EVALUATE { SUM('Stage') }", "argument-type"),
    ] {
        let result = check(&load, Input::Query(query));
        assert_eq!(result.outcome.exit_code(), 2, "{query}");
        assert!(
            result.diagnostics.iter().any(|d| d.code == code),
            "{result:?}"
        );
        assert_eq!(result.coverage.unwrap().external_references, 1);
    }
    let result = check(&load, Input::Expression("SUM('Stage'[Cost]) + [Net PM]"));
    assert_eq!(result.outcome.exit_code(), 1);
}

#[test]
fn impact_uses_each_versions_definition_or_declaration() {
    use dax_semantics::impact::{ReferenceIndex, changes, select};
    let source =
        "table T\n\tmeasure Direct = [Net PM] + COUNTROWS('Stage')\n\tmeasure Caller = [Direct]\n";
    let declared = dax_semantics::external::compose(
        load_tmdl([("T.tmdl", source)]),
        Some((
            "external.json",
            r#"{"measures":["* PM"],"tables":["Stage"]}"#,
        )),
        |load| load,
    )
    .unwrap()
    .model;
    let generated = format!("{source}\tmeasure 'Net PM' = 1\ntable Stage\n");
    let defined = load_tmdl([("T.tmdl", generated.as_str())]).model;
    for (before, current) in [(&defined, &declared), (&declared, &defined)] {
        let roots: Vec<_> = changes(before, current)
            .unwrap()
            .into_iter()
            .map(|c| c.object)
            .collect();
        let index = ReferenceIndex::new(current);
        let result = index.dependents(&roots);
        assert_eq!(result.dependents.len(), 2, "{result:?}");
        let direct = result.dependents.iter().find(|d| d.direct).unwrap();
        assert_eq!(direct.references.len(), 2);
        for name in ["[Net PM]", "table:Stage"] {
            let other = select(before, name).unwrap();
            let local = select(current, name).unwrap();
            let result = index.dependents(&[other]);
            assert_eq!(result.dependents.len(), 2, "{result:?}");
            let direct = result.dependents.iter().find(|d| d.direct).unwrap();
            assert_eq!(direct.references[0].target, local);
        }
    }
}

#[test]
fn model_function_projections_keep_lineage_but_aliases_belong_to_the_call() {
    let load = load_tmdl([(
        "model.tmdl",
        "table T\n\tcolumn A\n\
         function 'Local.Rows' = () => VAR src = T RETURN SELECTCOLUMNS(src, [A], \"@Extra\", 1)\n\
         function 'Local.More' = () => ADDCOLUMNS(Local.Rows(), \"@Next\", [@Extra])\n",
    )]);
    let text = "SUMX(local.more(), [A] + [@Extra] + [@Next])";
    let b = bind_expression(&load.model, text);
    clean(&b, text);
    assert_eq!(
        refs(&b, text, "[A]"),
        [&Target::Column {
            table: "T".into(),
            name: "A".into()
        }]
    );
    for token in ["[@Extra]", "[@Next]"] {
        let Target::QueryColumn(id) = refs(&b, text, token)[0] else {
            panic!("{token}")
        };
        assert_eq!(b.syntax.trimmed_span(*id).text(text), "local.more()");
    }
}

#[test]
fn query_functions_follow_forward_declarations_and_shadow_model_functions() {
    let text = r#"DEFINE FUNCTION Local.Rows = () => Math.Net()
        FUNCTION Math.Net = () => ROW("@Val", 1)
        EVALUATE { SUMX(Local.Rows(), [@Val]) }"#;
    clean(&bind_query(&model(), text), text);
    let typo = text.replace("[@Val]", "[@Vla]");
    assert_eq!(
        bind_query(&model(), &typo).diagnostics[0].code,
        "unknown-member"
    );
}

#[test]
fn min_max_overloads_bind_columns_and_scalars_separately() {
    let text = "DEFINE TABLE T = ROW(\"n\",2) MEASURE T[Units] = 11 MEASURE Dispatch[Test] = MAX([Units])+MIN([Units])+MAX([Units],0)+MIN(0,[Units]) EVALUATE { [Test] }";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert!(matches!(
        refs(&b, text, "[Units]")[..],
        [
            Target::Column { .. },
            Target::Column { .. },
            Target::QueryMeasure(_),
            Target::QueryMeasure(_)
        ]
    ));
}

#[test]
fn column_or_table_arguments_do_not_depend_on_a_measure() {
    let load = load_tmdl([(
        "Clock.tmdl",
        "table Clock\n\tcolumn Stamp\n\t\tdataType: dateTime\n",
    )]);
    let text = r#"DEFINE TABLE T = ROW("n",2) MEASURE T[Stamp] = 11
        MEASURE Clock[Test] = COUNTROWS(VALUES([Stamp]))+COUNTROWS(DISTINCT([Stamp]))+COUNTROWS(DATESYTD([Stamp]))
        EVALUATE { [Test] }"#;
    let b = bind_query(&load.model, text);
    clean(&b, text);
    assert_eq!(
        refs(&b, text, "[Stamp]"),
        [&Target::Column {
            table: "Clock".into(),
            name: "Stamp".into()
        }; 3]
    );
}

#[test]
fn summarize_extensions_see_only_the_grouping_row() {
    let text = r#"EVALUATE SUMMARIZE(Dispatch,Dispatch[Sku],"Copy",[Sku],"Again",[Sku])"#;
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert_eq!(
        refs(&b, text, "[Sku]"),
        [refs(&b, text, "Dispatch[Sku]")[0]; 2]
    );
    let bad = text.replace("\"Again\",[Sku]", "\"Again\",[Copy]");
    assert_eq!(
        bind_query(&model(), &bad).diagnostics[0].code,
        "unknown-member"
    );
}

#[test]
fn query_definitions_reject_collisions_even_when_unused() {
    let model = model();
    for (definitions, token, code) in [
        ("TABLE 'dISPATCH' = {1}", "'dISPATCH'", "duplicate-table"),
        ("TABLE Zz = {1} TABLE zz = {2}", "zz", "duplicate-table"),
        ("VAR Zz = {1} TABLE zz = {2}", "zz", "duplicate-table"),
        ("TABLE zz = {1} VAR Zz = {2}", "zz", "duplicate-table"),
        ("VAR Zz = {1} VAR zz = {2}", "zz", "duplicate-variable"),
        ("COLUMN Dispatch[units] = 1", "[units]", "duplicate-column"),
        (
            "COLUMN Dispatch[billed] = 1",
            "[billed]",
            "duplicate-column",
        ),
        (
            "TABLE T = {1} COLUMN T[C] = 1 MEASURE t[c] = 2",
            "[C]",
            "duplicate-column",
        ),
        (
            "TABLE T = {1} MEASURE T[C] = 1 COLUMN t[c] = 2",
            "[c]",
            "duplicate-column",
        ),
        (
            "TABLE Zz = {1} COLUMN Zz[value] = 1",
            "[value]",
            "duplicate-column",
        ),
        (
            "COLUMN Dispatch[X] = 1 COLUMN dispatch[x] = 2",
            "[x]",
            "duplicate-column",
        ),
        (
            "MEASURE Dispatch[M] = 1 MEASURE Dispatch[m] = 2",
            "[m]",
            "duplicate-measure",
        ),
        (
            "TABLE Zz = {1} MEASURE Dispatch[M] = 1 MEASURE Zz[m] = 2",
            "[m]",
            "duplicate-measure",
        ),
    ] {
        let text = format!("DEFINE {definitions} EVALUATE {{1}}");
        let b = bind_query(&model, &text);
        let [d] = b.diagnostics.as_slice() else {
            panic!("{text}: {:?}", b.diagnostics);
        };
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.code, code, "{text}");
        assert_eq!(&text[d.span.clone()], token, "{text}");
    }
    for text in [
        "DEFINE VAR Dispatch = {1} EVALUATE Dispatch",
        "DEFINE MEASURE Dispatch[Billed] = 7 EVALUATE { [Billed] }",
        "DEFINE MEASURE Dispatch[Units] = 1 EVALUATE {1}",
        "DEFINE COLUMN Dispatch[X] = 1 MEASURE Dispatch[X] = 2 EVALUATE {1}",
        "DEFINE TABLE T = {1} MEASURE T[Value] = 2 COLUMN T[Billed] = 1 EVALUATE T",
        "DEFINE TABLE T = {1} TABLE U = {2} COLUMN T[C] = 1 MEASURE U[C] = 2 EVALUATE T",
        "DEFINE TABLE Zz = {1} COLUMN Zz[Units] = 1 COLUMN Dispatch[Value] = 2 EVALUATE Zz",
    ] {
        clean(&bind_query(&model, text), text);
    }
}

#[test]
fn query_tables_do_not_expose_same_named_model_tables_measures() {
    for source in ["{1}", "INFO.VIEW.COLUMNS()"] {
        let text = format!("DEFINE TABLE dispatch = {source} EVALUATE {{ Dispatch[Billed] }}");
        let b = bind_query(&model(), &text);
        assert!(b.diagnostics.iter().any(|d| d.code == "duplicate-table"));
        assert!(matches!(
            refs(&b, &text, "Dispatch[Billed]")[0],
            Target::Unknown | Target::Unresolved
        ));
        assert_eq!(b.measures().count(), 0);
        assert!(b.diagnostics.iter().all(|d| d.suggestion.is_none()));
    }
}

#[test]
fn known_measures_on_open_tables_are_not_unresolved_columns() {
    let load = load_tmdl([(
        "T.tmdl",
        "table T\n\tmeasure M = 1\n\tpartition T = calculated\n\t\tsource = INFO.VIEW.COLUMNS()\n",
    )]);
    assert!(!load.has_errors());
    let b = bind_expression(&load.model, "T[M]");
    assert_eq!(b.measures().count(), 1);
    let text = "DEFINE TABLE T = INFO.VIEW.COLUMNS() MEASURE T[M] = 1 EVALUATE {T[M]}";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert!(matches!(refs(&b, text, "T[M]")[0], Target::QueryMeasure(_)));
}

#[test]
fn row_qualifiers_do_not_invent_query_table_declarations() {
    let text = r#"SUMX(ROW("X[A]",2),X[A])+SUMX(Dispatch,''[Units])"#;
    let b = bind_expression(&model(), text);
    clean(&b, text);
    let qualifiers: Vec<_> = b
        .syntax
        .references(text)
        .filter_map(|r| b.syntax.qualified_name(r.node))
        .map(|(q, _)| b.target(q))
        .collect();
    assert_eq!(qualifiers, [Some(&Target::Unresolved); 2]);
}

#[test]
fn values_preserves_query_column_identity() {
    for text in [
        r#"DEFINE TABLE T = ROW("n",2) EVALUATE {SUMX(VALUES(T[n]),[n])}"#,
        r#"DEFINE VAR x = SUMX(S,[n]) TABLE S = VALUES(T[n]) TABLE T = ROW("n",2) EVALUATE {x}"#,
    ] {
        let b = bind_query(&model(), text);
        clean(&b, text);
        assert_eq!(refs(&b, text, "T[n]"), refs(&b, text, "[n]"));
    }
}

#[test]
fn summarizecolumns_filter_does_not_project_fields() {
    for filter in [
        "FILTER(Dispatch,TRUE())",
        "Dispatch",
        "NONVISUAL(TREATAS({1},Dispatch[Units]))",
    ] {
        let text = format!("SUMX(SUMMARIZECOLUMNS(Dispatch[Sku],{filter}),[Billed])");
        let b = bind_expression(&model(), &text);
        clean(&b, &text);
        assert_eq!(b.measures().count(), 1);
    }
    let text = r#"SUMX(SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL(Dispatch[Sku],"sub")),[sub])"#;
    let b = bind_expression(&model(), text);
    assert!(b.diagnostics.is_empty());
    assert_eq!(refs(&b, text, "[sub]"), [&Target::Unresolved]);
}

#[test]
fn window_with_skipped_types_uses_its_relation() {
    for bounds in ["-1,0", "1,ABS,0", "-1,0,REL", "-1,,0,", "1,ABS,0,REL"] {
        let text = format!(
            r#"EVALUATE VAR t=ADDCOLUMNS(Dispatch,"@n",[Units]+1) RETURN SELECTCOLUMNS(WINDOW({bounds},t,ORDERBY([@n])),[@n])"#
        );
        let b = bind_query(&model(), &text);
        clean(&b, &text);
        assert!(
            matches!(refs(&b, &text, "[@n]")[..], [Target::QueryColumn(a), Target::QueryColumn(b)] if a==b)
        );
    }
}

#[test]
fn treatas_preserves_home_column_identity() {
    let text = "SUMX(TREATAS({1},[Units]),[Units])";
    let b = bind(&model(), text, SourceKind::Measure, Some("Dispatch"));
    clean(&b, text);
    assert!(
        refs(&b, text, "[Units]")
            .iter()
            .all(|t| matches!(t, Target::Column { .. }))
    );
}

#[test]
fn visual_clauses_use_the_visual_input() {
    let text = r#"DEFINE COLUMN Panel[Place] = RANK(DENSE,ORDERBY([Fee]),PARTITIONBY([Typo]))
        TABLE Panel = ROW("Port",2,"AllPorts",FALSE(),"Fee",4)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Port] TOTAL [AllPorts] ORDER BY [Port] ASC
        EVALUATE Panel"#;
    let b = bind_query(&model(), text);
    assert_eq!(b.diagnostics.len(), 1);
    assert_eq!(b.diagnostics[0].code, "unknown-member");
    assert_eq!(&text[b.diagnostics[0].span.clone()], "[Typo]");
}

#[test]
fn visual_navigation_accepts_an_axis_without_an_expression() {
    let text = r#"DEFINE COLUMN Panel[Place] = CALCULATE([Fee],COLLAPSEALL(ROWS),EXPANDALL(COLUMNS))
        TABLE Panel = ROW("Port",2,"AllPorts",FALSE(),"Fee",4)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Port] TOTAL [AllPorts] ORDER BY [Port] ASC
        EVALUATE Panel"#;
    let b = bind_query(&model(), text);
    clean(&b, text);
    for axis in ["ROWS", "COLUMNS"] {
        assert_eq!(refs(&b, text, axis), [&Target::Keyword]);
    }
}

#[test]
fn desktop_witnesses() {
    let model = model();
    for text in include_str!("binding.dax")
        .lines()
        .filter(|l| !l.starts_with("--") && !l.is_empty())
    {
        let b = bind_query(&model, text);
        let rejected = match text {
            s if s.contains("VAR FOO") => Some(("duplicate-variable", "FOO")),
            s if s.starts_with("EVALUATE VAR a = b") => Some(("unknown-name", "b")),
            s if s.starts_with("EVALUATE ADDCOLUMNS") => Some(("unknown-member", "[A]")),
            s if s.contains("t[a]") => Some(("unknown-table", "t")),
            s if s.contains("CROSSJOIN") => Some(("ambiguous-name", "[A]")),
            _ => None,
        };
        if let Some((code, token)) = rejected {
            assert_eq!(b.diagnostics.len(), 1, "{text}: {:?}", b.diagnostics);
            let d = &b.diagnostics[0];
            assert_eq!((d.code, &text[d.span.clone()]), (code, token), "{text}");
        } else {
            clean(&b, text);
        }
    }
}

#[test]
fn generated_kpi_names_yield_to_declared_measures() {
    let load = load_tmdl([(
        "kpi",
        "table T\n\tmeasure Sales = 1\n\t\tkpi\n\t\t\ttargetExpression = 4\n\t\t\tstatusExpression = 1\n\t\t\ttrendExpression = -1\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let text = "[_Sales Goal] + [_sales STATUS] + T[_Sales Trend]";
    let b = bind_expression(&load.model, text);
    clean(&b, text);
    assert!(
        matches!(refs(&b,text,"[_sales STATUS]")[0], Target::KpiStatus(id) if id.name == "Sales")
    );
    assert!(
        matches!(refs(&b,text,"T[_Sales Trend]")[0], Target::KpiTrend(id) if id.name == "Sales")
    );
    let mut model = load.model;
    model.tables[0].measures.push(dax_model::Measure {
        name: "_Sales Status".into(),
        ..Default::default()
    });
    let b = bind_expression(&model, text);
    assert!(
        matches!(refs(&b,text,"[_sales STATUS]")[0], Target::Measure(id) if id.name == "_Sales Status")
    );
}

#[test]
fn calendar_names_are_not_tables() {
    let load = load_tmdl([(
        "clock",
        "table Clock\n\tcolumn Stamp\n\t\tdataType: dateTime\n\tcolumn Yr\n\tcolumn Wk\n\
         \tcalendar Seasons\n\t\tcalendarColumnGroup = year\n\t\t\tprimaryColumn: Yr\n\
         \t\tcalendarColumnGroup = week\n\t\t\tprimaryColumn: Wk\n\
         \t\tcalendarColumnGroup = date\n\t\t\tprimaryColumn: Stamp\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    for text in [
        "TOTALYTD(1, ('seasons'))",
        "DATESWTD(Seasons)",
        "DATEADD(Seasons, -1, WEEK)",
        "NAMEOF(Seasons)",
        "TABLEOF(Seasons)",
    ] {
        let b = bind_expression(&load.model, text);
        clean(&b, text);
        assert!(b.syntax.references(text).any(|r| matches!(
            b.target(r.node),
            Some(Target::Calendar { table, name }) if table == "Clock" && name == "Seasons"
        )));
    }
    for text in [
        "TOTALYTD(1, 'Seasns')",
        "DATESWTD(Seasns)",
        "COUNTROWS('Seasons')",
        "TOTALYTD('Seasons', Clock[Stamp])",
    ] {
        let b = bind_expression(&load.model, text);
        assert_eq!(b.diagnostics.len(), 1, "{text}");
        assert!(matches!(
            b.diagnostics[0].code,
            "unknown-name" | "unknown-table"
        ));
    }
}

#[test]
fn visual_shape_uses_its_input_and_exposes_the_densified_output() {
    let text = r#"DEFINE
        TABLE Other = ROW("Wrong", 0)
        COLUMN Panel[Change] = PREVIOUS([Fee], COLUMNS)
        COLUMN Panel[Later] = NEXT([Fee], 1, ROWS, DEFAULT, HIGHESTPARENT)
        COLUMN Panel[Place] = RANK(DENSE, ORDERBY([Fee], DESC))
        TABLE Panel = ROW("Port", 2, "AllPorts", FALSE(), "Fee", 4)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Port] TOTAL [AllPorts] ORDER BY [Port] ASC
        DENSIFY "Padded"
        EVALUATE FILTER(Panel, NOT([Padded])) ORDER BY Panel[Padded], Panel[Change]"#;
    let model = model();
    let b = bind_query(&model, text);
    clean(&b, text);
    for token in ["[Port]", "[AllPorts]", "[Fee]", "[Padded]", "Panel[Padded]"] {
        assert!(matches!(refs(&b, text, token)[0], Target::QueryColumn(_)));
    }
    assert_eq!(refs(&b, text, "COLUMNS"), [&Target::Keyword]);
    assert_eq!(refs(&b, text, "DEFAULT"), [&Target::Keyword]);
    for (token, missing) in [
        ("GROUP [Port]", "GROUP [Wrong]"),
        ("TOTAL [AllPorts]", "TOTAL [Billed]"),
        ("ORDER BY [Port]", "ORDER BY [Padded]"),
        ("PREVIOUS([Fee]", "PREVIOUS([Billed]"),
        ("ORDERBY([Fee]", "ORDERBY([Wrong]"),
        ("NOT([Padded]", "NOT([Wrong]"),
        ("Panel[Padded]", "Panel[Wrong]"),
    ] {
        let bad = text.replacen(token, missing, 1);
        let b = bind_query(&model, &bad);
        assert_eq!(b.diagnostics.len(), 1, "{bad}: {:?}", b.diagnostics);
        assert_eq!(b.diagnostics[0].code, "unknown-member");
    }
    let open = text.replace(
        r#"ROW("Port", 2, "AllPorts", FALSE(), "Fee", 4)"#,
        "INFO.VIEW.COLUMNS()",
    );
    let b = bind_query(&model, &open);
    assert!(b.diagnostics.is_empty());
    assert_eq!(refs(&b, &open, "[Port]")[0], &Target::Unresolved);
    assert!(matches!(
        refs(&b, &open, "[Padded]")[0],
        Target::QueryColumn(_)
    ));
}

#[test]
fn visual_shapes_stay_with_their_tables_across_definitions() {
    let model = model();
    let panel = r#"TABLE Panel = ROW("Port", 1)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Port] DENSIFY "Padded""#;
    for definitions in [format!("{panel} VAR a = 1"), format!("VAR a = 1 {panel}")] {
        let text = format!("DEFINE {definitions} EVALUATE FILTER(Panel, [Padded])");
        let b = bind_query(&model, &text);
        clean(&b, &text);
        for token in ["[Port]", "[Padded]"] {
            assert!(matches!(refs(&b, &text, token)[0], Target::QueryColumn(_)));
        }
    }

    let text = format!(
        r#"DEFINE {panel}
        TABLE Other = ROW("Zone", 2)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Zone] DENSIFY "Extra"
        EVALUATE FILTER(Panel, [Padded])
        EVALUATE FILTER(Other, [Extra])"#
    );
    clean(&bind_query(&model, &text), &text);
    for bad in [
        text.replace("[Port]", "[Padded]"),
        text.replace("[Extra]", "[Padded]"),
    ] {
        let b = bind_query(&model, &bad);
        assert_eq!(b.diagnostics.len(), 1, "{bad}: {:?}", b.diagnostics);
        assert_eq!(b.diagnostics[0].code, "unknown-member");
    }
}

#[test]
fn lookupvalue_search_columns_belong_to_the_result_table() {
    let load = load_tmdl([(
        "tables",
        "table Kiosk\n\tcolumn Badge\n\tcolumn Shelf\n\tcolumn Zone\n\
         table Island\n\tcolumn Tag\n\
         table Twin\n\tcolumn Tag\n\tcolumn Badge\n\tcolumn Zone\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    for host in ["Island", "Twin"] {
        for kind in [
            SourceKind::CalculatedColumn,
            SourceKind::RowLevelSecurity,
            SourceKind::Measure,
        ] {
            let text = "LOOKUPVALUE(Kiosk[Shelf], [Badge], 1, [Zone], 4)";
            let b = bind(&load.model, text, kind, Some(host));
            clean(&b, text);
            for name in ["Badge", "Zone"] {
                assert_eq!(
                    refs(&b, text, &format!("[{name}]")),
                    [&Target::Column {
                        table: "Kiosk".into(),
                        name: name.into()
                    }]
                );
            }
            let bad = "LOOKUPVALUE(Kiosk[Shelf], [Tag], 1)";
            let b = bind(&load.model, bad, kind, Some(host));
            assert_eq!(b.diagnostics.len(), 1);
            assert_eq!(b.diagnostics[0].code, "unknown-member");
            assert_eq!(&bad[b.diagnostics[0].span.clone()], "[Tag]");
        }
    }
    let text = "EVALUATE { LOOKUPVALUE((Kiosk[Shelf]), ([Badge]), 1) }";
    clean(&bind_query(&load.model, text), text);
    for kind in [SourceKind::RowLevelSecurity, SourceKind::CalculatedColumn] {
        let text = "LOOKUPVALUE(Kiosk[Shelf], [Badge], [Tag], [Tag]) + SUM([Tag])";
        clean(&bind(&load.model, text, kind, Some("Island")), text);
    }
    let bad = "EVALUATE { LOOKUPVALUE(Kiosk[Shelf], [Badge], [Badge], [Zone]) + SUM([Badge]) }";
    let b = bind_query(&load.model, bad);
    assert_eq!(
        b.diagnostics
            .iter()
            .map(|d| &bad[d.span.clone()])
            .collect::<Vec<_>>(),
        ["[Badge]", "[Zone]", "[Badge]"]
    );
}

#[test]
fn window_clauses_and_results_keep_the_explicit_relation() {
    let text = "EVALUATE VAR t = ADDCOLUMNS(Dispatch,\"@n\",[Units]+1) RETURN SELECTCOLUMNS(OFFSET(1,t,ORDERBY([Rate])),[@n])";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert!(matches!(refs(&b,text,"[Rate]")[0], Target::Column { name,.. } if name == "Rate"));
    assert!(matches!(refs(&b, text, "[@n]")[0], Target::QueryColumn(_)));

    let text = "EVALUATE SELECTCOLUMNS(INDEX(1,ORDERBY(Dispatch[Units])),[Maybe])";
    let b = bind_query(&model(), text);
    assert_eq!(refs(&b, text, "[Maybe]"), [&Target::Unresolved]);
    assert!(b.diagnostics.is_empty());
}

#[test]
fn treatas_exposes_target_columns_not_input_aliases() {
    let text =
        "EVALUATE SELECTCOLUMNS(TREATAS({(2,3)},Dispatch[Units],Dispatch[Fee]),[Units],[Fee])";
    let b = bind_query(&model(), text);
    clean(&b, text);
    for token in ["[Units]", "[Fee]"] {
        assert!(
            matches!(refs(&b, text, token)[0],Target::Column { table,.. } if table == "Dispatch")
        );
    }
}

#[test]
fn precedence_and_dependencies() {
    let text = "DEFINE TABLE T = ROW(\"n\",2) MEASURE T[Units] = 11 MEASURE Dispatch[Test] = [Units]+SUM([Units]) EVALUATE { [Units], SUMX(Dispatch,[Units]), [Test], [BILLED], 'dispatch'[Billed] }";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert!(matches!(&refs(&b,text,"[Units]")[..],
        [Target::QueryMeasure(a),Target::Column{..},Target::QueryMeasure(b),Target::Column{..}] if a==b));
    assert_eq!(
        b.measures()
            .map(|m| (m.table.as_str(), m.name.as_str()))
            .collect::<Vec<_>>(),
        [("Dispatch", "Billed"); 2]
    );
    let text =
        "DEFINE MEASURE Dispatch[Billed] = [Total Units] EVALUATE { [Billed], Dispatch[Billed] }";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert_eq!(
        b.measures().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        ["Total Units"]
    );
    assert!(matches!(
        refs(&b, text, "Dispatch[Billed]")[0],
        Target::QueryMeasure(_)
    ));
}

#[test]
fn query_columns_shadow_measures_only_in_their_row() {
    for source in [
        "ADDCOLUMNS({1},\"Billed\",2)",
        "SELECTCOLUMNS(Dispatch,\"Billed\",[Units])",
        "SUMMARIZECOLUMNS(Dispatch[Sku],\"Billed\",2)",
    ] {
        let text = format!(
            "EVALUATE VAR v = {source} RETURN FILTER(v,[Billed]>1) ORDER BY [Billed] EVALUATE {{[Billed]}}"
        );
        let b = bind_query(&model(), &text);
        clean(&b, &text);
        assert!(matches!(&refs(&b,&text,"[Billed]")[..],
            [Target::QueryColumn(a),Target::QueryColumn(b),Target::Measure(_)] if a==b));
        assert_eq!(b.measures().count(), 1);
    }
}

#[test]
fn lexical_scopes_and_functions() {
    let text = "VAR Dispatch=1 RETURN Math.Net(Dispatch)+SUM(Dispatch[Units])+(VAR Dispatch=2 RETURN 'Dispatch')";
    let b = bind_expression(&model(), text);
    clean(&b, text);
    assert!(matches!(refs(&b,text,"Math.Net")[0],Target::Function(n) if n=="Math.Net"));
    assert!(matches!(refs(&b, text, "SUM")[0], Target::Builtin("SUM")));
    assert!(matches!(
        refs(&b, text, "Dispatch[Units]")[0],
        Target::Column { .. }
    ));
    let outer = refs(&b, text, "Dispatch")[0];
    let inner = refs(&b, text, "'Dispatch'")[0];
    assert!(matches!((outer,inner),(Target::Variable(a),Target::Variable(b)) if a!=b));
    let text = "DEFINE FUNCTION M.Test = (a) => a + [Billed] EVALUATE {m.test(1)}";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert!(matches!(refs(&b, text, "a")[0], Target::Parameter(_)));
    assert!(matches!(
        refs(&b, text, "m.test")[0],
        Target::QueryFunction(_)
    ));
}

#[test]
fn query_variables_bind_forward_but_duplicates_never_fall_back_to_a_table() {
    let text = "DEFINE VAR a = 'Dispatch' VAR Dispatch = 3 EVALUATE {a, Dispatch}";
    let b = bind_query(&model(), text);
    clean(&b, text);
    assert!(matches!(
        refs(&b, text, "'Dispatch'")[..],
        [Target::Variable(_)]
    ));
    assert_eq!(refs(&b, text, "'Dispatch'"), refs(&b, text, "Dispatch"));

    let text = "DEFINE VAR Dispatch = 1 VAR DISPATCH = 2 EVALUATE {Dispatch, 'Dispatch'}";
    let b = bind_query(&model(), text);
    assert_eq!(b.diagnostics.len(), 1);
    assert_eq!(b.diagnostics[0].code, "duplicate-variable");
    for name in ["Dispatch", "'Dispatch'"] {
        assert_eq!(refs(&b, text, name), [&Target::Ambiguous]);
    }
}

#[test]
fn quoted_kelvin_sign_matches_ascii_k_in_visible_locals() {
    for text in [
        "DEFINE VAR a = '\u{212a}' VAR k = 1 EVALUATE {a, k}",
        "EVALUATE VAR k = 1 RETURN { '\u{212a}', k }",
        "DEFINE FUNCTION f = (k) => '\u{212a}' + k EVALUATE {f(1)}",
    ] {
        let b = bind_query(&model(), text);
        clean(&b, text);
        assert_eq!(refs(&b, text, "'\u{212a}'"), refs(&b, text, "k"));
    }
}

#[test]
fn variation_binds_only_the_base_column() {
    let text = "'dispatch'[units].[Billed]";
    let b = bind_expression(&model(), text);
    clean(&b, text);
    let mut references = b.syntax.references(text);
    let base = references.next().unwrap().node;
    assert!(references.next().is_none());
    let parent = b.syntax.nodes[base.index()].parent.unwrap();
    let (column, suffix) = b.syntax.variation(parent).unwrap();
    assert_eq!(column, base);
    assert!(
        matches!(b.target(base), Some(Target::Column { table, name })
        if table == "Dispatch" && name == "Units")
    );
    assert_eq!(b.target(suffix), None);
    assert_eq!(b.measures().count(), 0);

    let b = bind_expression(&model(), "Dispatch[Billed].[Date]");
    assert_eq!(b.measures().count(), 0);
    assert_eq!(b.diagnostics.len(), 1);
    assert_eq!(b.diagnostics[0].code, "unknown-member");
    assert_eq!(b.diagnostics[0].suggestion, None);
}

#[test]
fn operand_variables_shadow_only_inside_their_return_expression() {
    let text = "EVALUATE VAR x=1 RETURN { x + VAR x=x+[Billed] RETURN x * VAR y=x RETURN y+x+[Total Units], x }";
    let b = bind_query(&model(), text);
    clean(&b, text);
    let xs = refs(&b, text, "x");
    let outer = xs[0];
    let inner = xs[2];
    assert!(matches!((outer, inner), (Target::Variable(a), Target::Variable(b)) if a != b));
    assert_eq!(xs, [outer, outer, inner, inner, inner, outer]);
    assert!(matches!(refs(&b, text, "y")[..], [Target::Variable(_)]));
    assert_eq!(
        b.measures().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        ["Billed", "Total Units"]
    );
}

#[test]
fn precise_diagnostics_after_multibyte_text() {
    for (expr, token, code, suggestion) in [
        (
            "3 * VAR x=4 RETURN x + missing",
            "missing",
            "unknown-name",
            None,
        ),
        (
            "'Dispatch'[Unts].[Date]",
            "[Unts]",
            "unknown-member",
            Some("Units"),
        ),
        (
            "'Disptch'[Units].[Date]",
            "'Disptch'",
            "unknown-table",
            Some("Dispatch"),
        ),
        (
            "SUM('Disptch'[Units])",
            "'Disptch'",
            "unknown-table",
            Some("Dispatch"),
        ),
        (
            "SUM(Dispatch[Unts])",
            "[Unts]",
            "unknown-member",
            Some("Units"),
        ),
        ("[Billd]", "[Billd]", "unknown-member", Some("Billed")),
        (
            "VAR amount=1 RETURN amont",
            "amont",
            "unknown-name",
            Some("amount"),
        ),
        (
            "Math.Nett(1)",
            "Math.Nett",
            "unknown-function",
            Some("Math.Net"),
        ),
        (
            "SUMXX(Dispatch,1)",
            "SUMXX",
            "unknown-function",
            Some("SUMX"),
        ),
        (
            "SUMX(ROW(\"Gross\",1),[Gros])",
            "[Gros]",
            "unknown-member",
            Some("Gross"),
        ),
        (
            "SUMX(CROSSJOIN(ROW(\"X[A]\",1),ROW(\"Y[A]\",2)),[A])",
            "[A]",
            "ambiguous-name",
            None,
        ),
    ] {
        let text = format!("/* 🦀 é */ {expr}");
        let b = bind_expression(&model(), &text);
        assert_eq!(b.diagnostics.len(), 1, "{text}: {:?}", b.diagnostics);
        let d = &b.diagnostics[0];
        let start = text.rfind(token).unwrap();
        assert_eq!(d.span, start..start + token.len(), "{text}");
        assert_eq!(d.code, code, "{text}");
        assert_eq!(d.suggestion.as_deref(), suggestion, "{text}");
        assert_eq!(
            d.severity,
            if code == "unknown-function" {
                Severity::Warning
            } else {
                Severity::Error
            }
        );
    }
}

#[test]
fn open_shapes_and_catalog_gaps_are_not_errors() {
    let text =
        "SUMX(ADDCOLUMNS(INFO.VIEW.COLUMNS(),\"Extra\",1),[Name]+[Extra])+NewerThanCatalog()";
    let b = bind_expression(&model(), text);
    assert_eq!(b.diagnostics.len(), 1);
    assert_eq!(b.diagnostics[0].severity, Severity::Warning);
    assert_eq!(refs(&b, text, "[Name]"), [&Target::Unresolved]);
    assert!(matches!(
        refs(&b, text, "[Extra]")[0],
        Target::QueryColumn(_)
    ));
    let text = "DEFINE TABLE T = INFO.VIEW.COLUMNS() EVALUATE {SUMX(T,T[Name])}";
    let b = bind_query(&model(), text);
    assert!(b.diagnostics.is_empty());
    assert_eq!(refs(&b, text, "T[Name]"), [&Target::Unresolved]);
    let text = "DEFINE TABLE T = CROSSJOIN(T,T) EVALUATE T ORDER BY [Possible]";
    let b = bind_query(&model(), text);
    assert!(b.diagnostics.is_empty());
    assert_eq!(refs(&b, text, "[Possible]"), [&Target::Unresolved]);
    let load = load_tmdl([(
        "T.tmdl",
        "table T\n\tpartition T = calculated\n\t\tsource = INFO.VIEW.COLUMNS()\n",
    )]);
    assert!(!load.has_errors());
    let b = bind_expression(&load.model, "T[Name]");
    assert!(b.diagnostics.is_empty());
    assert_eq!(refs(&b, "T[Name]", "T[Name]"), [&Target::Unresolved]);
}

#[test]
fn ambiguous_declarations_are_not_selected_by_order() {
    let mut m = model();
    m.tables.push(dax_model::Table {
        name: "Other".into(),
        measures: vec![dax_model::Measure {
            name: "BILLED".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let text = "[Billed] + Other[Billed]";
    let b = bind_expression(&m, text);
    assert_eq!(b.diagnostics.len(), 1);
    assert_eq!(b.diagnostics[0].code, "ambiguous-name");
    assert_eq!(b.diagnostics[0].span, 0..8);
    assert_eq!(refs(&b, text, "[Billed]"), [&Target::Ambiguous]);
    assert_eq!(b.measures().next().unwrap().table, "Other");
}

#[test]
fn model_bodies_and_file_offsets() {
    let mut m = model();
    let function = bind_model(&m)
        .find(|b| b.kind == SourceKind::UdfBody)
        .unwrap();
    clean(&function.bindings, function.expression.text());
    assert!(matches!(
        refs(&function.bindings, function.expression.text(), "amount")[0],
        Target::Parameter(_)
    ));
    assert_eq!(function.bindings.measures().next().unwrap().name, "Billed");
    let text = "table T\r\n\tmeasure M =\r\n\t\t\t/* é */\r\n\t\t\t[Badd]\r\n";
    let load = load_tmdl([("model.tmdl", text)]);
    let m_body = bind_model(&load.model).next().unwrap();
    let at = m_body
        .expression
        .file_span(m_body.bindings.diagnostics[0].span.clone())
        .unwrap();
    assert_eq!(&text[at.bytes], "[Badd]");
    m.tables[0].measures.push(dax_model::Measure {
        name: "Units".into(),
        ..Default::default()
    });
    for kind in [SourceKind::CalculatedColumn, SourceKind::RowLevelSecurity] {
        let b = bind(&m, "[Units]", kind, Some("Dispatch"));
        assert!(matches!(
            refs(&b, "[Units]", "[Units]")[0],
            Target::Column { .. }
        ));
    }
}
