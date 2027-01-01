use dax_contract::{Diagnostic, Outcome, Severity, Source};
use dax_model::load_tmdl;
use dax_semantics::{Input, SourceKind, bind, check};

const DISPATCH: &str = include_str!(
    "../../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition/tables/Dispatch.tmdl"
);

#[test]
fn function_defaults_apply_by_position_not_by_number_of_required_parameters() {
    let load = load_tmdl([(
        "functions.tmdl",
        "function 'Local.Test' = (a = 1, b, c : INT64 = DIVIDE(4,2)) => a+b+c\n\
         function 'Local.Zero' = () => 1\nfunction 'Local.All' = (a=1, b=2) => a+b\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    for expr in [
        "Local.Test(,2)",
        "Local.Test(1,2,)",
        "Local.Test(,2,3)",
        "Local.Zero()",
        "Local.All()",
    ] {
        let result = check(&load, Input::Expression(expr));
        assert!(result.diagnostics.is_empty(), "{expr}: {result:?}");
    }
    for expr in [
        "Local.Test(1)",
        "Local.Test(1,,3)",
        "Local.Test(1,2,3,4)",
        "Local.Zero(1)",
    ] {
        let result = check(&load, Input::Expression(expr));
        assert_eq!(result.outcome.exit_code(), 2, "{expr}: {result:?}");
        assert_eq!(result.diagnostics[0].code, "argument-count");
    }
    for (args, exit) in [("1", 0), ("1,2", 2)] {
        let q = format!("DEFINE FUNCTION Local.Test = (a) => a EVALUATE {{ Local.Test({args}) }}");
        let result = check(&load, Input::Query(&q));
        assert_eq!(result.outcome.exit_code(), exit, "{q}: {result:?}");
    }
}

#[test]
fn model_functions_can_receive_visual_axes_and_resets() {
    for (axis, reset) in [
        ("ROWS", "LOWESTPARENT"),
        ("columns", "highestparent"),
        ("Rows", "NONE"),
    ] {
        let text = format!(
            "function 'Local.Position' = (v : SCALAR NUMERIC EXPR, a : ANYREF = {axis}) => ROWNUMBER(a, ORDERBY(v, DESC))\n\
             function 'Local.Size' = (a : anyref = {axis}, r : ANYREF = {reset}) => COUNTROWS(WINDOW(1, ABS, -1, ABS, a, r)) + COUNTROWS(WINDOW(1, ABS, -1, ABS, a, NONE))\n"
        );
        let load = load_tmdl([("functions.tmdl", text.as_str())]);
        let result = check(&load, Input::Model);
        assert!(result.diagnostics.is_empty(), "{text}: {result:?}");
    }
}

#[test]
fn direct_visual_arguments_need_a_name_or_an_available_axis() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for expr in [
        "ROWNUMBER(ROSW, ORDERBY(1, DESC))",
        "COLLAPSE(1, ROSW)",
        "ROWNUMBER(ROWS, ORDERBY(1, DESC))",
        "COLLAPSE(1, columns)",
        "RANK(ROWS, ORDERBY(1, DESC))",
        "RANK(DENSE, ROSW, ORDERBY(1, DESC))",
        "COUNTROWS(WINDOW(-1, 0, ROWS COLUMNS))",
    ] {
        let query = format!("EVALUATE {{ {expr} }}");
        for input in [Input::Expression(expr), Input::Query(&query)] {
            let result = check(&load, input);
            assert_eq!(result.outcome.exit_code(), 2, "{expr}: {result:?}");
            assert_eq!(result.diagnostics.len(), 1, "{expr}: {result:?}");
        }
    }
    for expr in [
        "ROWNUMBER(Dispatch, ORDERBY(Dispatch[Units], DESC))",
        "VAR src = Dispatch RETURN ROWNUMBER(src, ORDERBY(Dispatch[Units], DESC))",
        "ROWNUMBER(, ORDERBY(Dispatch[Units], DESC))",
        "ROWNUMBER(ORDERBY(Dispatch[Units], DESC), LAST)",
        "RANK(Dispatch, ORDERBY(Dispatch[Units]))",
    ] {
        let result = check(&load, Input::Expression(expr));
        assert!(result.diagnostics.is_empty(), "{expr}: {result:?}");
    }
}

#[test]
fn deferred_expressions_need_not_bind_a_visual_axis() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for text in [
        "DEFINE VAR Zz = ROWNUMBER(ROWS) EVALUATE {1}",
        "DEFINE TABLE Zz = {1} COLUMN Zz[M] = COLLAPSE(1, ROSW) EVALUATE {1}",
        "DEFINE TABLE Zz = {1} COLUMN Zz[M] = ROWNUMBER(ROWS) EVALUATE {MAXX(Zz, Zz[Value])}",
        "DEFINE FUNCTION Local.ConstVal = (x : SCALAR EXPR) => 1 EVALUATE {Local.ConstVal(ROWNUMBER(ROWS))}",
        "DEFINE FUNCTION Local.Pos = () => ROWNUMBER(ROWS) EVALUATE {1}",
        "DEFINE FUNCTION Local.Pos = () => ROWNUMBER(ROSW) EVALUATE {1}",
        "DEFINE FUNCTION Local.Pos = () => ROWNUMBER(ROSW) VAR Zz = Local.Pos() EVALUATE {1}",
        "DEFINE FUNCTION Local.Pos = () => ROWNUMBER(ROSW) FUNCTION Local.Wrapped = () => Local.Pos() EVALUATE {1}",
        "DEFINE FUNCTION Local.ConstVal = (x : SCALAR EXPR) => 1 VAR Zz = ROWNUMBER(ROWS) EVALUATE {Local.ConstVal(Zz)}",
    ] {
        let result = check(&load, Input::Query(text));
        assert!(result.diagnostics.is_empty(), "{text}: {result:?}");
    }
    for text in [
        "DEFINE VAR Zz = ROWNUMBER(ROWS) EVALUATE {Zz}",
        "DEFINE TABLE Zz = {1} COLUMN Zz[M] = COLLAPSE(1, ROSW) EVALUATE Zz",
        "DEFINE FUNCTION Local.Pos = () => ROWNUMBER(ROWS) EVALUATE {Local.Pos()}",
        "DEFINE FUNCTION Local.Pos = () => ROWNUMBER(ROSW) EVALUATE {Local.Pos()}",
        "DEFINE FUNCTION Local.Pos = () => ((ROWNUMBER(ROWS))) EVALUATE {Local.Pos()}",
        "DEFINE FUNCTION Local.ConstVal = (x : NUMERIC VAL) => 1 EVALUATE {Local.ConstVal(ROWNUMBER(ROWS))}",
        "DEFINE FUNCTION Local.ConstVal = (x : SCALAR VAL) => 1 VAR Zz = ROWNUMBER(ROWS) EVALUATE {Local.ConstVal(Zz)}",
        "DEFINE FUNCTION Local.ConstVal = (x : SCALAR EXPR) => 1 VAR Zz = ROWNUMBER(ROWS) EVALUATE {Local.ConstVal(Zz), Zz}",
    ] {
        let result = check(&load, Input::Query(text));
        assert_eq!(result.outcome.exit_code(), 2, "{text}: {result:?}");
    }
}

