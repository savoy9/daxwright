use super::*;
use crate::rows;
use Value::{Blank, Boolean, Integer, Text};

struct Replay;

impl Supplemental for Replay {
    fn sets(&mut self, p: &mut Preview, tables: &BTreeMap<Id, &str>) -> Result<()> {
        let fields = ["IsDynamic", "TableID", "Expression", "Name"];
        sets(
            p,
            tables,
            |name| fields.iter().position(|&f| f == name),
            &[vec![
                Boolean(true),
                Integer(9),
                Text("{1}".into()),
                Text("S".into()),
            ]],
        )
    }

    fn variations(&mut self) -> Result<Vec<Variation>> {
        Ok(vec![Variation {
            column_id: 30,
            name: "V".into(),
            is_default: Some(true),
            relationship_id: Some(48),
            default_hierarchy_id: Some(76),
            default_column_id: Some(17),
        }])
    }

    fn details(&mut self) -> Result<Vec<RelatedColumnDetails>> {
        Ok(vec![RelatedColumnDetails {
            id: 6,
            column_id: 30,
        }])
    }

    fn groups(&mut self) -> Result<Vec<GroupByColumn>> {
        Ok(vec![GroupByColumn {
            related_column_details_id: 6,
            grouping_column_id: 23,
        }])
    }

    fn alternates(&mut self) -> Result<Vec<AlternateOf>> {
        Ok(vec![AlternateOf {
            id: 98,
            column_id: 30,
            base_column_id: Some(17),
            base_table_id: Some(5),
            summarization: Some(1),
        }])
    }

    fn calendar_groups(&mut self) -> Result<Vec<CalendarColumnGroup>> {
        Ok(vec![CalendarColumnGroup {
            id: 77,
            calendar_id: 16,
            time_unit: Some(16),
        }])
    }

    fn references(&mut self) -> Result<Vec<CalendarColumnReference>> {
        Ok([(23, false), (30, true)]
            .map(|(column_id, primary)| CalendarColumnReference {
                calendar_column_group_id: 77,
                column_id,
                is_primary_column: Some(primary),
            })
            .into())
    }
}

fn binding() -> Rows {
    let table = |id, name: &str| rows::Table {
        id,
        name: name.into(),
        show_as_variations_only: Some(false),
        ..Default::default()
    };
    let column = |id, table_id, name: &str| rows::Column {
        id,
        table_id,
        explicit_name: Some(name.into()),
        type_: Some(1),
        is_nullable: Some(true),
        is_unique: Some(false),
        ..Default::default()
    };
    Rows {
        models: vec![rows::Model {
            default_measure_id: Some(83),
            disable_auto_exists: Some(-1),
            value_filter_behavior: Some(1),
            ..Default::default()
        }],
        tables: vec![table(5, "Dates"), table(9, "T")],
        columns: vec![
            column(17, 5, "Day"),
            rows::Column {
                type_: Some(2),
                ..column(23, 9, "ID")
            },
            rows::Column {
                alternate_of_id: Some(98),
                related_column_details_id: Some(6),
                ..column(30, 9, "C")
            },
        ],
        measures: vec![rows::Measure {
            id: 83,
            table_id: 9,
            name: "Total".into(),
            ..Default::default()
        }],
        relationships: vec![rows::Relationship {
            id: 48,
            name: Some("R".into()),
            rely_on_referential_integrity: Some(true),
            ..Default::default()
        }],
        hierarchies: vec![rows::Hierarchy {
            id: 76,
            table_id: 5,
            name: "H".into(),
            ..Default::default()
        }],
        calendars: vec![rows::Calendar {
            id: 16,
            table_id: 9,
            name: "Fiscal".into(),
        }],
        ..Default::default()
    }
}

fn capture(extra: &mut Extra, name: &str, fields: &[&str], rows: &[Vec<Value>]) -> Result<()> {
    extra.capture_fields(name, |key| fields.iter().position(|&f| f == key), rows)
}

#[test]
fn unsigned_discover_ids_join_to_columns_and_calculated_sets() {
    let id = Value::Decimal(u64::MAX.into());
    let mut extra = Extra::new(1705);
    capture(
        &mut extra,
        tm::Column::ROWSET,
        &[
            "ID",
            "ExpressionContext",
            "AlternateOfID",
            "RelatedColumnDetailsID",
        ],
        &[vec![id.clone(), Integer(2), Blank, Blank]],
    )
    .unwrap();
    assert_eq!(extra.contexts[&u64::MAX], Some(2));
    let fields = ["TableID", "Name", "Expression", "IsDynamic"];
    let mut preview = Preview::default();
    sets(
        &mut preview,
        &BTreeMap::from([(u64::MAX, "T")]),
        |name| fields.iter().position(|&f| f == name),
        &[vec![
            id,
            Text("S".into()),
            Text("{1}".into()),
            Boolean(true),
        ]],
    )
    .unwrap();
    let mut expected = Preview::default();
    expected.calculated_set("T", "S", "{1}", true);
    assert_eq!(preview.fields, expected.fields);
}

