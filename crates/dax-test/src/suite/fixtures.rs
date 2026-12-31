use super::{ScalarType, Value, scalar_type, validate};
use crate::compare;
use dax_contract::FixtureDefaults;
use dax_live::{Dax, Edits, Runner, Sessions, TypedResult};
use dax_model::{Cardinality, ColumnRef, DataType, Load, PartitionKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Location {
    Local,
    Hosted,
    DuckDb,
}

/// Routing only. Authentication belongs to the connection, never the suite.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub target: Option<Location>,
    pub semantics: Option<dax_contract::Semantics>,
    pub local_port: Option<NonZeroU16>,
    #[serde(default)]
    pub reuse_desktop: bool,
    pub workspace: Option<String>,
    pub model: Option<String>,
}

impl Config {
    pub fn dev_model(&self) -> Result<dax_live::Target<'_>, String> {
        match self.target {
            Some(Location::DuckDb) => Err("DuckDB cannot connect to a dev model.".into()),
            Some(Location::Local) => Ok(dax_live::Target::Desktop(
                self.local_port.ok_or("Missing localPort.")?.get(),
            )),
            Some(Location::Hosted) => Ok(dax_live::Target::Service {
                workspace: self
                    .workspace
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Missing workspace.")?,
                model: self
                    .model
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Missing model.")?,
            }),
            None => {
                Err("Choose --desktop, --service or a configured --target local|hosted.".into())
            }
        }
    }
}

/// Providers receive a complete set of synthetic input tables, even for partial fixtures.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fixtures {
    tables: Vec<Table>,
    #[serde(default)]
    allow_orphans: Vec<String>,
    #[serde(default, skip_serializing)]
    partial: bool,
    #[serde(skip)]
    defaults: FixtureDefaults,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Table {
    name: String,
    columns: Vec<Header>,
    rows: Vec<Vec<Value>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    name: String,
    #[serde(rename = "type")]
    ty: ScalarType,
}

fn fixture_type(ty: DataType) -> Option<ScalarType> {
    match ty {
        DataType::String => Some(ScalarType::String),
        DataType::Int64 => Some(ScalarType::Integer),
        DataType::Double => Some(ScalarType::Double),
        DataType::Decimal => Some(ScalarType::Currency),
        DataType::Boolean => Some(ScalarType::Boolean),
        DataType::DateTime => Some(ScalarType::DateTime),
        DataType::Variant => Some(ScalarType::Variant),
        DataType::Binary => None,
    }
}

fn key(value: &Value, date_only: bool) -> String {
    let normalized = match value {
        Value::String(s) => Value::String(s.to_lowercase()),
        Value::DateTime(s) if date_only => Value::DateTime(s.chars().take(10).collect()),
        Value::Double(0.) => Value::Double(0.),
        value => value.clone(),
    };
    serde_json::to_string(&normalized).expect("tagged scalar")
}

struct Field<'a> {
    table: &'a Table,
    index: usize,
}

impl Field<'_> {
    fn values(&self) -> impl Iterator<Item = &Value> {
        self.table.rows.iter().filter_map(|row| row.get(self.index))
    }

    fn unique(
        &self,
        date_only: bool,
        relationship: Option<&str>,
        issues: &mut BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        for (i, value) in self.values().enumerate() {
            let duplicate = !seen.insert(key(value, date_only));
            if let (Value::Blank, Some(name)) = (value, relationship) {
                let reason = if duplicate {
                    "duplicate key: BLANK repeats"
                } else {
                    "blank not allowed"
                };
                issues.insert(format!(
                    "{}[{}] row {i}: {reason} on the one side of relationship {name}; supply distinct nonblank values",
                    self.table.name, self.table.columns[self.index].name
                ));
            } else if duplicate {
                issues.insert(format!(
                    "{}[{}] row {i}: duplicate key",
                    self.table.name, self.table.columns[self.index].name
                ));
            }
        }
        seen
    }
}