#[test]
fn visual_requirements_follow_only_used_definitions_and_eager_arguments() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for (definitions, call) in [
        (
            "FUNCTION Local.Pos = () => ROWNUMBER(ROWS, ORDERBY(1, DESC)) FUNCTION Local.Wrap = () => Local.Pos()",
            "Local.Wrap()",
        ),
        (
            "FUNCTION Local.Pos = () => IF(FALSE(), ROWNUMBER(ROWS, ORDERBY(1, DESC)), 1)",
            "Local.Pos()",
        ),
        (
            "VAR Zz = ROWNUMBER(ROWS, ORDERBY(1, DESC)) VAR Xxz = Zz",
            "Xxz",
        ),
        ("FUNCTION F = (x : VAL) => 1", "F(ROWS)"),
        ("FUNCTION F = (x : VAL) => 1", "F((COLUMNS))"),
        (
            "FUNCTION F = (x : ANYREF = ROWS) => ROWNUMBER(x, ORDERBY(1, DESC)) FUNCTION G = (y : ANYREF = ROWS) => F(y)",
            "G()",
        ),
        (
            "FUNCTION F = (x : ANYREF = ROWS) => ROWNUMBER(x) FUNCTION G = (y : ANYREF = ROWS) => F((y))",
            "G()",
        ),
        (
            "FUNCTION F = (x : VAL) => 1 FUNCTION G = (v : ANYREF = ROWS) => F(v)",
            "G()",
        ),
        (
            "FUNCTION F = (x : VAL) => 1 FUNCTION G = () => F(ROWS)",
            "G()",
        ),
        ("FUNCTION F = () => RUNNINGSUM(1, ROWS)", "F()"),
        ("FUNCTION F = () => ROWNUMBER(ROWS) VAR Zz = F()", "Zz"),
    ] {
        for (expr, exit) in [
            ("1".into(), 0),
            (format!("Local.ConstVal({call})"), 0),
            (call.to_string(), 2),
            (format!("Local.Eager({call})"), 2),
        ] {
            let text = format!(
                "DEFINE FUNCTION Local.ConstVal = (x : SCALAR EXPR) => 1 FUNCTION Local.Eager = (x : VAL) => 1 {definitions} EVALUATE {{ {expr} }}"
            );
            let result = check(&load, Input::Query(&text));
            assert_eq!(result.outcome.exit_code(), exit, "{text}: {result:?}");
            assert_eq!(
                result.diagnostics.len(),
                usize::from(exit != 0),
                "{text}: {result:?}"
            );
        }
    }
}

#[test]
fn visual_defaults_apply_only_to_omitted_arguments() {
    let load = load_tmdl([(
        "functions.tmdl",
        "function 'Local.F' = (x : SCALAR VAL = RUNNINGSUM(1)) => 1\n",
    )]);
    for (defs, name) in [
        ("", "Local.F"),
        (
            "DEFINE FUNCTION F = (x : SCALAR VAL = RUNNINGSUM(1)) => 1",
            "F",
        ),
        (
            "DEFINE FUNCTION H = () => ROWNUMBER(ROWS) FUNCTION F = (x : VAL = H()) => 1",
            "F",
        ),
    ] {
        for (arg, exit) in [("1", 0), ("", 2)] {
            let text = format!("{defs} EVALUATE {{ {name}(1), {name}({arg}) }}");
            let result = check(&load, Input::Query(&text));
            assert_eq!(result.outcome.exit_code(), exit, "{text}: {result:?}");
            assert_eq!(
                result.diagnostics.len(),
                usize::from(exit != 0),
                "{text}: {result:?}"
            );
        }
    }
    for text in [
        "DEFINE FUNCTION F = (x : SCALAR EXPR = RUNNINGSUM(1)) => 1 EVALUATE {F()}",
        "DEFINE FUNCTION F = (x : SCALAR VAL = ROWNUMBER(ROSW)) => 1 EVALUATE {F(1)}",
    ] {
        let result = check(&load, Input::Query(text));
        assert!(result.diagnostics.is_empty(), "{text}: {result:?}");
    }
}

#[test]
fn visual_arguments_follow_value_modes_and_reads_of_expression_defaults() {
    for (params, body, arg, error) in [
        ("x", "1", "RUNNINGSUM(1)", true),
        ("x : SCALAR", "1", "RUNNINGSUM(1)", true),
        ("x : NUMERIC", "1", "RUNNINGSUM(1)", true),
        ("x : TABLE", "1", "{RUNNINGSUM(1)}", true),
        ("x = RUNNINGSUM(1)", "1", "", true),
        ("x = RUNNINGSUM(1)", "1", "3", false),
        ("x : SCALAR EXPR = RUNNINGSUM(1)", "x", "", true),
        ("x : SCALAR EXPR = RUNNINGSUM(1)", "x + 1", "", true),
        ("x : SCALAR EXPR = RUNNINGSUM(1)", "x", "3", false),
        ("x : SCALAR EXPR = RUNNINGSUM(1)", "1", "", false),
        ("x : EXPR = RUNNINGSUM(1)", "VAR x=1 RETURN x", "", false),
        ("x : TABLE EXPR = {RUNNINGSUM(1)}", "COUNTROWS(x)", "", true),
        ("x : SCALAR EXPR", "x", "RUNNINGSUM(1)", true),
        ("x : EXPR", "1", "RUNNINGSUM(1)", false),
        ("x : ANYREF = ROWS", "1", "", false),
        ("x : ANYREF = ROWS", "1", "ROWS", false),
        ("x : COLUMNREF", "1", "RUNNINGSUM(1)", false),
        ("x : MEASUREREF", "1", "RUNNINGSUM(1)", false),
        ("x : TABLEREF", "1", "RUNNINGSUM(1)", false),
        ("x : CALENDARREF", "1", "RUNNINGSUM(1)", false),
        ("x : COLUMNREF = ROWS", "1", "", false),
        ("x : MEASUREREF = ROWS", "1", "", false),
        ("x : TABLEREF = ROWS", "1", "", false),
        ("x : CALENDARREF = ROWS", "1", "", false),
    ] {
        let lambda = format!("({params}) => {body}");
        let functions = format!("function 'Local.F' = {lambda}\n");
        let load = load_tmdl([("functions.tmdl", functions.as_str())]);
        for text in [
            format!("DEFINE FUNCTION F = {lambda} EVALUATE {{F({arg})}}"),
            format!("EVALUATE {{Local.F({arg})}}"),
        ] {
            let result = check(&load, Input::Query(&text));
            let codes: Vec<_> = result.diagnostics.iter().map(|d| d.code.as_str()).collect();
            assert_eq!(
                codes,
                error.then_some("unavailable-axis").as_slice(),
                "{lambda}: {text}: {result:?}"
            );
        }
    }
}