#[test]
fn supplemental_ids_resolve_to_the_same_settings_as_tmdl() {
    let load = dax_model::load_tmdl([(
        "model.tmdl",
        "\
model Model
\tdefaultMeasure: t.total
\tvalueFilterBehavior: independent
\tselectionExpressionBehavior: nonvisual
table T
\tset S = {1}
\t\tisDynamic
\tmeasure Total = 1
\tcolumn ID = 1
\t\texpressionContext: userContext
\tcolumn C
\t\tvariation V
\t\t\tisDefault
\t\t\trelationship: r
\t\t\tdefaultHierarchy: dates.h
\t\t\tdefaultColumn: dates.day
\t\trelatedColumnDetails
\t\t\tgroupByColumn: id
\t\talternateOf
\t\t\tbaseTable: dates
\t\t\tbaseColumn: dates.day
\t\t\tsummarization: sum
\tcalendar Fiscal
\t\tcalendarColumnGroup = date
\t\t\tprimaryColumn: c
\t\t\tassociatedColumn: id
table Dates
\tcolumn Day
\thierarchy H
\t\tlevel Day
\t\t\tcolumn: Day
relationship R
\tfromColumn: T.C
\ttoColumn: Dates.Day
\trelyOnReferentialIntegrity
",
    )]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let expected = load.model.preview.unwrap();
    let mut extra = Extra::new(1705);
    capture(
        &mut extra,
        tm::Model::ROWSET,
        &[
            "DefaultMeasureID",
            "SelectionExpressionBehavior",
            "Collation",
        ],
        &[vec![Integer(83), Integer(2), Blank]],
    )
    .unwrap();
    capture(
        &mut extra,
        tm::Column::ROWSET,
        &[
            "ExpressionContext",
            "ID",
            "AlternateOfID",
            "RelatedColumnDetailsID",
        ],
        &[
            vec![Blank, Integer(30), Integer(98), Integer(6)],
            vec![Integer(2), Integer(23), Blank, Blank],
        ],
    )
    .unwrap();
    let actual = extra.resolve(&binding(), &mut Replay).unwrap();
    assert!(actual.unreadable.is_empty(), "{actual:?}");
    assert_eq!(actual.fields, expected.fields);
}

#[test]
fn missing_or_cross_table_references_are_not_silently_dropped() {
    let mut rows = binding();
    rows.columns[1].table_id = 5;
    let error = Extra::new(1600).resolve(&rows, &mut Replay).unwrap_err();
    assert!(error.contains("column|T|C.column"), "{error}");
    rows.hierarchies.clear();
    let error = Extra::new(1600).resolve(&rows, &mut Replay).unwrap_err();
    assert!(error.contains("defaultHierarchy"), "{error}");
}

#[test]
fn missing_supplemental_columns_are_required_only_when_applicable() {
    for (name, level, fields, missing) in [
        (
            tm::Model::ROWSET,
            1400,
            &["Collation"][..],
            "defaultMeasure",
        ),
        (tm::Column::ROWSET, 1400, &[][..], "RelatedColumnDetailsID"),
        (
            tm::Column::ROWSET,
            1460,
            &["RelatedColumnDetailsID"][..],
            "AlternateOfID",
        ),
        (
            tm::Model::ROWSET,
            1609,
            &["Collation", "DefaultMeasureID"][..],
            "selectionExpressionBehavior",
        ),
    ] {
        let read = |level| {
            capture(
                &mut Extra::new(level),
                name,
                fields,
                &[vec![Blank; fields.len()]],
            )
        };
        read(level - 1).unwrap();
        let error = read(level).unwrap_err();
        assert!(error.contains(missing), "{error}");
    }
    let mut rows = binding();
    rows.models[0].disable_auto_exists = None;
    rows.models[0].value_filter_behavior = None;
    let read = |level| Extra::new(level).resolve(&rows, &mut Replay);
    assert!(read(1565).unwrap().unreadable.is_empty());
    assert_eq!(read(1566).unwrap().unreadable, ["model.disableAutoExists"]);
    read(1605).unwrap();
    assert!(read(1606).unwrap_err().contains("valueFilterBehavior"));
    let rows = binding();
    let read = |level| Extra::new(level).resolve(&rows, &mut Replay).unwrap();
    assert!(read(1704).unreadable.is_empty());
    assert_eq!(read(1705).unreadable, ["column|T|ID.expressionContext"]);
}