impl super::Suite {
    pub(super) fn fixture_defaults(
        &self,
        load: &Load,
        fixtures: Option<&Fixtures>,
    ) -> Option<FixtureDefaults> {
        let fixtures = fixtures?;
        let mut defaults = fixtures.defaults.clone();
        if !self.needs_fixtures()
            || (defaults.empty_tables.is_empty() && defaults.blank_columns.is_empty())
        {
            return None;
        }
        let mut index = dax_semantics::impact::ReferenceIndex::new(&load.model);
        for case in self
            .cases
            .iter()
            .filter(|c| c.kind == dax_contract::TestKind::Fixture)
        {
            index.add_query(&case.id, &case.query);
        }
        let empty: BTreeSet<_> = defaults.empty_tables.iter().collect();
        for (id, reads) in index.query_reads() {
            let mut used = Vec::new();
            for target in reads {
                match (target.kind.as_str(), target.table) {
                    ("table", _) if empty.contains(&target.name) => {
                        used.push(dax_core::quote_table_name(&target.name))
                    }
                    ("column", Some(table))
                        if defaults
                            .blank_columns
                            .get(&table)
                            .is_some_and(|cols| cols.binary_search(&target.name).is_ok()) =>
                    {
                        used.push(format!(
                            "{}{}",
                            dax_core::quote_table_name(&table),
                            dax_core::quote_bracketed_name(&target.name)
                        ));
                    }
                    _ => {}
                }
            }
            if !used.is_empty() {
                used.sort();
                defaults.referenced_by.insert(id.to_owned(), used);
            }
        }
        Some(defaults)
    }
}

impl Fixtures {
    pub(super) fn modern_dates(
        &self,
        table: &str,
        column: &str,
        unique: bool,
    ) -> Option<BTreeSet<&str>> {
        let input = self.tables.iter().find(|t| t.name == table)?;
        let index = input.columns.iter().position(|c| c.name == column)?;
        // Fixture validation already requires canonical ISO dateTimes.
        let mut dates = BTreeSet::new();
        for row in &input.rows {
            let Value::DateTime(value) = &row[index] else {
                return None;
            };
            let date = value.strip_suffix("T00:00:00")?;
            if !("1901-".."9999-").contains(&date) {
                return None;
            }
            dates.insert(date);
        }
        (!dates.is_empty() && (!unique || dates.len() == input.rows.len())).then_some(dates)
    }

    pub(super) fn verify(
        &self,
        load: &Load,
        runner: &mut Runner,
        sessions: &mut Sessions,
    ) -> Result<(), String> {
        let inputs: BTreeMap<_, _> = self.tables.iter().map(|t| (&t.name, t)).collect();
        for table in &load.model.tables {
            let name = &table.name;
            let quoted = dax_core::quote_table_name(name);
            let input = inputs.get(name);
            let mut fields = Vec::new();
            if let Some(t) = input {
                fields.extend(t.columns.iter().map(|c| &c.name));
                fields.extend(
                    table
                        .columns
                        .iter()
                        .filter(|c| c.expression.is_some())
                        .map(|c| &c.name),
                );
            }
            // Read the calculated columns too. For derived tables, force a
            // materialized row without downloading an entire calendar.
            let dax = if fields.is_empty() {
                format!("EVALUATE SAMPLE(1, {quoted}, 1)")
            } else {
                let mut query = format!("EVALUATE SELECTCOLUMNS({quoted}");
                for (i, field) in fields.iter().enumerate() {
                    let column = dax_core::quote_bracketed_name(field);
                    query.push_str(&format!(", \"v{i}\", {quoted}{column}"));
                }
                query.push(')');
                query
            };
            let query = runner.prepare(Dax::Query(&dax), &Edits::default())?;
            let TypedResult::Rows(set, types) = runner.execute_typed(sessions, query)? else {
                return Err(format!("{name}: cannot read fixture calculations."));
            };
            if let Some(t) = input {
                let width = t.columns.len();
                if types.len() != fields.len()
                    || t.columns.iter().zip(types).any(|(a, b)| a.ty != b)
                {
                    return Err(format!("{name}: loaded fixture types differ."));
                }
                let actual: Vec<_> = set.rows.iter().map(|r| r[..width].to_vec()).collect();
                let diff = compare::rows(&t.rows, &actual, &[], false, Default::default())?;
                if diff.matched != t.rows.len() || diff.matched != actual.len() {
                    return Err(format!("{name}: loaded fixture rows differ."));
                }
            }
        }
        Ok(())
    }

