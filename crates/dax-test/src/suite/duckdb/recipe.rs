//! The closed, source-free recipe from helper/Recipe.cs. No TOM, M, or external sources.
use dax_model::{
    Cardinality, Column, ColumnRef, CrossFiltering, DataType, Load, Measure, Model, Relationship,
    SecurityFiltering, Table,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    name: String,
    seed: u32,
    tables: Vec<Input>,
    #[serde(default)]
    relationships: Vec<Link>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Input {
    name: String,
    rows: u32,
    columns: Vec<Field>,
    #[serde(default)]
    measures: Vec<Calculation>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Calculation {
    name: String,
    expression: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Link {
    from_table: String,
    from_column: String,
    to_table: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    min: Option<String>,
    count: Option<u32>,
    values: Option<Vec<String>>,
    blank_every: Option<u32>,
    hot_every: Option<u32>,
    #[serde(default)]
    set: Vec<Plant>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plant {
    row: u32,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    value: Option<String>,
}

fn column(name: &str, ty: DataType) -> Column {
    Column {
        name: name.into(),
        data_type: Some(ty),
        ..Default::default()
    }
}

impl Field {
    fn validate(&self, rows: u32) -> Result<DataType, String> {
        let invalid = || {
            format!(
                "Invalid recipe range, type or planted value for {}.",
                self.name
            )
        };
        let ty = match self.kind.as_str() {
            "string" if self.min.is_none() && self.count.is_none() => DataType::String,
            "integer" => DataType::Int64,
            "currency" => DataType::Decimal,
            "dateTime" => DataType::DateTime,
            _ => return Err(invalid()),
        };
        let check = |v: &str, n: u32| match ty {
            DataType::String => {
                !v.is_empty()
                    && !v.chars().any(char::is_control)
                    && v.encode_utf16().count() <= 32766
            }
            DataType::DateTime => {
                v.len() == 10
                    && v >= "1900-01-01"
                    && v.parse::<chrono::NaiveDate>().is_ok_and(|d| {
                        d.checked_add_days(chrono::Days::new(u64::from(n - 1)))
                            .is_some_and(|d| d.to_string().len() == 10)
                    })
            }
            _ => v
                .parse::<i64>()
                .is_ok_and(|i| i.unsigned_abs() <= 1_000_000_000_000),
        };
        let range = match (&self.values, self.count, &self.min) {
            (Some(values), None, None) if ty == DataType::String => {
                (1..=100_000_000).contains(&values.len()) && values.iter().all(|v| check(v, 1))
            }
            (None, Some(n @ 1..=100_000_000), Some(min)) => check(min, n),
            _ => false,
        };
        let mut seen = BTreeSet::new();
        if !range
            || self.blank_every == Some(0)
            || self.hot_every == Some(0)
            || self.set.iter().any(|p| {
                !(1..=rows).contains(&p.row)
                    || !seen.insert(p.row)
                    || p.value.as_ref().is_some_and(|v| !check(v, 1))
            })
        {
            return Err(invalid());
        }
        Ok(ty)
    }
}

impl Recipe {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(super::super::input_error)
    }

    pub fn schema(&self) -> Result<Load, String> {
        if !regex::Regex::new("^[a-z][a-z0-9_-]{0,47}$")
            .unwrap()
            .is_match(&self.name)
            || !(1..=32).contains(&self.tables.len())
        {
            return Err("Invalid recipe key or table count.".into());
        }
        let identifier = regex::Regex::new(r"^[\p{L}_][\p{L}\p{Nd}_ ]{0,99}$").unwrap();
        let unique = |seen: &mut BTreeSet<String>, name: &str| {
            if identifier.is_match(name) && !name.ends_with(' ') && seen.insert(name.to_lowercase())
            {
                Ok(())
            } else {
                Err(format!("Duplicate or invalid recipe identifier: {name}."))
            }
        };
        let mut model = Model {
            culture: Some("en-US".into()),
            ..Default::default()
        };
        let mut tables = BTreeSet::new();
        let mut measures = BTreeSet::new();
        for t in &self.tables {
            unique(&mut tables, &t.name)?;
            if !(1..=100_000_000).contains(&t.rows) || t.columns.len() > 64 {
                return Err("Recipe table size outside supported range.".into());
            }
            let mut names = BTreeSet::from(["rowid".into()]);
            let mut table = Table {
                name: t.name.clone(),
                columns: vec![column("RowId", DataType::Int64)],
                ..Default::default()
            };
            for field in &t.columns {
                unique(&mut names, &field.name)?;
                table
                    .columns
                    .push(column(&field.name, field.validate(t.rows)?));
            }
            for m in &t.measures {
                unique(&mut measures, &m.name)?;
                unique(&mut names, &m.name)?;
                if m.expression.trim().is_empty() {
                    return Err("Empty recipe measure.".into());
                }
                table.measures.push(Measure {
                    name: m.name.clone(),
                    expression: Some(m.expression.clone().into()),
                    ..Default::default()
                });
            }
            model.tables.push(table);
        }
        for (i, r) in self.relationships.iter().enumerate() {
            if !model.tables.iter().any(|t| t.name == r.to_table)
                || !model.tables.iter().any(|t| {
                    t.name == r.from_table
                        && t.columns.iter().any(|c| {
                            c.name == r.from_column && c.data_type == Some(DataType::Int64)
                        })
                })
            {
                return Err("Recipe relationship requires an integer foreign key and an existing dimension.".into());
            }
            model.relationships.push(Relationship {
                name: format!("Link{i}"),
                source: None,
                from_source: None,
                to_source: None,
                from: Some(ColumnRef {
                    table: r.from_table.clone(),
                    column: r.from_column.clone(),
                }),
                to: Some(ColumnRef {
                    table: r.to_table.clone(),
                    column: "RowId".into(),
                }),
                from_cardinality: Cardinality::Many,
                to_cardinality: Cardinality::One,
                is_active: true,
                cross_filtering: CrossFiltering::OneDirection,
                security_filtering: SecurityFiltering::OneDirection,
                date_only: false,
            });
        }
        Ok(Load {
            model,
            diagnostics: vec![],
        })
    }
}