#[test]
fn forwarded_expression_defaults_depend_on_the_inner_read() {
    for (body, exit) in [("1", 0), ("x", 2)] {
        let text = format!(
            "DEFINE FUNCTION F = (x : EXPR) => {body} FUNCTION G = (y : EXPR = RUNNINGSUM(1)) => F(y) EVALUATE {{G()}}"
        );
        let functions = format!(
            "function 'Local.F' = (x : EXPR) => {body}\nfunction 'Local.G' = (y : EXPR = RUNNINGSUM(1)) => Local.F(y)\n"
        );
        let load = load_tmdl([("functions.tmdl", functions.as_str())]);
        for query in [text.as_str(), "EVALUATE {Local.G()}"] {
            let result = check(&load, Input::Query(query));
            assert_eq!(result.outcome.exit_code(), exit, "{query}: {result:?}");
        }
    }
}

#[test]
fn projected_window_relations_distinguish_lineage_from_unique_rows() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for (expr, ranking) in [
        ("ROWNUMBER(src, ORDERBY([Value]))", true),
        ("RANK(, src, ORDERBY([Value]))", true),
        ("RANK(DENSE, src, ORDERBY([Value]))", true),
        ("RANK(src, ORDERBY([Value]))", true),
        ("COUNTROWS(WINDOW(1, ABS, -1, ABS, src))", false),
        ("COUNTROWS(WINDOW(-1, 0, src))", false),
        ("COUNTROWS(INDEX(1, src))", false),
        ("COUNTROWS(OFFSET(1, src))", false),
    ] {
        let literal = expr.replace("src", "{1, 2}");
        let functions = format!("function 'Local.F' = (src : TABLE) => {expr}\n");
        let model = load_tmdl([("functions.tmdl", functions.as_str())]);
        for (schema, text) in [
            (
                &load,
                format!("EVALUATE ADDCOLUMNS({{1, 2}}, \"n\", {literal})"),
            ),
            (&load, format!("EVALUATE {{{literal}}}")),
            (
                &load,
                format!("EVALUATE VAR src = {{1,2}} RETURN ADDCOLUMNS(src,\"n\",{expr})"),
            ),
            (
                &load,
                format!("DEFINE FUNCTION F = (src : TABLE) => {expr} EVALUATE {{F({{1,2}})}}"),
            ),
            (
                &load,
                format!(
                    "DEFINE FUNCTION F = (src : TABLE) => ADDCOLUMNS(src,\"n\",{expr}) EVALUATE F({{1,2}})"
                ),
            ),
            (&model, "EVALUATE {Local.F({1,2})}".to_string()),
        ] {
            let result = check(schema, Input::Query(&text));
            assert_eq!(result.diagnostics.len(), 1, "{expr}: {text}: {result:?}");
            assert_eq!(
                result.diagnostics[0].code, "invalid-relation",
                "{text}: {result:?}"
            );
            assert_eq!(result.outcome.exit_code(), 2);
        }
        for text in [
            format!("DEFINE FUNCTION F = (x : EXPR) => 1 EVALUATE {{F({literal})}}"),
            format!("DEFINE FUNCTION F = () => {literal} EVALUATE {{1}}"),
            format!(
                "DEFINE TABLE T = {{1,2}} EVALUATE {{{}}}",
                expr.replace("src", "VALUES(T[Value])")
            ),
            "DEFINE TABLE T = {1,2} EVALUATE {Local.F(VALUES(T[Value]))}".into(),
        ] {
            let result = check(&model, Input::Query(&text));
            assert!(result.diagnostics.is_empty(), "{expr}: {text}: {result:?}");
        }
        let text = format!(
            "DEFINE TABLE T = {{1,2}} EVALUATE ADDCOLUMNS(T,\"n\",{})",
            expr.replace("src", "T").replace("[Value]", "T[Value]")
        );
        let result = check(&load, Input::Query(&text));
        assert_eq!(
            result.outcome.exit_code(),
            if ranking { 0 } else { 2 },
            "{text}: {result:?}"
        );
    }
}

#[test]
fn relation_diagnostics_point_to_the_input_not_the_window_bounds() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for (expr, input) in [
        ("ROWNUMBER(DISTINCT({1,2}))", "DISTINCT({1,2})"),
        ("RANK(GENERATESERIES(1,2))", "GENERATESERIES(1,2)"),
        ("WINDOW(-1,0,{1,2})", "{1,2}"),
        ("INDEX(1,ROW(\"x\",1))", "ROW(\"x\",1)"),
        (
            "OFFSET(1,DATATABLE(\"x\", INTEGER, {{1},{2}}))",
            "DATATABLE(\"x\", INTEGER, {{1},{2}})",
        ),
        ("OFFSET(1,DISTINCT({1,2}))", "DISTINCT({1,2})"),
    ] {
        let result = check(&load, Input::Expression(expr));
        assert_eq!(result.diagnostics.len(), 1, "{expr}: {result:?}");
        let d = &result.diagnostics[0];
        assert_eq!(d.code, "invalid-relation", "{expr}: {result:?}");
        assert_eq!(&expr[d.span.start as usize..d.span.end as usize], input);
    }
}

#[test]
fn projected_relations_include_source_tables_and_all_function_inputs() {
    let functions = "function 'Local.Pick' = (src : TABLE = {1,2}, y : SCALAR = 1) => COUNTROWS(INDEX(1,src))\n\
                     function 'Local.Fixed' = () => INDEX(1,{1,2})\n";
    let load = load_tmdl([("functions.tmdl", functions)]);
    for (text, count) in [
        ("EVALUATE ADDCOLUMNS(INDEX(1,{1,2}),\"n\",1)", 1),
        ("EVALUATE ADDCOLUMNS(INDEX(1,DISTINCT({1,2})),\"n\",1)", 0),
        ("DEFINE FUNCTION F = () => INDEX(1,{1,2}) EVALUATE F()", 1),
        ("DEFINE FUNCTION F = () => INDEX(1,{1,2}) EVALUATE {1}", 0),
        ("EVALUATE Local.Fixed()", 1),
        ("EVALUATE {Local.Pick(,3)}", 1),
        (
            "DEFINE TABLE T = {1,2} EVALUATE {Local.Pick(VALUES(T[Value]))}",
            0,
        ),
        (
            "DEFINE FUNCTION F = (src : TABLE = {1,2}) => COUNTROWS(INDEX(1,src)) EVALUATE {F()}",
            1,
        ),
    ] {
        let result = check(&load, Input::Query(text));
        assert_eq!(result.diagnostics.len(), count, "{text}: {result:?}");
        assert!(
            result
                .diagnostics
                .iter()
                .all(|d| d.code == "invalid-relation")
        );
    }
    for (args, count) in [
        ("{1,2},T", 1),
        ("T,{1,2}", 1),
        ("T,T", 0),
        ("{1,2},{1,2}", 2),
    ] {
        let text = format!(
            "DEFINE TABLE T = {{1,2}} FUNCTION F = (a : TABLE, b : TABLE) => ROW(\"a\",ROWNUMBER(a,ORDERBY([Value])),\"b\",ROWNUMBER(b,ORDERBY([Value]))) EVALUATE F({args})"
        );
        let result = check(&load, Input::Query(&text));
        assert_eq!(result.diagnostics.len(), count, "{text}: {result:?}");
        assert!(
            result
                .diagnostics
                .iter()
                .all(|d| d.code == "invalid-relation")
        );
    }
}