    pub fn parse(text: &str, load: &Load) -> Result<Self, String> {
        if load.has_errors() {
            return Err("Cannot check fixtures against incomplete TMDL.".into());
        }
        let mut data: Self = serde_json::from_str(text).map_err(|error| {
            // An out-of-i64 string fails before a typed Value even exists.
            // Recover its model coordinates without echoing the input.
            invalid_cell(text).unwrap_or_else(|| super::input_error(error))
        })?;
        let mut issues = BTreeSet::new();
        data.check(load, &mut issues);
        if issues.is_empty() {
            Ok(data)
        } else {
            Err(issues.into_iter().collect::<Vec<_>>().join("; "))
        }
    }

    fn expand(
        &mut self,
        required: &BTreeMap<&str, BTreeMap<&str, &dax_model::Column>>,
    ) -> Result<(), String> {
        let listed: BTreeMap<_, _> = self
            .tables
            .iter()
            .enumerate()
            .map(|(i, t)| (t.name.clone(), i))
            .collect();
        // A tiny array of empty rows must not expand without bound.
        let mut blank_budget = 1_000_000usize;
        for (&name, columns) in required {
            let supplied = listed.get(name);
            let input = if let Some(&i) = supplied {
                &mut self.tables[i]
            } else {
                self.defaults.empty_tables.push(name.to_owned());
                self.tables.push_mut(Table {
                    name: name.to_owned(),
                    columns: vec![],
                    rows: vec![],
                })
            };
            let headers: BTreeSet<_> = input.columns.iter().map(|c| c.name.as_str()).collect();
            let mut missing = Vec::new();
            for (&column, col) in columns {
                if headers.contains(column) {
                    continue;
                }
                let Some(ty) = col
                    .data_type
                    .and_then(fixture_type)
                    .filter(|ty| *ty != ScalarType::Variant)
                else {
                    return Err(format!(
                        "{name}[{column}]: cannot infer a supported physical fixture type"
                    ));
                };
                missing.push(Header {
                    name: column.to_owned(),
                    ty,
                });
            }
            if !missing.is_empty() && supplied.is_some() {
                // Keep the model map's sorted order for per-case binary searches.
                self.defaults.blank_columns.insert(
                    name.to_owned(),
                    missing.iter().map(|c| c.name.clone()).collect(),
                );
                blank_budget = blank_budget
                    .checked_sub(input.rows.len().saturating_mul(missing.len()))
                    .ok_or("Partial fixtures can supply at most 1,000,000 implicit blank cells.")?;
                for row in &mut input.rows {
                    row.resize(row.len() + missing.len(), Value::Blank);
                }
            }
            input.columns.extend(missing);
        }
        Ok(())
    }

