use dax_model::{Expression, Severity, load_tmdl};

#[test]
fn numeric_tom_enums_match_their_named_settings() {
    let input = "\
model Model
\tvalueFilterBehavior: 1
\tselectionExpressionBehavior: 2
\tdefaultDataView: 3
table T
\tcolumn C
\t\tencodingHint: 1
\t\talignment: 4
\t\tsummarizeBy: 8
\tcolumn D = 1
\t\tencodingHint: 2
\t\texpressionContext: 2
\t\talternateOf
\t\t\tbaseColumn: T.C
\t\t\tsummarization: 1
\thierarchy H
\t\thideMembers: 1
";
    let load = load_tmdl([("model", input)]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let fields = load.model.preview.unwrap().fields;
    assert_eq!(fields["model"]["valueFilterBehavior"], "independent");
    assert_eq!(fields["model"]["selectionExpressionBehavior"], "nonvisual");
    assert_eq!(fields["column|T|D"]["expressionContext"], "usercontext");
    assert_eq!(fields["column|T|D"]["summarization"], "sum");
}

#[test]
fn preview_references_use_the_declared_spelling_across_files() {
    let settings = "\
model Model
\tdefaultMeasure: t.total
table T
\tcolumn C
\t\tvariation V
\t\t\trelationship: r
\t\t\tdefaultHierarchy: dates.'date hierarchy'
\t\t\tdefaultColumn: dates.day
\t\trelatedColumnDetails
\t\t\tgroupByColumn: t.id
\t\talternateOf
\t\t\tbaseTable: dates
\t\t\tbaseColumn: dates.day
\tcalendar Fiscal
\t\tcalendarColumnGroup = date
\t\t\tprimaryColumn: t.c
\t\t\tassociatedColumn: id
";
    let declarations = "\
table T
\tmeasure Total = 1
\tcolumn ID
table Dates
\tcolumn Day
\thierarchy 'Date Hierarchy'
\t\tlevel Day
\t\t\tcolumn: Day
relationship R
\tfromColumn: T.C
\ttoColumn: Dates.Day
";
    let load = load_tmdl([("settings", settings), ("targets", declarations)]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let fields = load.model.preview.unwrap().fields;
    assert_eq!(fields["model"]["defaultMeasure"], "T|Total");
    let variation = &fields["variation|T|C|V"];
    assert_eq!(variation["relationship"], "R");
    assert_eq!(variation["defaultHierarchy"], "Dates|Date Hierarchy");
    assert_eq!(variation["defaultColumn"], "Dates|Day");
    let column = &fields["column|T|C"];
    assert_eq!(column["baseTable"], "Dates");
    assert_eq!(column["baseColumn"], "Dates|Day");
    assert_eq!(column["groupByColumns"], r#"["ID"]"#);
    assert_eq!(
        fields["calendar|T|Fiscal"]["calendarColumnGroup.date"],
        r#""C"["ID"]"#
    );
}

#[test]
fn relationship_endpoints_do_not_alias_across_separators() {
    let facts = |from: &str| {
        let input = format!(
            "table A\n\tcolumn 'B|C'\ntable 'A|B'\n\tcolumn C\ntable D\n\tcolumn Id\nrelationship r\n\tfromColumn: {from}\n\ttoColumn: D.Id\n"
        );
        let load = load_tmdl([("tables", input.as_str())]);
        assert!(!load.has_errors(), "{:?}", load.diagnostics);
        dax_model::facts::extract(&load.model).unwrap()
    };
    assert_ne!(facts("A.'B|C'"), facts("'A|B'.C"));
}

#[test]
fn unclosed_quoted_references_do_not_bind() {
    let input = "table T\n\tcolumn C\n\tcolumn D\n\t\tsortByColumn: 'C\nrelationship r\n\tfromColumn: T.'C\n\ttoColumn: T.C\n";
    let load = load_tmdl([("tables", input)]);
    assert!(load.has_errors());
    assert!(load.model.tables[0].columns[1].sort_by_column.is_none());
    assert!(load.model.relationships[0].from.is_none());
    assert!(load.model.relationships[0].to.is_some());
}

#[test]
fn generated_names_are_referenceable_and_must_be_unique() {
    let input = "table ''\n\tcolumn ''\n\tcolumn D\n\t\tsortByColumn: Column\ntable Other\n\tcolumn ID\nrelationship r\n\tfromColumn: Table.Column\n\ttoColumn: Other.ID\n";
    let load = load_tmdl([
        ("tables", input),
        ("partial", "table ''\n\tcolumn ''\n\t\tisHidden\n"),
    ]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    assert!(load.model.tables[0].columns[0].is_hidden);
    assert_eq!(
        load.model.tables[0].columns[1].sort_by_column.as_deref(),
        Some("Column")
    );
    assert_eq!(
        load.model.relationships[0].from.as_ref().unwrap().table,
        "Table"
    );
    let duplicate = load_tmdl([("tables", "table T\n\tcolumn ''\n\tcolumn Column\n")]);
    assert!(duplicate.has_errors());
}

#[test]
fn tom_database_identity_and_language_are_not_model_properties() {
    let load = load_tmdl([(
        "database.tmdl",
        "database Lab\n\tid: lab-id\n\tlanguage: 1033\n",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    assert_eq!(load.model.name, "Model");
    assert_eq!(load.model.culture, None);
}

#[test]
fn calculated_table_column_accepts_tom_origin_metadata() {
    let input = "\
table Quarry
\tcolumn 'Pebble code'
\t\tdataType: int64
table Clones
\tcolumn Pebble
\t\tisNameInferred
\t\tsourceColumn: [Pebble code]
\t\tcolumnOrigin: Quarry.'Pebble code'
\tpartition Clones = calculated
\t\tsource = Quarry
";
    let load = load_tmdl([("tables", input)]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let column = &load.model.tables[1].columns[0];
    assert_eq!(column.source_column.as_deref(), Some("[Pebble code]"));
}

#[test]
fn partial_declarations_keep_the_expression_file_and_original_bytes() {
    let first = "table T\n\tmeasure 'Net Sales'\n\t\tisHidden\n";
    let second = "\u{feff}table T\r\n\tmeasure 'Net Sales' =\r\n\t\t\t1 +\r\n\t\t\t  [売上]\r\n";
    let load = load_tmdl([("table", first), ("measures", second)]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let m = &load.model.tables[0].measures[0];
    assert!(m.is_hidden);
    let name = m.source.as_ref().unwrap();
    assert_eq!(&*name.file, "table");
    assert_eq!(&first[name.bytes.clone()], "'Net Sales'");
    let body = m.expression.as_ref().unwrap();
    assert_eq!(body.text(), "1 +\n  [売上]");
    assert_eq!(body.file_offset(6), second.find('['));
    let at = body.file_span(6..body.text().len()).unwrap();
    assert_eq!(&*at.file, "measures");
    assert_eq!(&second[at.bytes], "[売上]");
    assert_eq!(&second[body.file_span(3..4).unwrap().bytes], "\r\n");
    assert!(Expression::from("1").file_span(0..1).is_none());
}

#[test]
fn quoted_expression_property_maps_doubled_quotes() {
    let input = "table T\n\tmeasure X\n\t\texpression: \"\"\"x\"\" & 1\"\n";
    let load = load_tmdl([("f", input)]);
    let body = load.model.tables[0].measures[0]
        .expression
        .as_ref()
        .unwrap();
    assert_eq!(&input[body.file_span(0..3).unwrap().bytes], "\"\"x\"\"");
    assert_eq!(&input[body.file_span(6..7).unwrap().bytes], "1");
}

#[test]
fn reports_independent_errors_and_keeps_first_values_and_later_objects() {
    let input = "\
table T
\tmeasure : 2
\tmeasure A = 1
\t\tformatString: 0
\t\tFORMATSTRING: 00
\t\tisHidden: maybe
\tmeasure A = 3
\tmeasure B = 4
\t\tunknown: 5
\t\tformatString a
\tmeasure C = 6
";
    let load = load_tmdl([("broken", input), ("later", "table U\n\tcolumn Id\n")]);
    let errors: Vec<_> = load
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.severity, Severity::Error);
            assert_eq!(&*d.source.file, "broken");
            (d.code, &input[d.source.bytes.clone()])
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("missing-name", "measure"),
            ("duplicate-property", "FORMATSTRING"),
            ("invalid-value", "maybe"),
            ("duplicate-object", "A"),
            ("unknown-keyword", "unknown"),
            ("invalid-property", "a"),
        ]
    );
    let measures = &load.model.tables[0].measures;
    assert_eq!(
        measures.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        ["A", "B", "C"]
    );
    assert_eq!(measures[0].expression.as_ref().unwrap().text(), "1");
    assert_eq!(measures[0].format_string.as_deref(), Some("0"));
    assert_eq!(load.model.tables[1].columns[0].name, "Id");
}

#[test]
fn resolves_quoted_paths_after_loading_all_files_and_points_to_bad_endpoint() {
    let relationships = "relationship R\n\tfromColumn: 't.a'.'it''s'\n\ttoColumn: U.Missing\n";
    let tables = "table 'T.A'\n\tcolumn 'It''s'\ntable U\n\tcolumn Id\n";
    let load = load_tmdl([("relationships", relationships), ("tables", tables)]);
    assert_eq!(load.diagnostics.len(), 1);
    let error = &load.diagnostics[0];
    assert_eq!(error.code, "invalid-relationship-target");
    assert_eq!(&*error.source.file, "relationships");
    assert_eq!(&relationships[error.source.bytes.clone()], "U.Missing");
    let r = &load.model.relationships[0];
    let from = r.from.as_ref().unwrap();
    assert_eq!(from.table, "T.A");
    assert_eq!(from.column, "It's");
    assert!(r.to.is_none());
}

#[test]
fn compatibility_check_is_independent_of_file_order() {
    let input = "table T\n\tcolumn C\n\t\tdataType: string\n\t\tstringIndexingBehavior: full\n";
    for (level, rejected) in [(1706, true), (1707, false)] {
        let db = format!("database DB\n\tcompatibilityLevel: {level}\n");
        let load = load_tmdl([("columns", input), ("database", &db)]);
        assert_eq!(load.has_errors(), rejected);
        if rejected {
            assert_eq!(load.diagnostics[0].code, "compatibility-level");
            assert_eq!(&*load.diagnostics[0].source.file, "columns");
        }
    }
}
