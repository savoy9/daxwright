//! Name binding for a caller denied access to the model definition.

use crate::LiveModel;
use dax_model::{CalculationGroup, Column, DataType, Measure, Model, Table};
use std::collections::HashMap;
use xmla_rs::{Connection, DiscoverRequest, Value};

pub(super) const DENIED: &str = "TMSCHEMA_MODEL";
pub(super) const NOTE: &str =
    "INFO.VIEW omits measure expressions and other model definitions without Write permission.";
pub(super) const EDITS: &str = "Previewing edits and verifying dependents requires Write permission to read measure expressions and other model definitions.";

// Do not retry transport errors, lost sessions or mixed failures as a reader.
pub(super) fn denied(codes: impl IntoIterator<Item = Option<u32>>) -> bool {
    let mut codes = codes.into_iter();
    const ADMIN_REQUIRED: Option<u32> = Some(0xc118_0076);
    codes.next() == Some(ADMIN_REQUIRED) && codes.all(|c| c == ADMIN_REQUIRED)
}

// LAST_DATA_UPDATE and DBSCHEMA_CATALOGS.DATE_MODIFIED also change on refresh.
pub(super) fn stamp(c: &mut Connection) -> Result<Value, String> {
    let cubes = c
        .discover(&DiscoverRequest::new("MDSCHEMA_CUBES").restrict("CUBE_SOURCE", "1"))
        .map_err(|e| crate::failure("Read visible schema version", e))?;
    schema_time(
        &cubes.rows,
        cubes.column_index("LAST_SCHEMA_UPDATE"),
        cubes.column_index("BASE_CUBE_NAME"),
    )
}

fn schema_time(
    rows: &[Vec<Value>],
    column: Option<usize>,
    base: Option<usize>,
) -> Result<Value, String> {
    let missing = "Cannot verify the model schema: expected one base cube with MDSCHEMA_CUBES.LAST_SCHEMA_UPDATE.";
    // Perspectives have the same CUBE_SOURCE but name their base cube.
    let base = base.ok_or(missing)?;
    let mut cubes = rows
        .iter()
        .filter(|row| row.get(base) == Some(&Value::Blank));
    let (Some(row), None) = (cubes.next(), cubes.next()) else {
        return Err(missing.into());
    };
    match row.get(column.ok_or(missing)?) {
        Some(v @ Value::DateTime(_)) => Ok(v.clone()),
        _ => Err(missing.into()),
    }
}

// One metadata request. Do not request bodies, source text, IDs or data rows.
const NAMES: &str = r#"EVALUATE SELECTCOLUMNS(INFO.VIEW.TABLES(), "T", [Name], "G", [CalculationGroupPrecedence])
EVALUATE SELECTCOLUMNS(FILTER(INFO.VIEW.COLUMNS(), [Type] <> "RowNumber"), "T", [Table], "C", [Name], "D", [DataType])
EVALUATE SELECTCOLUMNS(INFO.VIEW.MEASURES(), "T", [Table], "M", [Name])"#;

pub(super) fn load(c: &mut Connection) -> Result<LiveModel, String> {
    decode(&query(c, NAMES)?)
}

pub(super) fn query(c: &mut Connection, dax: &str) -> Result<xmla_rs::QueryResult, String> {
    let result = c.query(dax).map_err(|e| {
        crate::failure(
            "Read visible names with INFO.VIEW (requires Read and Build)",
            e,
        )
    })?;
    if !result.warnings.is_empty() {
        return Err("Engine warning while reading INFO.VIEW metadata.".into());
    }
    Ok(result)
}

pub(super) fn data_type(kind: &str) -> Option<DataType> {
    match kind.to_ascii_lowercase().as_str() {
        "text" | "string" => Some(DataType::String),
        "integer" | "int64" => Some(DataType::Int64),
        "number" | "double" => Some(DataType::Double),
        "currency" | "decimal" => Some(DataType::Decimal),
        "date" | "datetime" | "date/time" => Some(DataType::DateTime),
        "true/false" | "boolean" => Some(DataType::Boolean),
        "binary" => Some(DataType::Binary),
        "variant" => Some(DataType::Variant),
        _ => None,
    }
}