    fn check(&mut self, load: &Load, issues: &mut BTreeSet<String>) {
        let mut required = BTreeMap::new();
        for table in &load.model.tables {
            if table.calculation_group.is_some()
                || table
                    .partitions
                    .iter()
                    .any(|p| p.kind == PartitionKind::Calculated)
            {
                continue;
            }
            let columns: BTreeMap<_, _> = table
                .columns
                .iter()
                .filter(|c| c.expression.is_none() && !c.is_calculated_table_column)
                .map(|c| (c.name.as_str(), c))
                .collect();
            if !columns.is_empty() {
                required.insert(table.name.as_str(), columns);
            }
        }
        if self.partial
            && let Err(reason) = self.expand(&required)
        {
            issues.insert(reason);
            return;
        }
        let mut fields = BTreeMap::new();
        for table in &self.tables {
            let name = table.name.as_str();
            let Some(mut required_columns) = required.remove(name) else {
                issues.insert(format!("{name}: unknown or duplicate input table"));
                continue;
            };
            for (i, row) in table.rows.iter().enumerate() {
                if row.len() != table.columns.len() {
                    issues.insert(format!("{name} row {i}: wrong width"));
                }
            }
            for (index, header) in table.columns.iter().enumerate() {
                let label = format!("{name}[{}]", header.name);
                let Some(col) = required_columns.remove(header.name.as_str()) else {
                    issues.insert(format!("{label}: unknown or duplicate input column"));
                    continue;
                };
                if col.data_type.and_then(fixture_type) != Some(header.ty) {
                    issues.insert(format!(
                        "{label}: expected {:?}, found {:?}",
                        col.data_type, header.ty
                    ));
                }
                let field = Field { table, index };
                for (i, row) in table.rows.iter().enumerate() {
                    let Some(value) = row.get(index) else {
                        continue;
                    };
                    let reason = match value {
                        Value::Blank if col.is_key || col.is_nullable == Some(false) => {
                            "blank not allowed"
                        }
                        Value::Double(x) if !x.is_finite() => "non-finite double",
                        Value::Integer(i64::MIN | i64::MAX)
                        | Value::Currency(i64::MIN | i64::MAX) => {
                            "outside Power BI storage range (-9223372036854775807..9223372036854775806 in integer or currency units)"
                        }
                        Value::String(text) if text.contains('\0') => "NUL in text",
                        Value::DateTime(text) if !fixture_date(text) => {
                            "expected a Power BI date and a 1/300 second clock tick"
                        }
                        _ if validate(value).is_err() => "invalid value",
                        _ if header.ty != ScalarType::Variant
                            && scalar_type(value).is_some_and(|ty| ty != header.ty) =>
                        {
                            "wrong type"
                        }
                        _ => continue,
                    };
                    issues.insert(format!("{label} row {i}: {reason}"));
                }
                if col.is_key || col.is_unique {
                    field.unique(false, None, issues);
                }
                fields.insert((name.to_owned(), header.name.clone()), field);
            }
            for column in required_columns.keys() {
                issues.insert(format!("{name}[{column}]: missing input column"));
            }
        }
        for name in required.keys() {
            issues.insert(format!("{name}: missing input table"));
        }
        let mut allowed: BTreeSet<_> = self.allow_orphans.iter().collect();
        if allowed.len() != self.allow_orphans.len() {
            issues.insert("Duplicate allowOrphans entry".into());
        }
        let field = |c: &ColumnRef| fields.get(&(c.table.clone(), c.column.clone()));
        for rel in &load.model.relationships {
            let from = rel.from.as_ref().and_then(field);
            let to = rel.to.as_ref().and_then(field);
            let mut check = |one: Option<&Field>, other: Option<&Field>| {
                let keys = one?.unique(rel.date_only, Some(&rel.name), issues);
                let other = other?;
                if !allowed.remove(&rel.name) {
                    for (i, value) in other.values().enumerate() {
                        if *value != Value::Blank && !keys.contains(&key(value, rel.date_only)) {
                            issues.insert(format!(
                                "{}[{}] row {i}: orphan in relationship {}",
                                other.table.name, other.table.columns[other.index].name, rel.name
                            ));
                        }
                    }
                }
                Some(())
            };
            if rel.to_cardinality == Cardinality::One {
                check(to, from);
                if rel.from_cardinality == Cardinality::One
                    && let Some(from) = from
                {
                    from.unique(rel.date_only, Some(&rel.name), issues);
                }
            } else if rel.from_cardinality == Cardinality::One {
                check(from, to);
            }
        }
        for name in allowed {
            issues.insert(format!(
                "{name}: unknown or inapplicable allowOrphans relationship"
            ));
        }
    }
}

fn invalid_cell(text: &str) -> Option<String> {
    let raw = serde_json::from_str::<serde_json::Value>(text).ok()?;
    for table in raw.get("tables")?.as_array()? {
        for (i, row) in table.get("rows")?.as_array()?.iter().enumerate() {
            for (j, cell) in row.as_array()?.iter().enumerate() {
                if Value::deserialize(cell).is_err() {
                    let name = table.get("name")?.as_str()?;
                    let column = table.get("columns")?.get(j)?.get("name")?.as_str()?;
                    return Some(format!("{name}[{column}] row {i}: invalid typed value"));
                }
            }
        }
    }
    None
}