#[test]
fn window_checks_abstain_on_deferred_ranks_and_possible_keys() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for text in [
        "EVALUATE {IF(FALSE(), ROWNUMBER({1,2}), 1)}",
        "EVALUATE {COALESCE(1,RANK({1,2}))}",
        "DEFINE FUNCTION F = (x) => 1 EVALUATE {F(ROWNUMBER({1,2}))}",
        "DEFINE TABLE T = {1,2} EVALUATE INDEX(1,T,ORDERBY(T[Value]),MATCHBY(T[Value]))",
        "DEFINE TABLE T = {1,2} EVALUATE INDEX(1,T,ORDERBY(T[Value]),(MATCHBY(T[Value])))",
        "DEFINE TABLE T = {1,2} EVALUATE {ROWNUMBER(SELECTCOLUMNS(T,\"x\",T[Value]), ORDERBY([x]))}",
        "EVALUATE INDEX(1,DISTINCT({1,2}))",
        "EVALUATE WINDOW(1,ABS,-1,ABS,GENERATESERIES(1,2))",
        "DEFINE TABLE T = GENERATESERIES(1,2) EVALUATE OFFSET(1,T,ORDERBY(T[Value]))",
    ] {
        let result = check(&load, Input::Query(text));
        assert!(result.diagnostics.is_empty(), "{text}: {result:?}");
    }
}

#[test]
fn deep_visual_checks_do_not_hide_independent_short_paths() {
    let mut functions = String::from("function 'Local.F0' = () => ROWNUMBER(ROWS)\n");
    for i in 1..=32 {
        functions.push_str(&format!(
            "function 'Local.F{i}' = () => Local.F{}()\n",
            i - 1
        ));
    }
    let load = load_tmdl([("functions.tmdl", functions.as_str())]);
    let text = "EVALUATE {Local.F32(), Local.F1()}";
    let result = check(&load, Input::Query(text));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "unavailable-axis"
                && &text[d.span.start as usize..d.span.end as usize] == "Local.F1()"),
        "{result:?}"
    );
}

#[test]
fn visual_requirements_bound_recursion_and_shared_function_bodies() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let mut text = String::from("DEFINE FUNCTION Local.F0 = () => ROWNUMBER(ROWS)");
    for i in 1..=64 {
        let prev = i - 1;
        text.push_str(&format!(
            " FUNCTION Local.F{i} = () => Local.F{prev}() + Local.F{prev}()"
        ));
    }
    text.push_str(" FUNCTION Local.Loop = () => Local.Loop() EVALUATE {Local.F64(), Local.Loop()}");
    let result = check(&load, Input::Query(&text));
    assert_eq!(result.diagnostics.len(), 1, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "unavailable-axis");
}

#[test]
fn visual_only_functions_need_a_calculation_even_in_unused_measures() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for expr in [
        "RUNNINGSUM(1)",
        "IF(FALSE(), MOVINGAVERAGE(1, 2), 1)",
        "ISATLEVEL(1)",
    ] {
        let text = format!("DEFINE TABLE T = {{1}} MEASURE T[M] = {expr} EVALUATE T");
        let result = check(&load, Input::Query(&text));
        assert_eq!(result.outcome.exit_code(), 2, "{text}: {result:?}");
        assert_eq!(result.diagnostics[0].code, "unavailable-axis");
    }
    for text in [
        "DEFINE FUNCTION F = (x : EXPR) => 1 TABLE T = {1} MEASURE T[M] = F(RUNNINGSUM(1)) EVALUATE T",
        "DEFINE VAR Zz = RUNNINGSUM(1) EVALUATE {1}",
        "DEFINE FUNCTION F = (x : EXPR) => 1 EVALUATE {F(ROWS)}",
        "DEFINE FUNCTION F = (x : VAL) => 1 FUNCTION G = (v : ANYREF = ROWS) => F(v) EVALUATE {G(1)}",
        "DEFINE FUNCTION F = (x : ANYREF = ROWS) => ROWNUMBER(x, ORDERBY(Dispatch[Units], DESC)) FUNCTION G = (y : ANYREF = ROWS) => F(y) EVALUATE ADDCOLUMNS(VALUES(Dispatch[Units]), \"Position\", G(VALUES(Dispatch[Units])))",
        r#"DEFINE FUNCTION F = (x : VAL) => 1 FUNCTION G = () => ROWNUMBER(ROWS, ORDERBY(1, DESC))
           FUNCTION H = () => G() COLUMN Panel[Result] = RUNNINGSUM([Fee]) + H() + F(ROWS)
           TABLE Panel = ROW("Port", 2, "Fee", 4)
           WITH VISUAL SHAPE AXIS ROWS GROUP [Port] ORDER BY [Port] ASC DENSIFY "Padded"
           EVALUATE Panel"#,
    ] {
        let result = check(&load, Input::Query(text));
        assert!(result.diagnostics.is_empty(), "{text}: {result:?}");
    }
}

#[test]
fn explicit_val_arguments_keep_their_callers_axis_scope() {
    let load = load_tmdl([(
        "functions.tmdl",
        "function 'Local.ConstVal' = (x : SCALAR EXPR, y : NUMERIC VAL) => 1\n",
    )]);
    for (text, exit) in [
        ("Local.ConstVal(ROWNUMBER(ROWS), 1)", 0),
        ("Local.ConstVal(1, ROWNUMBER(ROWS))", 2),
    ] {
        let result = check(&load, Input::Expression(text));
        assert_eq!(result.outcome.exit_code(), exit, "{text}: {result:?}");
    }
}

#[test]
fn visual_axes_belong_to_the_calculation_not_the_entire_query() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let text = r#"DEFINE COLUMN Panel[Result] = COLLAPSE([Fee], COLUMNS)
        TABLE Panel = ROW("Port", 2, "Fee", 4)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Port] DENSIFY "Padded"
        EVALUATE Panel"#;
    assert!(check(&load, Input::Query(text)).diagnostics.is_empty());
    let unused = text
        .replace("COLUMNS", "ROSW")
        .replace("EVALUATE Panel", "EVALUATE {1}");
    assert!(check(&load, Input::Query(&unused)).diagnostics.is_empty());
    for bad in [
        text.replace("COLUMNS", "ROSW"),
        text.replace("COLUMNS", "ROSW")
            .replace("EVALUATE Panel", "EVALUATE ((Panel))"),
        text.replace("EVALUATE Panel", "EVALUATE { ROWNUMBER(ROWS) }"),
    ] {
        let result = check(&load, Input::Query(&bad));
        assert_eq!(result.outcome.exit_code(), 2, "{bad}: {result:?}");
    }
}