fn decode(result: &xmla_rs::QueryResult) -> Result<LiveModel, String> {
    let [tables, columns, measures] = result.rowsets.as_slice() else {
        return Err("Incomplete INFO.VIEW result.".into());
    };
    let mut model = Model::default();
    let mut index = HashMap::new();
    let invalid = "Invalid or inconsistent INFO.VIEW metadata.";
    for row in &tables.rows {
        let [Value::Text(name), group] = row.as_slice() else {
            return Err(invalid.into());
        };
        if name.is_empty() || index.insert(name, model.tables.len()).is_some() {
            return Err(invalid.into());
        }
        let calculation_group = match group {
            Value::Blank => None,
            Value::Integer(n) => Some(CalculationGroup {
                precedence: (*n).try_into().map_err(|_| invalid)?,
                ..Default::default()
            }),
            _ => return Err(invalid.into()),
        };
        model.tables.push(Table {
            name: name.clone(),
            calculation_group,
            ..Default::default()
        });
    }
    for (set, column) in [(columns, true), (measures, false)] {
        for row in &set.rows {
            let [Value::Text(table), Value::Text(name), rest @ ..] = row.as_slice() else {
                return Err(invalid.into());
            };
            let parent = &mut model.tables[*index.get(table).ok_or(invalid)?];
            if name.is_empty() {
                return Err(invalid.into());
            }
            if column {
                let [Value::Text(kind)] = rest else {
                    return Err(invalid.into());
                };
                parent.columns.push(Column {
                    name: name.clone(),
                    data_type: data_type(kind),
                    ..Default::default()
                });
            } else if rest.is_empty() {
                parent.measures.push(Measure {
                    name: name.clone(),
                    ..Default::default()
                });
            } else {
                return Err(invalid.into());
            }
        }
    }
    Ok(LiveModel {
        model,
        unavailable: vec![DENIED],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmla_rs::{QueryResult, Rowset, Value::*};

    // Projected from the synthetic Reader session. Fee and its dependent
    // measure were absent; the ordinary hidden Ordinal column was present.
    fn recording() -> QueryResult {
        let mut result = QueryResult::default();
        for rows in [
            vec![
                vec![Text("Dispatch".into()), Blank],
                vec![Text("Dates".into()), Blank],
                vec![Text("Scale".into()), Integer(5)],
            ],
            [
                ("Dispatch", "Depot", "Text"),
                ("Dispatch", "Sku", "Text"),
                ("Dispatch", "Units", "Integer"),
                ("Dispatch", "Rate", "Currency"),
                ("Dates", "Day", "Date"),
                ("Dates", "Number", "Integer"),
                ("Dates", "Day label", "Text"),
                ("Scale", "Scale", "Text"),
                ("Scale", "Ordinal", "Integer"),
            ]
            .map(|(t, c, d)| vec![Text(t.into()), Text(c.into()), Text(d.into())])
            .into(),
            vec![
                vec![Text("Dispatch".into()), Text("Total Units".into())],
                vec![Text("Dates".into()), Text("Days".into())],
            ],
        ] {
            result.rowsets.push(Rowset {
                rows,
                ..Default::default()
            });
        }
        result
    }

    #[test]
    fn only_the_recorded_admin_denial_allows_visible_binding() {
        let code = Some(0xc118_0076);
        assert!(denied([code]));
        assert!(!denied([]));
        assert!(!denied([code, None]));
        assert!(!denied([Some(0xc142_0029)]));
        let mut result = recording();
        let live = decode(&result).unwrap();
        assert!(live.visible_only());
        let dispatch = &live.model.tables[0];
        assert_eq!(dispatch.measures.len(), 1);
        assert_eq!(dispatch.measures[0].name, "Total Units");
        assert_eq!(dispatch.columns[2].data_type, Some(DataType::Int64));
        assert_eq!(dispatch.columns[3].data_type, Some(DataType::Decimal));
        assert_eq!(
            live.model.tables[1].columns[0].data_type,
            Some(DataType::DateTime)
        );
        assert!(dispatch.measures[0].expression.is_none());
        assert!(!dispatch.columns.iter().any(|c| c.name == "Fee"));
        assert_eq!(
            live.model.tables[2]
                .calculation_group
                .as_ref()
                .unwrap()
                .precedence,
            5
        );
        let edited = dax_model::load_tmdl([(
            "Dispatch.tmdl",
            "table Dispatch\n\tmeasure 'Total Units' = 1\n",
        )]);
        assert!(
            matches!(crate::Edits::between(&live, &edited), Err(reason) if reason.contains("dependents") && reason.contains("Write"))
        );
        result.rowsets[0].rows.remove(0);
        assert!(decode(&result).is_err());
        result.rowsets.pop();
        assert!(decode(&result).is_err());
    }

    #[test]
    fn only_a_unique_schema_timestamp_counts_not_a_data_load() {
        let date = |s: &str| DateTime(s.parse().unwrap());
        let mut rows = vec![vec![
            date("2025-01-01T01:00:03"),
            date("2025-01-01T01:00:00"),
            Blank,
        ]];
        let read = |rows: &[Vec<Value>]| schema_time(rows, Some(1), Some(2));
        let before = read(&rows).unwrap();
        rows[0][0] = date("2025-01-01T01:20:00");
        assert_eq!(read(&rows).unwrap(), before);
        rows[0][1] = date("2025-01-01T01:20:02");
        assert_ne!(read(&rows).unwrap(), before);
        rows.push(rows[0].clone());
        assert!(read(&rows).is_err());
        rows.pop();
        rows.insert(
            0,
            vec![Blank, date("2024-01-01T01:00:00"), Text("Model".into())],
        );
        assert_eq!(read(&rows).unwrap(), rows[1][1]);
        assert!(read(&rows[..1]).is_err());
        rows.remove(0);
        rows[0][1] = Blank;
        assert!(read(&rows).is_err());
    }
}