fn fixture_date(text: &str) -> bool {
    use chrono::{Datelike, Timelike};
    let Ok(date) = text.parse::<chrono::NaiveDateTime>() else {
        return false;
    };
    // XMLA returns microseconds, including repeating fractions such as .003333.
    let nanos = u64::from(date.nanosecond());
    let remainder = (nanos * 300) % 1_000_000_000;
    ((1900..=9999).contains(&date.year()) || text.starts_with("1899-12-30T"))
        && nanos < 1_000_000_000
        && nanos.is_multiple_of(1000)
        && remainder.min(1_000_000_000 - remainder) <= 100_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const MODEL: &str = "table Items\n\tcolumn Id\n\t\tdataType: int64\n\t\tisKey\n\tcolumn Label = \"x\"\ntable Sales\n\tcolumn Item\n\t\tdataType: int64\n\t\tisNullable: false\nrelationship link\n\tfromColumn: Sales.Item\n\ttoColumn: Items.Id\n";

    #[test]
    fn partial_expands_only_physical_inputs_before_validation() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        let check = |data: &serde_json::Value| Fixtures::parse(&data.to_string(), &model);
        let mut data = json!({"tables":[]});
        assert!(
            check(&data)
                .err()
                .unwrap()
                .contains("Items: missing input table")
        );
        data["partial"] = json!(true);
        let empty = check(&data).unwrap();
        assert_eq!(empty.defaults.empty_tables, ["Items", "Sales"]);
        assert_eq!(empty.tables[0].columns.len(), 1);
        assert_eq!(empty.tables[0].columns[0].ty, ScalarType::Integer);
        data["tables"] = json!([{"name":"Sales","columns":[{"name":"Item","type":"integer"}],"rows":[[Value::Integer(1)]]}]);
        assert!(
            check(&data)
                .err()
                .unwrap()
                .contains("orphan in relationship link")
        );
        data["allowOrphans"] = json!(["link"]);
        assert!(check(&data).is_ok());
        for (name, columns, rows, reason) in [
            (
                "Items",
                json!([]),
                json!([[]]),
                "Items[Id] row 0: blank not allowed",
            ),
            (
                "Sales",
                json!([]),
                json!([[]]),
                "Sales[Item] row 0: blank not allowed",
            ),
            ("Sales", json!([]), json!([[Value::Blank]]), "wrong width"),
            (
                "Sales",
                json!([{"name":"Item","type":"integer"}]),
                json!([[Value::String("x".into())]]),
                "wrong type",
            ),
            (
                "Sales",
                json!([{"name":"Itm","type":"integer"}]),
                json!([]),
                "unknown or duplicate input column",
            ),
            (
                "Sale",
                json!([]),
                json!([]),
                "unknown or duplicate input table",
            ),
        ] {
            data["tables"] = json!([{"name":name,"columns":columns,"rows":rows}]);
            let error = check(&data).err().unwrap();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn named_calendar_reports_primary_and_associated_defaults() {
        let model = dax_model::load_tmdl([(
            "model.tmdl",
            "table Clock\n\tcolumn Stamp\n\t\tdataType: dateTime\n\tcolumn Yr\n\t\tdataType: int64\n\tcolumn Label\n\t\tdataType: string\n\tcolumn Other\n\t\tdataType: int64\n\
             \tcalendar Seasons\n\t\tcalendarColumnGroup = year\n\t\t\tprimaryColumn: Yr\n\t\t\tassociatedColumn: Label\n\t\tcalendarColumnGroup = date\n\t\t\tprimaryColumn: Stamp\n",
        )]);
        let suite = super::super::Suite::parse(r#"{"cases":[{"id":"period","kind":"fixture","input":{"query":"EVALUATE DATESYTD(Seasons)"},"expect":{"structure":{"maxRows":0}}}]}"#, &model, &[]).unwrap();
        let data = Fixtures::parse(r#"{"partial":true,"tables":[{"name":"Clock","columns":[{"name":"Stamp","type":"dateTime"}],"rows":[]}]}"#, &model).unwrap();
        let defaults = suite.checked(&model, Some(&data)).fixture_defaults.unwrap();
        assert_eq!(
            defaults.referenced_by["period"],
            ["'Clock'[Label]", "'Clock'[Yr]"]
        );
    }

    #[test]
    fn implicit_blanks_are_keys_too() {
        let text = MODEL.replace("\t\tisKey\n", "");
        let model = dax_model::load_tmdl([("model.tmdl", text.as_str())]);
        let data = json!({"partial":true,"tables":[{"name":"Items","columns":[],"rows":[[],[]]}]});
        let error = Fixtures::parse(&data.to_string(), &model).err().unwrap();
        assert!(
            error.contains(
                "Items[Id] row 0: blank not allowed on the one side of relationship link"
            ),
            "{error}"
        );
        assert!(
            error.contains(
                "Items[Id] row 1: duplicate key: BLANK repeats on the one side of relationship link"
            ),
            "{error}"
        );
    }

    #[test]
    fn storage_limits_are_checked_by_cell_before_provisioning() {
        let model = dax_model::load_tmdl([(
            "T.tmdl",
            "table T\n\tcolumn Amount\n\t\tdataType: decimal\n",
        )]);
        let check = |units: &str| {
            let data = json!({"tables":[{"name":"T","columns":[{"name":"Amount","type":"currency"}],
                "rows":[[Value::Blank],[{"kind":"currency","value":units}]]}]});
            Fixtures::parse(&data.to_string(), &model).err()
        };
        for units in [
            "-9223372036854775807",
            "9223372036854775806",
            "9007199254740991234",
        ] {
            assert_eq!(check(units), None);
        }
        for units in [
            "-9223372036854775808",
            "9223372036854775807",
            "9223372036854775808",
        ] {
            assert!(check(units).unwrap().contains("T[Amount] row 1"));
        }
        assert!(fixture_date("2024-02-29T00:00:00.003333"));
        assert!(fixture_date("1899-12-30T01:02:03"));
        assert!(!fixture_date("2024-02-29T00:00:00.001"));
    }

    #[test]
    fn routing_is_independent_of_the_cases_and_rejects_secrets() {
        let mut config: Config = serde_json::from_str(
            r#"{"target":"local","localPort":1234,"workspace":"powerbi://example","model":"Lab"}"#,
        )
        .unwrap();
        assert!(matches!(
            config.dev_model(),
            Ok(dax_live::Target::Desktop(1234))
        ));
        config.target = Some(Location::Hosted);
        assert!(matches!(
            config.dev_model(),
            Ok(dax_live::Target::Service { model: "Lab", .. })
        ));
        assert!(serde_json::from_str::<Config>(r#"{"target":"hosted","token":"x"}"#).is_err());
    }

    #[test]
    fn intentional_orphans_are_scoped_and_do_not_relax_other_constraints() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        assert!(!model.has_errors(), "{:?}", model.diagnostics);
        let mut data = json!({"tables":[
            {"name":"Items","columns":[{"name":"Id","type":"integer"}],"rows":[[Value::Integer(1)]]},
            {"name":"Sales","columns":[{"name":"Item","type":"integer"}],"rows":[[Value::Integer(2)]]}
        ]});
        let check = |data: &serde_json::Value| Fixtures::parse(&data.to_string(), &model).err();
        assert!(
            check(&data)
                .unwrap()
                .contains("orphan in relationship link")
        );
        data["allowOrphans"] = json!(["link"]);
        assert_eq!(check(&data), None);
        data["tables"][0]["rows"] = json!([[Value::Integer(1)], [Value::Integer(1)]]);
        data["tables"][1]["rows"] = json!([[Value::Blank], [Value::Boolean(false)]]);
        let issues = check(&data).unwrap();
        for message in ["duplicate key", "blank not allowed", "wrong type"] {
            assert!(issues.contains(message), "{issues}");
        }
        data["tables"][0]["name"] = json!("Old");
        data["tables"][1]["columns"][0]["name"] = json!("Previous");
        let issues = check(&data).unwrap();
        for message in [
            "Old:",
            "Items: missing",
            "Sales[Previous]",
            "Sales[Item]: missing",
        ] {
            assert!(issues.contains(message), "{issues}");
        }
    }
}