#[test]
fn model_functions_can_define_visual_calls_but_plain_queries_cannot_use_their_axes() {
    let text = "function 'Local.Pos' = () => ROWNUMBER(ROWS, ORDERBY(1, DESC))\n\
                function 'Local.Wrap' = () => IF(FALSE(), Local.Pos(), 1)\n\
                function 'Local.Ignore' = (x : SCALAR EXPR) => 1\n\
                function 'Local.Lazy' = () => Local.Ignore(Local.Pos())\n\
                function 'Local.Eager' = (x : VAL) => 1\n\
                function 'Local.Default' = (a : ANYREF = ROWS) => ROWNUMBER(a, ORDERBY(1, DESC))\n\
                function 'Local.Unused' = (a : ANYREF = ROWS) => 1\n";
    let load = load_tmdl([("functions.tmdl", text), ("Dispatch.tmdl", DISPATCH)]);
    assert!(check(&load, Input::Model).diagnostics.is_empty());
    for call in [
        "Local.Pos()",
        "Local.Wrap()",
        "Local.Eager(ROWS)",
        "Local.Default()",
        "Local.Default(COLUMNS)",
    ] {
        let result = check(&load, Input::Expression(call));
        assert_eq!(result.outcome.exit_code(), 2, "{call}: {result:?}");
        assert_eq!(result.diagnostics[0].code, "unavailable-axis");
    }
    for call in ["Local.Default(Dispatch)", "Local.Unused()", "Local.Lazy()"] {
        let result = check(&load, Input::Expression(call));
        assert!(result.diagnostics.is_empty(), "{call}: {result:?}");
    }
    let visual = r#"DEFINE COLUMN Panel[Result] = Local.Pos() + Local.Default()
        TABLE Panel = ROW("Port", 2)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Port] DENSIFY "Padded"
        EVALUATE Panel"#;
    assert!(check(&load, Input::Query(visual)).diagnostics.is_empty());
}

#[test]
fn visual_names_are_not_general_identifiers() {
    for (body, unknown) in [
        ("() => ROWNUMBER(ROSW, ORDERBY(1, DESC))", "ROSW"),
        ("() => COLLAPSE(1, ROSW)", "ROSW"),
        ("(a : ANYREF = ROSW) => ROWNUMBER(a)", "ROSW"),
        ("(r : ANYREF = LOWESTPARNT) => 1", "LOWESTPARNT"),
        ("(a : SCALAR = ROWS) => a", "ROWS"),
        ("(a : ANYREF = ABS(ROWS)) => a", "ROWS"),
        ("() => LOWESTPARENT", "LOWESTPARENT"),
        ("(a : ANYREF) => COUNTROWS(WINDOW(-1, 0, a, NON))", "NON"),
    ] {
        let text = format!("function 'Local.Test' = {body}\n");
        let load = load_tmdl([("functions.tmdl", text.as_str())]);
        let result = check(&load, Input::Model);
        assert_eq!(result.diagnostics.len(), 1, "{body}: {result:?}");
        let d = &result.diagnostics[0];
        assert_eq!(d.code, "unknown-name", "{body}: {result:?}");
        assert_eq!(&text[d.span.start as usize..d.span.end as usize], unknown);
    }

    let load = load_tmdl([(
        "model.tmdl",
        "table T\n\tmeasure Bad = COUNTROWS(WINDOW(-1, 0, T, NONE))\n",
    )]);
    for input in [
        Input::Model,
        Input::Query("EVALUATE { ROWS }"),
        Input::Query("EVALUATE WINDOW(-1, 0, T, HIGHESTPARENT)"),
    ] {
        let result = check(&load, input);
        assert_eq!(result.outcome.exit_code(), 2, "{result:?}");
        assert_eq!(result.diagnostics[0].code, "unknown-name");
    }
}

