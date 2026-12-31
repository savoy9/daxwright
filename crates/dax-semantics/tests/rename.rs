use dax_contract::impact::HeaderChange;
use dax_semantics::rename::{Plan, plan};

fn rename(model: &str, query: &str, old: &str, new: &str) -> Result<Plan, String> {
    let queries = if query.is_empty() {
        vec![]
    } else {
        vec![("q.dax".into(), query.into())]
    };
    plan(&[("m.tmdl".into(), model.into())], &queries, old, new)
}

#[test]
fn updates_only_bound_tokens_and_generated_kpis() {
    let model = concat!(
        "\u{feff}table T\r\n\tmeasure M = 2\r\n\t\tkpi\r\n",
        "\t\t\ttargetExpression = [M] + 1\r\n",
        "\tmeasure N = ```\r\n\t\t\tT /*keep*/ [m] + [_M Goal] // [M]\r\n\t\t```\r\n",
        "\tmeasure Label\r\n\t\texpression: \"IF([M]>0,\"\"[M]\"\",\"\"No\"\")\"\r\n",
    );
    let query = "\u{feff}DEFINE MEASURE T[M] = 7\r\nEVALUATE { [M] }";
    let p = rename(model, query, "[M]", "Bob's \"net\"]").unwrap();
    assert_eq!(
        p.changed["m.tmdl"],
        model
            .replace("measure M", "measure 'Bob''s \"net\"]'")
            .replace("[M] + 1", "[Bob's \"net\"]]] + 1")
            .replace("[m]", "[Bob's \"net\"]]]")
            .replace("[_M Goal]", "[_Bob's \"net\"]] Goal]")
            .replace("IF([M]", "IF([Bob's \"\"net\"\"]]]")
    );
    assert!(!p.changed.contains_key("q.dax"));
}

const MODEL: &str = "\
model Model
\tdefaultMeasure: T.M
ref table T
table T
\tcolumn Id
\t\tsourceColumn: Id
\tcolumn Name
\t\tsortByColumn: Id
\t\trelatedColumnDetails
\t\t\tgroupByColumn: T.Id
\tmeasure M = SUM(T[Id])
\thierarchy H
\t\tlevel L
\t\t\tcolumn: Id
\tcalendar Fiscal
\t\tcalendarColumnGroup = year
\t\t\tprimaryColumn: Id
table U
\tcolumn Id
\t\tvariation V
\t\t\tdefaultColumn: T.Id
\t\t\tdefaultHierarchy: T.H
relationship R
\tfromColumn: U.Id
\ttoColumn: T.Id
role Reader
\ttablePermission T = [Id] > 0
\t\tcolumnPermission Id = read
perspective P
\tperspectiveTable T
\t\tperspectiveColumn Id
\t\tperspectiveMeasure M
cultureInfo fr-FR
\ttranslations
\t\tmodel Model
\t\t\ttable T
\t\t\t\tcolumn Id
\t\t\t\t\tcaption: Id
";

#[test]
fn column_keeps_source_and_other_table_but_follows_metadata_and_query_headers() {
    let p = rename(
        MODEL,
        "\u{feff}EVALUATE T\nEVALUATE VALUES(T[Id])",
        "T[Id]",
        "Key's no.",
    )
    .unwrap();
    let out = &p.changed["m.tmdl"];
    assert_eq!(out.matches("'Key''s no.'").count(), 10, "{out}");
    assert!(out.contains("sourceColumn: Id"));
    assert!(out.contains("caption: Id"));
    assert!(out.contains("fromColumn: U.Id"));
    assert!(out.contains("tablePermission T = [Key's no.] > 0"));
    assert_eq!(
        p.changed["q.dax"],
        "\u{feff}EVALUATE T\nEVALUATE VALUES(T[Key's no.])"
    );
    assert_eq!(p.query_outputs.len(), 2);
    for output in p.query_outputs {
        let HeaderChange::Changed { added, removed } = output.change else {
            panic!()
        };
        assert_eq!(added, ["T[Key's no.]"]);
        assert_eq!(removed, ["T[Id]"]);
    }
}

