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
    let query = "\u{feff}DEFINE MEASURE T[M] = 7\r\nEVALUATE { [M], [N] }";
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