#[test]
fn fixed_function_outputs_are_checked_like_inline_tables() {
    for (table, column) in [
        (r#"SELECTCOLUMNS(T, "@Val", T[A])"#, "@Val"),
        (r#"ADDCOLUMNS(T, "@Val", T[A])"#, "@Val"),
        (r#"SUMMARIZECOLUMNS(T[A], "@Val", COUNTROWS(T))"#, "@Val"),
        ("T", "A"),
    ] {
        let text = format!(
            "table T\n\tcolumn A\n\tmeasure ViaFunction = SUMX(Local.Rows(), [@Vla])\n\
             function 'Local.Rows' = () => {table}\n"
        );
        let load = load_tmdl([("model.tmdl", text.as_str())]);
        assert!(!load.has_errors(), "{:?}", load.diagnostics);
        let result = check(&load, Input::Model);
        assert_eq!(result.outcome.exit_code(), 2, "{table}: {result:?}");
        assert_eq!(result.diagnostics[0].code, "unknown-member");
        let text = text.replace("@Vla", column);
        let load = load_tmdl([("model.tmdl", text.as_str())]);
        let result = check(&load, Input::Model);
        assert!(result.diagnostics.is_empty(), "{table}: {result:?}");
        let index = dax_semantics::impact::ReferenceIndex::new(&load.model);
        let root = dax_semantics::impact::select(&load.model, "T[A]").unwrap();
        let report = index.dependents(&[root]);
        assert!(report.not_analysed.is_empty(), "{table}: {report:?}");
        let caller = report
            .dependents
            .iter()
            .find(|d| d.object.name == "ViaFunction")
            .unwrap();
        assert_eq!(caller.direct, column == "A");
    }
}

#[test]
fn unknown_function_columns_are_disclosed_at_the_use_without_refusing() {
    let load = load_tmdl([(
        "functions.tmdl",
        "function 'Local.Pass' = (src : TABLE) => src\n\
         function 'Local.Loop' = () => Local.Loop()\n",
    )]);
    for (expr, column) in [
        ("SUMX(Local.Pass({1}), [Value])", "[Value]"),
        ("SUMX(Local.Loop(), [Maybe])", "[Maybe]"),
        ("SUMX(FILTER(Local.Pass({1}), TRUE()), [Maybe])", "[Maybe]"),
    ] {
        let result = check(&load, Input::Expression(expr));
        assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
        assert_eq!(result.diagnostics.len(), 1, "{result:?}");
        let d = &result.diagnostics[0];
        assert_eq!(d.code, "unchecked-column");
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(&expr[d.span.start as usize..d.span.end as usize], column);
    }
    let query = "DEFINE TABLE X = Local.Pass({1}) EVALUATE { SUMX(X, X[Value]) }";
    let result = check(&load, Input::Query(query));
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "unchecked-column");
}

#[test]
fn column_parameters_do_not_close_a_grouping_shape() {
    let load = load_tmdl([("model.tmdl", "table T\n\tcolumn A\n")]);
    let query = r#"DEFINE FUNCTION Local.Groups = (col : COLUMNREF) => SUMMARIZECOLUMNS(col, "@N", 1)
        EVALUATE { SUMX(Local.Groups(T[A]), [A] + [@N]) }"#;
    let result = check(&load, Input::Query(query));
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert_eq!(result.diagnostics.len(), 1, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "unchecked-column");
}

#[test]
fn a_damaged_function_definition_does_not_supply_an_arity() {
    let load = load_tmdl([("functions.tmdl", "function 'Local.F' = (a, ) => a\n")]);
    let result = check(&load, Input::Expression("Local.F()"));
    assert_eq!(result.outcome.exit_code(), 0, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "unchecked-function");
}

#[test]
fn coverage_counts_bodies_not_calls_and_skips_damaged_dax() {
    let load = load_tmdl([(
        "model.tmdl",
        "table T\n\tcolumn Id\n\tcolumn C = Local.F(1)\n\tmeasure M = Local.F(1) + Local.F(2)\n\tmeasure Broken = ABS(\n\
         function 'Local.F' = (a) => a\nrole Reader\n\ttablePermission T = T[Id] = 1\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let result = check(&load, Input::Model);
    let counts = result.coverage.unwrap();
    assert_eq!(
        counts.checked,
        ["measures", "columns", "functions", "roles"]
            .map(|k| (k.into(), 1))
            .into()
    );
    assert_eq!(counts.skipped, [("measures".into(), 1)].into());
}

#[test]
fn visibility_cannot_supply_a_missing_query_local_column() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for text in [
        r#"DEFINE TABLE T = ROW("x",1) EVALUATE SELECTCOLUMNS(T,"v",T[Wrong])"#,
        r#"DEFINE TABLE Panel = ROW("Port",2,"AllPorts",FALSE())
        WITH VISUAL SHAPE AXIS ROWS GROUP [Wrong] TOTAL [AllPorts] ORDER BY [Port] ASC
        EVALUATE Panel"#,
    ] {
        let result = dax_semantics::check_with_visibility(&load, Input::Query(text), true);
        assert!(
            matches!(result.outcome, Outcome::Refused { .. }),
            "{text}: {result:?}"
        );
        assert!(result.diagnostics.iter().any(|d| {
            d.code == "unknown-member"
                && d.severity == Severity::Error
                && &text[d.span.start as usize..d.span.end as usize] == "[Wrong]"
        }));
    }
}

#[test]
fn visibility_preserves_uncertainty_for_hidden_or_open_members() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for input in [
        Input::Expression("[Hidden]"),
        Input::Query(r#"DEFINE TABLE T = Dispatch EVALUATE SELECTCOLUMNS(T,"v",T[Hidden])"#),
        Input::Query(r#"DEFINE TABLE T = ROW("x",1) EVALUATE SELECTCOLUMNS(T,"v",[Hidden])"#),
    ] {
        let result = dax_semantics::check_with_visibility(&load, input, true);
        assert!(
            matches!(result.outcome, Outcome::Degraded { .. }),
            "{result:?}"
        );
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "unknown-member" && d.severity == Severity::Warning)
        );
    }
    let open = r#"DEFINE TABLE T = INFO.VIEW.COLUMNS() EVALUATE SELECTCOLUMNS(T,"v",T[Name])"#;
    let result = dax_semantics::check_with_visibility(&load, Input::Query(open), true);
    assert!(result.diagnostics.is_empty(), "{result:?}");
}

#[test]
fn iterator_table_input_keeps_the_outer_row_context() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let text = r#"SUMX(ROW("n",Dispatch[Units]),[n])"#;
    let bad = check(&load, Input::Expression(text));
    assert_eq!(bad.diagnostics.len(), 1, "{bad:?}");
    assert_eq!(bad.diagnostics[0].code, "no-row-context");
    let good = format!("SUMX(Dispatch,{text})");
    assert!(
        check(&load, Input::Expression(&good))
            .diagnostics
            .is_empty()
    );
}

#[test]
fn format_strings_and_calculation_items_do_not_supply_a_row() {
    let load = load_tmdl([(
        "T.tmdl",
        "table T\n\tcolumn N\n\tmeasure M = 1\n\t\tformatStringDefinition = FORMAT(T[N],\"0\")\n\
         \tmeasure Valid = 1\n\t\tformatStringDefinition = FORMAT(SUM(T[N]),\"0\")\n\
         table G\n\tcalculationGroup\n\t\tcalculationItem Copy = T[N]\n\
         \t\tcalculationItem Valid = SUMX(T,T[N])\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let result = check(&load, Input::Model);
    assert_eq!(result.diagnostics.len(), 2, "{result:?}");
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.code == "no-row-context")
    );
}

#[test]
fn query_column_requires_a_row_as_a_value() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let text = "DEFINE COLUMN Dispatch[Test] = 1 EVALUATE { Dispatch[Test] }";
    let result = check(&load, Input::Query(text));
    assert_eq!(result.diagnostics.len(), 1, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "no-row-context");
    let good =
        "DEFINE COLUMN Dispatch[Test] = Dispatch[Units] EVALUATE {SUMX(Dispatch,Dispatch[Test])}";
    assert!(check(&load, Input::Query(good)).diagnostics.is_empty());
}

#[test]
fn query_column_is_not_a_table() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let text = "DEFINE COLUMN Dispatch[Test] = 1 EVALUATE { COUNTROWS(Dispatch[Test]) }";
    let result = check(&load, Input::Query(text));
    assert_eq!(result.diagnostics.len(), 1, "{result:?}");
    assert_eq!(result.diagnostics[0].code, "argument-type");
}

#[test]
fn service_builtins_missing_from_discover() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for text in [
        "EVALUATE {HASH(1), HASH(2, TRUE(), \"tag\")}",
        "EVALUATE GROUPCROSSAPPLY(\"Fee\", 1, \"Tax\", 2)",
        "EVALUATE GROUPCROSSAPPLY(Dispatch[Units], Dispatch, \"Fee\", 1)",
    ] {
        let result = check(&load, Input::Query(text));
        assert!(
            result.diagnostics.is_empty(),
            "{text}: {:?}",
            result.diagnostics
        );
    }
    for text in ["EVALUATE {HASH()}", "EVALUATE GROUPCROSSAPPLY()"] {
        let result = check(&load, Input::Query(text));
        assert_eq!(result.diagnostics[0].code, "argument-count");
    }
}

#[test]
fn visual_argument_phrases_are_not_scalar_expressions() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for (call, phrase) in [
        ("ABS(ROWS COLUMNS)", "ROWS COLUMNS"),
        ("ABS(ASC BLANKS LAST)", "ASC BLANKS LAST"),
        ("VAR.S(ROWS COLUMNS)", "ROWS COLUMNS"),
        ("SWITCH(1, 2, 3, 4, DESC BLANKS FIRST)", "DESC BLANKS FIRST"),
    ] {
        let text = format!("EVALUATE {{ {call} }}");
        let result = check(&load, Input::Query(&text));
        let [d] = result.diagnostics.as_slice() else {
            panic!("{text}: {result:?}");
        };
        assert_eq!(d.code, "argument-type");
        assert_eq!(&text[d.span.start as usize..d.span.end as usize], phrase);
    }
    let text = r#"DEFINE TABLE Panel = ROW("Fee", 1)
        WITH VISUAL SHAPE AXIS ROWS GROUP [Fee]
        COLUMN Panel[Change] = NEXT([Fee], COLUMNS ROWS, ORDERBY([Fee], DESC BLANKS FIRST))
        COLUMN Panel[Size] = COUNTROWS(WINDOW(-1, 0, ROWS COLUMNS))
        EVALUATE Panel"#;
    let result = check(&load, Input::Query(text));
    assert!(result.diagnostics.is_empty(), "{result:?}");
}