#[test]
fn table_rename_follows_query_definition_homes_not_column_or_measure_names() {
    let p = rename(
        MODEL,
        "DEFINE MEASURE T[Local] = [M]\nEVALUATE ROW(\"T\", T[Local])",
        "table:T",
        "O'Brien",
    )
    .unwrap();
    let out = &p.changed["m.tmdl"];
    for prefix in [
        "ref table ",
        "tablePermission ",
        "perspectiveTable ",
        "defaultHierarchy: ",
        "defaultMeasure: ",
        "toColumn: ",
        "SUM(",
    ] {
        assert!(out.contains(&format!("{prefix}'O''Brien'")), "{out}");
    }
    assert_eq!(
        p.changed["q.dax"],
        "DEFINE MEASURE 'O''Brien'[Local] = [M]\nEVALUATE ROW(\"T\", 'O''Brien'[Local])"
    );
}

#[test]
fn dotted_calls_do_not_shift_variable_identity_or_edit_query_overrides() {
    let model =
        "function Twice = (n : SCALAR) => n*2\ntable T\n\tmeasure M = VAR v = Twice(2) RETURN v\n";
    let query = "DEFINE FUNCTION Twice = (x : SCALAR) => x\nEVALUATE {Twice(1)}";
    let p = rename(model, query, "function:Twice", "Lab.DoubleIt").unwrap();
    assert_eq!(
        p.changed["m.tmdl"],
        model
            .replace("function Twice", "function 'Lab.DoubleIt'")
            .replace("Twice(2)", "Lab.DoubleIt(2)")
    );
    assert!(!p.changed.contains_key("q.dax"));
}

#[test]
fn refuses_captures_even_when_both_versions_bind() {
    let model = "table T\n\tmeasure M = 1\ntable Other\n\tcolumn Cost\n\tmeasure X = [Cost]\n";
    let reason = rename(model, "", "[M]", "Cost").err().unwrap();
    assert!(reason.contains("binding"), "{reason}");
    let reason = rename(
        model,
        "DEFINE MEASURE T[Local] = 0\nEVALUATE {[M]}",
        "[M]",
        "Local",
    )
    .err()
    .unwrap();
    assert!(reason.contains("q.dax"), "{reason}");
    assert!(rename(MODEL, "", "T[Id]", "naMe").is_err());
    assert!(rename(MODEL, "", "Id", "new").is_err());
    assert!(rename(MODEL, "EVALUATE {[Missing]}", "T[Id]", "new").is_err());
    assert!(rename(MODEL, "", "relationship:R", "New").is_err());
    assert!(
        rename(
            MODEL,
            "EVALUATE {VAR Future = 1 RETURN Future}",
            "table:T",
            "Future"
        )
        .is_err()
    );
}

#[test]
fn refuses_an_unsafe_inherited_header_with_the_file_and_property() {
    let model = "table T\n\tcolumn C\ntable Output\n\tcolumn Copy\n\t\tsourceColumn: T[C]\n\tpartition Output = calculated\n\t\tsource = T\n";
    let reason = rename(model, "", "T[C]", "Input").err().unwrap();
    assert!(
        reason.contains("m.tmdl:") && reason.contains("sourceColumn"),
        "{reason}"
    );
}

#[test]
fn refuses_to_change_overrides_through_model_callers() {
    let model = "function Twice = (x : SCALAR) => x*2\ntable T\n\tmeasure M = Twice(1)\n\tmeasure N = [M]\n\tmeasure OuterM = [N]\n";
    for (selector, new, definition) in [
        ("[M]", "Other", "MEASURE T[M] = 7"),
        ("[M]", "Other", "MEASURE T[Other] = 7"),
        (
            "function:Twice",
            "Lab.Other",
            "FUNCTION Twice = (x : SCALAR) => x",
        ),
        (
            "function:Twice",
            "Lab.Other",
            "FUNCTION Lab.Other = (x : SCALAR) => x",
        ),
    ] {
        let query = format!("DEFINE {definition}\nEVALUATE {{[OuterM]}}");
        let reason = rename(model, &query, selector, new).err().unwrap();
        assert!(
            reason.contains("q.dax:")
                && (reason.contains("override") || reason.contains("collides")),
            "{reason}"
        );
    }
}

