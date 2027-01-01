//! The complete, names-only JSON projection emitted by dax-interact schema import.
use crate::visible;
use dax_model::{CalculationGroup, Model};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use xmla_rs::{Connection, Value};

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Schema {
    tables: Vec<Table>,
    columns: Vec<Column>,
    relationships: Vec<Relationship>,
    measures: Vec<Measure>,
    case_sensitive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    collation: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Table {
    name: String,
    is_hidden: bool,
    is_calculation_group: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Column {
    table: String,
    name: String,
    data_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort_by_column: Option<String>,
    is_key: bool,
    is_hidden: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Measure {
    table: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_type: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Relationship {
    from_table: String,
    from_column: String,
    to_table: String,
    to_column: String,
    from_cardinality: String,
    to_cardinality: String,
    cross_filter_behavior: String,
    is_active: bool,
}

impl Schema {
    pub fn canonicalize(&mut self) {
        self.tables.sort_unstable();
        self.columns.sort_unstable();
        self.measures.sort_unstable();
        self.relationships.sort_unstable();
        // Match the spellings emitted by dax-interact's INFO.VIEW importer.
        for kind in self.columns.iter_mut().map(|c| &mut c.data_type).chain(
            self.measures
                .iter_mut()
                .filter_map(|m| m.data_type.as_mut()),
        ) {
            match kind.to_ascii_lowercase().as_str() {
                "integer" => *kind = "int64".into(),
                "text" => *kind = "string".into(),
                "true/false" => *kind = "boolean".into(),
                _ => {}
            }
        }
    }

    /// Validate even the fields the query binder doesn't consume. A broken
    /// edge or sort reference can mean the snapshot is missing whole columns.
    pub fn model(&self) -> Result<Model, String> {
        if self.tables.is_empty() || self.columns.is_empty() {
            return Err("Expected nonempty tables and columns.".into());
        }
        if let Some(collation) = &self.collation
            && (collation.trim().is_empty()
                || collation
                    .split('_')
                    .any(|s| s.eq_ignore_ascii_case(if self.case_sensitive { "CI" } else { "CS" })))
        {
            return Err("Invalid collation or conflict with caseSensitive.".into());
        }
        // caseSensitive describes values, not DAX identifiers.
        let mut model = Model::default();
        let mut tables = HashMap::new();
        for t in &self.tables {
            if t.name.trim().is_empty()
                || tables
                    .insert(t.name.to_lowercase(), model.tables.len())
                    .is_some()
            {
                return Err("Empty or duplicate table name.".into());
            }
            model.tables.push(dax_model::Table {
                name: t.name.clone(),
                is_hidden: t.is_hidden,
                calculation_group: t.is_calculation_group.then(CalculationGroup::default),
                ..Default::default()
            });
        }
        let table = |name: &str| {
            tables
                .get(&name.to_lowercase())
                .copied()
                .ok_or("Missing table.")
        };
        let mut columns = HashSet::new();
        for c in &self.columns {
            let i = table(&c.table)?;
            if c.name.trim().is_empty() || !columns.insert((i, c.name.to_lowercase())) {
                return Err("Empty or duplicate column name.".into());
            }
            model.tables[i].columns.push(dax_model::Column {
                name: c.name.clone(),
                data_type: Some(
                    visible::data_type(&c.data_type).ok_or("Invalid column dataType.")?,
                ),
                is_hidden: c.is_hidden,
                is_key: c.is_key,
                sort_by_column: c.sort_by_column.clone(),
                ..Default::default()
            });
        }
        let column = |t: &str, c: &str| {
            columns
                .get(&(table(t)?, c.to_lowercase()))
                .ok_or("Missing column.")
        };
        let mut sorts = HashMap::new();
        for c in &self.columns {
            if let Some(sort) = &c.sort_by_column {
                sorts.insert(column(&c.table, &c.name)?, column(&c.table, sort)?);
            }
        }
        let mut path = HashSet::new();
        for mut current in &columns {
            path.clear();
            while let Some(next) = sorts.remove(current) {
                path.insert(current);
                if path.contains(next) {
                    return Err("Circular sortByColumn reference.".into());
                }
                current = next;
            }
        }
        let mut edges = HashSet::new();
        for r in &self.relationships {
            let from = column(&r.from_table, &r.from_column)?;
            let to = column(&r.to_table, &r.to_column)?;
            if from == to || !edges.insert((from, to)) {
                return Err("Invalid or duplicate relationship.".into());
            }
            for side in [&r.from_cardinality, &r.to_cardinality] {
                if !matches!(
                    side.to_ascii_lowercase().as_str(),
                    "many" | "one" | "*" | "1"
                ) {
                    return Err("Invalid relationship cardinality.".into());
                }
            }
            if !matches!(
                r.cross_filter_behavior.to_ascii_lowercase().as_str(),
                "onedirection" | "bothdirections" | "automatic" | "single" | "both"
            ) {
                return Err("Invalid relationship crossFilterBehavior.".into());
            }
        }
        let mut measures = HashSet::new();
        for m in &self.measures {
            let i = table(&m.table)?;
            let name = m.name.to_lowercase();
            if m.name.trim().is_empty()
                || !measures.insert(name.clone())
                || columns.contains(&(i, name))
            {
                return Err("Empty, duplicate or conflicting measure name.".into());
            }
            model.tables[i].measures.push(dax_model::Measure {
                name: m.name.clone(),
                data_type: m
                    .data_type
                    .as_deref()
                    .map(|s| visible::data_type(s).ok_or("Invalid measure dataType."))
                    .transpose()?,
                ..Default::default()
            });
        }
        Ok(model)
    }
}

// Explicit projection: even a writer must never fetch expressions, addresses or data.
const SCHEMA: &str = r#"EVALUATE SELECTCOLUMNS(INFO.VIEW.TABLES(), "T", [Name], "H", [IsHidden], "G", [CalculationGroupPrecedence])
EVALUATE SELECTCOLUMNS(FILTER(INFO.VIEW.COLUMNS(), [Type] <> "RowNumber"), "T", [Table], "C", [Name], "D", [DataType], "S", [SortByColumn], "K", [IsKey], "H", [IsHidden])
EVALUATE SELECTCOLUMNS(INFO.VIEW.MEASURES(), "T", [Table], "M", [Name], "D", [DataType])
EVALUATE SELECTCOLUMNS(INFO.VIEW.RELATIONSHIPS(), "F", [FromTable], "FC", [FromColumn], "T", [ToTable], "TC", [ToColumn], "A", [FromCardinality], "B", [ToCardinality], "D", [CrossFilteringBehavior], "I", [IsActive])"#;

pub(super) fn read(c: &mut Connection, case_sensitive: bool) -> Result<Schema, String> {
    decode(&visible::query(c, SCHEMA)?, case_sensitive)
}

fn decode(result: &xmla_rs::QueryResult, case_sensitive: bool) -> Result<Schema, String> {
    let [tables, columns, measures, relationships] = result.rowsets.as_slice() else {
        return Err("Incomplete INFO.VIEW schema.".into());
    };
    let mut schema = Schema {
        tables: Vec::new(),
        columns: Vec::new(),
        measures: Vec::new(),
        relationships: Vec::new(),
        case_sensitive,
        collation: None,
    };
    use Value::{Blank, Boolean, Integer, Text};
    for row in &tables.rows {
        let [Text(name), Boolean(hidden), group @ (Blank | Integer(_))] = row.as_slice() else {
            return Err("Invalid INFO.VIEW.TABLES row.".into());
        };
        schema.tables.push(Table {
            name: name.clone(),
            is_hidden: *hidden,
            is_calculation_group: *group != Blank,
        });
    }
    for row in &columns.rows {
        let [
            Text(table),
            Text(name),
            Text(kind),
            sort,
            Boolean(key),
            Boolean(hidden),
        ] = row.as_slice()
        else {
            return Err("Invalid INFO.VIEW.COLUMNS row.".into());
        };
        schema.columns.push(Column {
            table: table.clone(),
            name: name.clone(),
            data_type: kind.clone(),
            sort_by_column: match sort {
                Blank => None,
                Text(name) => Some(name.clone()),
                _ => return Err("Invalid SortByColumn.".into()),
            },
            is_key: *key,
            is_hidden: *hidden,
        });
    }
    for row in &measures.rows {
        let [Text(table), Text(name), kind] = row.as_slice() else {
            return Err("Invalid INFO.VIEW.MEASURES row.".into());
        };
        schema.measures.push(Measure {
            table: table.clone(),
            name: name.clone(),
            data_type: match kind {
                Blank => None,
                Text(kind) => Some(kind.clone()),
                _ => return Err("Invalid measure dataType.".into()),
            },
        });
    }
    for row in &relationships.rows {
        let [
            Text(ft),
            Text(fc),
            Text(tt),
            Text(tc),
            Text(from),
            Text(to),
            Text(direction),
            Boolean(active),
        ] = row.as_slice()
        else {
            return Err("Invalid INFO.VIEW.RELATIONSHIPS row.".into());
        };
        schema.relationships.push(Relationship {
            from_table: ft.clone(),
            from_column: fc.clone(),
            to_table: tt.clone(),
            to_column: tc.clone(),
            from_cardinality: from.clone(),
            to_cardinality: to.clone(),
            cross_filter_behavior: direction.clone(),
            is_active: *active,
        });
    }
    schema.canonicalize();
    schema.model()?;
    Ok(schema)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmla_rs::{QueryResult, Rowset, Value::*};

    #[test]
    fn visible_projection_matches_the_importer_regardless_of_row_order() {
        // The same synthetic projections passed through dax-interact schema import.
        let app = std::fs::read_to_string("../../fixtures/app/schema.json").unwrap();
        let text = |s: &str| Text(s.into());
        let mut result = QueryResult::default();
        for rows in [
            vec![
                vec![text("Parts"), Boolean(false), Blank],
                vec![text("Dispatch"), Boolean(false), Blank],
            ],
            vec![
                vec![
                    text("Parts"),
                    text("Sku"),
                    text("Integer"),
                    Blank,
                    Boolean(true),
                    Boolean(true),
                ],
                vec![
                    text("Parts"),
                    text("Part"),
                    text("Text"),
                    text("Sku"),
                    Boolean(false),
                    Boolean(false),
                ],
                vec![
                    text("Dispatch"),
                    text("Units"),
                    text("Integer"),
                    Blank,
                    Boolean(false),
                    Boolean(false),
                ],
                vec![
                    text("Dispatch"),
                    text("Sku"),
                    text("Integer"),
                    Blank,
                    Boolean(false),
                    Boolean(false),
                ],
                vec![
                    text("Dispatch"),
                    text("Fee"),
                    text("Number"),
                    Blank,
                    Boolean(false),
                    Boolean(false),
                ],
            ],
            vec![
                vec![text("Dispatch"), text("Total Units"), text("Integer")],
                vec![text("Dispatch"), text("Total Fee"), text("Number")],
            ],
            vec![vec![
                text("Dispatch"),
                text("Sku"),
                text("Parts"),
                text("Sku"),
                text("Many"),
                text("One"),
                text("OneDirection"),
                Boolean(true),
            ]],
        ] {
            result.rowsets.push(Rowset {
                rows,
                ..Default::default()
            });
        }
        let schema = decode(&result, false).unwrap();
        assert_eq!(serde_json::to_string_pretty(&schema).unwrap() + "\n", app);
        let mut imported: Schema = serde_json::from_str(&app).unwrap();
        imported.columns.reverse();
        imported.canonicalize();
        assert_eq!(schema, imported);
        assert_ne!(schema, decode(&result, true).unwrap());
        result.rowsets[3].rows[0][6] = text("Automatic");
        let automatic = decode(&result, false).unwrap();
        let saved: Schema =
            serde_json::from_str(&app.replace("OneDirection", "Automatic")).unwrap();
        saved.model().unwrap();
        assert_eq!(automatic, saved);
        result.rowsets[1].rows.remove(0);
        assert!(decode(&result, false).is_err());
        result.rowsets.pop();
        assert!(decode(&result, false).is_err());
    }
}