#[test]
fn desktop_verdicts() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let mut differences = Vec::new();
    for line in include_str!("check.dax")
        .lines()
        .filter(|l| !l.starts_with("--"))
    {
        let (verdict, dax) = line.split_once(' ').unwrap();
        let result = check(&load, Input::Query(dax));
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.code.as_str())
            .collect();
        let matches = match verdict {
            "ok" => matches!(result.outcome, Outcome::Ok { .. }) && result.diagnostics.is_empty(),
            "gap" => errors.is_empty(),
            code => !errors.is_empty() && errors.iter().all(|&e| e == code),
        };
        if !matches {
            differences.push(format!("{line}: {:?}", result.diagnostics));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

fn apply_insertion(text: &str, d: &Diagnostic) -> String {
    assert_eq!(d.span.start, d.span.end);
    let mut edited = text.to_owned();
    edited.insert_str(d.span.start as usize, &d.fix.as_ref().unwrap().replacement);
    edited
}

#[test]
fn missing_return_groups_only_the_skipped_result() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let query = "EVALUATE VAR x=\"caf\u{e9}\"\r\n{x} EVALUATE {2 + }";
    let result = check(&load, Input::Query(query));
    let [missing, independent] = result.diagnostics.as_slice() else {
        panic!("{result:?}");
    };
    assert_eq!(missing.code, "DAXP1080");
    assert!(missing.message.contains("needs RETURN"));
    assert_eq!(missing.span.source, Source::Dax);
    assert_eq!(
        apply_insertion(query, missing),
        "EVALUATE VAR x=\"caf\u{e9}\"\r\nRETURN {x} EVALUATE {2 + }"
    );
    assert_eq!(independent.code, "DAXP1001");
    assert!(independent.fix.is_none());
}

#[test]
fn syntax_assistance_stops_without_hiding_raw_diagnostics() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let prefix = "EVALUATE {1 + }\n".repeat(31);
    let at_limit = check(&load, Input::Query(&format!("{prefix}EVALUATE {{ 1")));
    assert!(!at_limit.truncated);
    assert_eq!(at_limit.diagnostics.len(), 32);
    assert_eq!(
        at_limit.diagnostics[31].fix.as_ref().unwrap().replacement,
        "}"
    );

    // Recovery reports skipped tokens just before the missing RETURN, across the cutoff.
    let query = format!("{prefix}EVALUATE VAR x=1 {{x}}\nEVALUATE {{1 + }}\nEVALUATE {{ 1");
    let raw = bind(&load.model, &query, SourceKind::Query, None).syntax;
    let result = check(&load, Input::Query(&query));
    assert!(result.truncated);
    assert!(matches!(result.outcome, Outcome::Refused { .. }));
    assert_eq!(result.diagnostics.len(), raw.diagnostics.len());
    assert_eq!(result.diagnostics[31].code, "DAXP1005");
    assert_eq!(result.diagnostics[32].code, "DAXP1080");
    for (d, original) in result.diagnostics[32..].iter().zip(&raw.diagnostics[32..]) {
        assert_eq!(d.code, original.code.as_str());
        assert_eq!(d.message, original.code.default_message());
        assert_eq!(d.span.start, original.span.start);
        assert_eq!(d.span.end, original.span.end());
        assert!(d.fix.is_none());
    }
}

#[test]
fn return_insertion_maps_back_to_the_indented_measure() {
    let file = "\u{feff}table T\r\n\tmeasure A =\r\n\t\t\tVAR x = \"caf\u{e9}\"\r\n\t\t\tx\r\n";
    let load = load_tmdl([("T.tmdl", file)]);
    let result = check(&load, Input::Model);
    let [d] = result.diagnostics.as_slice() else {
        panic!("{result:?}");
    };
    assert_eq!(
        d.span.source,
        Source::Tmdl {
            path: "T.tmdl".into()
        }
    );
    let edited = apply_insertion(file, d);
    assert_eq!(edited, file.replace("\tx\r\n", "\tRETURN x\r\n"));
    let load = load_tmdl([("T.tmdl", edited.as_str())]);
    assert!(matches!(
        check(&load, Input::Model).outcome,
        Outcome::Ok { .. }
    ));
}

#[test]
fn correction_closes_a_name_without_replacing_its_spelling() {
    let load = load_tmdl([("T.tmdl", "table T\n\tmeasure Caf\u{e9} = 1\n")]);
    let result = check(&load, Input::Expression("[Caf\u{e9}"));
    let [d] = result.diagnostics.as_slice() else {
        panic!("{result:?}");
    };
    assert_eq!(d.code, "DAXL1004");
    assert_eq!(apply_insertion("[Caf\u{e9}", d), "[Caf\u{e9}]");
}

#[test]
fn ambiguous_recovery_neither_invents_a_return_nor_merges_nested_closers() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    let result = check(&load, Input::Expression("VAR x=ABS(1 RETURN x"));
    let [d] = result.diagnostics.as_slice() else {
        panic!("{result:?}");
    };
    assert_eq!(d.code, "DAXP1080");
    assert!(d.message.contains("existing RETURN"));
    assert!(d.fix.is_none());

    let result = check(&load, Input::Expression("ABS(ABS(1"));
    assert_eq!(result.diagnostics.len(), 2);
    for d in result.diagnostics {
        assert_eq!(d.code, "DAXP1002");
        assert!(d.fix.is_none());
    }
}

#[test]
fn invalid_define_targets_report_the_parser_error_at_the_name() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for (definition, name, code) in [
        ("MEASURE [Bad] = 1", "[Bad]", "DAXP1207"),
        ("COLUMN 'Bad' = 1", "'Bad'", "DAXP1207"),
        ("TABLE [Bad] = {1}", "[Bad]", "DAXP1208"),
        ("FUNCTION 'Bad' = () => 1", "'Bad'", "DAXP1209"),
    ] {
        let text = format!("DEFINE {definition} EVALUATE {{1}}");
        let result = check(&load, Input::Query(&text));
        assert!(
            matches!(result.outcome, Outcome::Refused { .. }),
            "{result:?}"
        );
        assert_eq!(result.diagnostics.len(), 1, "{result:?}");
        let d = &result.diagnostics[0];
        assert_eq!(d.code, code);
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(&text[d.span.start as usize..d.span.end as usize], name);
    }
}