#[test]
fn preserves_local_producers_row_qualifiers_and_indented_trivia() {
    let model = "function Twice = (x : SCALAR) => x*2\ntable T\n\tmeasure M = 1\n\tmeasure N =\n\t\t\t[M]   \r\n\t\t\t+ SUMX(ROW(\"X[A]\", 2), X[A])\r\n";
    let query = "DEFINE VAR x = Twice(2) EVALUATE SELECTCOLUMNS({(x, 1)}, [Value1])";
    let p = rename(model, query, "function:Twice", "Lab.DoubleIt").unwrap();
    assert_eq!(p.changed["q.dax"], query.replace("Twice", "Lab.DoubleIt"));
    let p = rename(model, query, "[M]", "New").unwrap();
    assert_eq!(
        p.changed["m.tmdl"],
        model
            .replace("measure M", "measure 'New'")
            .replace("[M]", "[New]")
    );
}

#[test]
fn dotted_declarations_keep_their_prefix_and_use_their_own_table() {
    let model = "function A.B = () => 1\ntable T\n\tcolumn U.C\n\tmeasure U.V.M = B() + SUM(T[C])\ntable U\n\tcolumn C\n";
    let p = rename(model, "", "U[C]", "Other").unwrap();
    assert_eq!(
        p.changed["m.tmdl"],
        model.replace("column C", "column 'Other'")
    );
    let p = rename(model, "", "T[C]", "Other").unwrap();
    assert_eq!(
        p.changed["m.tmdl"],
        model
            .replace("U.C", "U.'Other'")
            .replace("T[C]", "T[Other]")
    );
    let p = rename(model, "", "function:B", "Lab.Other").unwrap();
    assert_eq!(
        p.changed["m.tmdl"],
        model
            .replace("A.B", "A.'Lab.Other'")
            .replace("B()", "Lab.Other()")
    );
}

#[test]
fn follows_generated_names_in_partial_declarations_and_ignores_missing_refs() {
    let model = "ref table Missing\ntable ''\n\tcolumn Column\n\tcolumn ''\n\tmeasure '' = SUM('Table'[Column 1])\n";
    let tmdl = [
        ("m".into(), model.into()),
        ("p".into(), "table ''\n\tcolumn ''\n\t\tisHidden\n".into()),
    ];
    let p = plan(&tmdl, &[], "'Table'[Column 1]", "Code").unwrap();
    assert_eq!(
        p.changed["m"],
        model
            .replace("column ''", "column 'Code'")
            .replace("[Column 1]", "[Code]")
    );
    assert_eq!(p.changed["p"], "table ''\n\tcolumn 'Code'\n\t\tisHidden\n");
    assert!(rename(model, "", "table:Table", "Missing").is_err());
    let p = rename(model, "", "table:Table", "Other").unwrap();
    assert!(p.changed["m.tmdl"].contains("SUM('Other'[Column 1])"));
    let p = rename(model, "", "[Measure]", "Total").unwrap();
    assert!(p.changed["m.tmdl"].contains("measure 'Total'"));
}

#[test]
fn refuses_unqualified_and_literal_bracket_inherited_headers() {
    for (table, column, header) in [
        ("T", "C", "[C]"),
        ("T", "C]", "T[C]]"),
        ("T[1", "C", "T[1[C]"),
    ] {
        let model = format!(
            "table '{table}'\n\tcolumn '{column}'\ntable Output\n\tcolumn Copy\n\t\tsourceColumn: {header}\n\tpartition Output = calculated\n\t\tsource = '{table}'\n"
        );
        let reason = rename(
            &model,
            "",
            &format!("'{table}'[{}]", column.replace(']', "]]")),
            "Other",
        )
        .err()
        .unwrap();
        assert!(reason.contains("sourceColumn"), "{reason}");
    }
}

#[test]
fn resolves_escaped_origins_but_not_metadata_keywords() {
    let model = "table 'O''Brien'\n\tcolumn C\ntable T\n\tcolumn Copy\n\t\tcolumnOrigin: \"'O''Brien'.C\"\n\tpartition T = calculated\n\t\tsource = 'O''Brien'\ncultureInfo fr-FR\n\tlinguisticMetadata =\n\t\t\t{\"Version\":\"1.0.0\",\"Language\":\"fr-FR\"}\n\t\tcontentType: json\n";
    let p = rename(model, "", "table:O'Brien", "D'Angelo").unwrap();
    assert_eq!(p.changed["m.tmdl"], model.replace("O''Brien", "D''Angelo"));
    assert!(rename(model, "", "table:T", "Other").is_ok());
    let model = model.replace("fr-FR\"", r#"\u0054""#);
    assert!(
        rename(&model, "", "table:T", "Other")
            .err()
            .unwrap()
            .contains("linguisticMetadata")
    );
}