#[test]
fn accepted_desktop_context_controls_have_no_false_errors() {
    let load = load_tmdl([
        ("Dispatch.tmdl", DISPATCH),
        (
            "Tariff.tmdl",
            "table Tariff\n\tcolumn Sku\n\tcolumn Charge\n",
        ),
        ("Days.tmdl", "table Days\n\tcolumn Date\n"),
        ("Adjustment.tmdl", "table Adjustment\n\tcolumn Adjustment\n"),
    ]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    for query in include_str!("desktop.dax")
        .lines()
        .filter(|s| !s.starts_with("--"))
    {
        let result = check(&load, Input::Query(query));
        assert!(
            result.diagnostics.is_empty(),
            "{query}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn outer_row_requires_a_definitely_rowless_call_before_reporting() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for text in [
        "EVALUATE { ABS(EARLIEST(Dispatch[Units])) }",
        "EVALUATE { EARLIER(Dispatch[Units], 2) }",
    ] {
        let result = check(&load, Input::Query(text));
        assert_eq!(result.diagnostics.len(), 1, "{text}: {result:?}");
        let d = &result.diagnostics[0];
        assert_eq!(d.code, "no-row-context");
        assert!(text[d.span.start as usize..d.span.end as usize].starts_with("EARL"));
    }
    for text in [
        "EVALUATE SUMMARIZE(Dispatch,Dispatch[Sku],\"n\",COUNTROWS(FILTER(Dispatch,Dispatch[Sku]=EARLIER(Dispatch[Sku]))))",
        "EVALUATE { LOOKUPVALUE(Dispatch[Units],Dispatch[Rate],12,Dispatch[Fee],2) }",
        "EVALUATE INDEX(1,ALL(Dispatch[Units]),ORDERBY(ABS(Dispatch[Units]-3),ASC))",
    ] {
        let result = check(&load, Input::Query(text));
        assert!(result.diagnostics.is_empty(), "{text}: {result:?}");
    }
}

#[test]
fn live_spans_distinguish_same_error_in_different_model_properties() {
    let mut load = load_tmdl([("t", "table T\n\tmeasure A = 1\n\tmeasure B = 2\n")]);
    let measures = &mut load.model.tables[0].measures;
    measures[0].expression = Some("[Missing]".into());
    measures[0].format_string_definition = Some("[Missing]".into());
    measures[1].expression = Some("[Missing]".into());
    let result = check(&load, Input::Model);
    assert_eq!(result.diagnostics.len(), 3);
    for (d, (name, property)) in result.diagnostics.iter().zip([
        ("A", "measure.expression"),
        ("A", "measure.formatStringDefinition"),
        ("B", "measure.expression"),
    ]) {
        assert_eq!(
            d.span.source,
            Source::Model {
                table: Some("T".into()),
                object: name.into(),
                property: property.into(),
            }
        );
        assert_eq!((d.span.start, d.span.end), (0, 9));
    }
}

#[test]
fn end_of_line_insertions_belong_to_the_measure_not_its_table() {
    let text = "table T\r\n\tcolumn K\r\n\tmeasure M = SUM(T[K]\r\n\tmeasure N = 1\r\n";
    let load = load_tmdl([("T.tmdl", text)]);
    let result = check(&load, Input::Model);
    let insertion = result
        .diagnostics
        .iter()
        .find(|d| d.span.start == d.span.end)
        .unwrap();
    assert_eq!(
        insertion.location.as_ref().unwrap().object.to_string(),
        "measure T[M]"
    );
}

#[test]
fn source_positions_and_dependencies_survive_partial_declarations() {
    let a = "\u{feff}table T\r\n\tcolumn N\r\n\t\tdataType: int64\r\n\tcolumn C = T[N]+1\r\n\tmeasure A = [B]\r\n";
    let b = "table T\r\n\tmeasure B =\r\n\t\t\tVAR label = \"caf\u{e9}\"\r\n\t\t\tRETURN [A] + T[N]\r\n";
    let load = load_tmdl([("a.tmdl", a), ("b.tmdl", b)]);
    let result = check(&load, Input::Model);
    assert_eq!(result.diagnostics.len(), 2, "{:?}", result.diagnostics);
    for d in &result.diagnostics {
        let Source::Tmdl { path } = &d.span.source else {
            panic!()
        };
        let file = if path == "a.tmdl" { a } else { b };
        let location = d.location.as_ref().unwrap();
        assert_eq!(location.object.kind, "measure");
        assert_eq!(location.object.table.as_deref(), Some("T"));
        assert_eq!(
            (location.object.name.as_str(), location.line),
            if path == "a.tmdl" { ("A", 5) } else { ("B", 4) }
        );
        let text = &file[d.span.start as usize..d.span.end as usize];
        match d.code.as_str() {
            "no-row-context" => assert_eq!((path.as_str(), text), ("b.tmdl", "T[N]")),
            "circular-measure" => assert!(matches!(text, "[A]" | "[B]")),
            _ => panic!("{d:?}"),
        }
    }
    assert!(matches!(result.outcome, Outcome::Refused { .. }));
}

#[test]
fn operand_vars_and_variations_do_not_hide_errors() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for text in [
        "3 * VAR x=4 RETURN x + 1",
        "'Dispatch'[Units].[Date]",
        "SUM('Dispatch'[Units].[Date])",
    ] {
        let result = check(&load, Input::Expression(text));
        assert!(
            matches!(result.outcome, Outcome::Ok { .. }),
            "{text} {result:?}"
        );
        assert!(result.diagnostics.is_empty(), "{text} {result:?}");
    }
    for (text, code) in [
        ("1 VAR x=4 RETURN x", "DAXP1006"),
        ("[Billed].[Date]", "DAXP1006"),
        ("SUM([Billed].[Date])", "DAXP1005"),
        ("1 + VAR x=4 RETURN x +", "DAXP1001"),
        ("1 + VAR x=[Missing] RETURN x", "unknown-member"),
    ] {
        let result = check(&load, Input::Expression(text));
        assert!(
            matches!(result.outcome, Outcome::Refused { .. }),
            "{text} {result:?}"
        );
        assert_eq!(result.diagnostics.len(), 1, "{text} {result:?}");
        assert_eq!(result.diagnostics[0].code, code);
        assert_eq!(result.diagnostics[0].severity, Severity::Error);
    }
}

#[test]
fn recovery_and_unknown_facts_are_not_evidence() {
    let load = load_tmdl([("Dispatch.tmdl", DISPATCH)]);
    for (text, code) in [
        ("Newest(Dispatch,Dispatch[Units])", "unknown-function"),
        ("SUM(Dispatch[Unit])", "unknown-member"),
        ("ABS(-1", "DAXP1002"),
    ] {
        let result = check(&load, Input::Expression(text));
        assert_eq!(result.diagnostics.len(), 1, "{text} {result:?}");
        let d = &result.diagnostics[0];
        assert_eq!(d.code, code);
        assert!(d.fix.is_none());
        assert_eq!(d.span.source, Source::Dax);
        if code == "unknown-function" {
            assert_eq!(d.severity, Severity::Warning);
        } else if code == "unknown-member" {
            assert!(d.message.contains("Did you mean 'Units'"));
        }
    }
    let broken = "SUM(Dispatch[Unit]";
    let result = check(&load, Input::Expression(broken));
    let [d] = result.diagnostics.as_slice() else {
        panic!("{result:?}");
    };
    assert_eq!(d.code, "DAXP1002");
    assert_eq!(apply_insertion(broken, d), "SUM(Dispatch[Unit])");
    let mixed = check(&load, Input::Query("EVALUATE {1 + VAR x=1 RETURN x, SUM(}"));
    assert!(
        mixed
            .diagnostics
            .iter()
            .any(|d| d.code == "DAXP1002" && d.severity == Severity::Error)
    );
}
