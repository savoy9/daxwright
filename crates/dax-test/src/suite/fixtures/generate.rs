//! Generate only physical input rows. Validate every subset before it reaches an engine.
use super::{Fixtures, Value};
use dax_contract::{GeneratedFixture, ScalarType};
use dax_model::{Cardinality, ColumnRef, DataType, Load, PartitionKind};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::suite) struct Generator<'a> {
    load: &'a Load,
    empty: Fixtures,
    fields: Vec<Vec<Field>>,
    seed: u32,
}

struct Field {
    unique: bool,
    foreign: bool,
    required: bool,
    day: bool,
    period: Option<i64>,
    sorted: bool,
}

fn value(ty: ScalarType, n: i64) -> Value {
    match ty {
        ScalarType::Integer => Value::Integer(n),
        ScalarType::Currency => Value::Currency(n * 10_000),
        ScalarType::Double => Value::Double(n as f64),
        ScalarType::String => Value::String(format!("S{n}")),
        ScalarType::Boolean => Value::Boolean(n % 2 != 0),
        ScalarType::DateTime => {
            Value::DateTime(format!("2024-02-{:02}T00:00:00", n.rem_euclid(28) + 1))
        }
        ScalarType::Variant => unreachable!("partial fixture expansion checks physical types"),
    }
}

const PATTERNS: [&str; 9] = [
    "empty",
    "singleton",
    "blank",
    "zero",
    "duplicate",
    "ties",
    "unmatched",
    "outsideCalendar",
    "mixed",
];

impl<'a> Generator<'a> {
    pub(in crate::suite) fn new(load: &'a Load, seed: u32) -> Result<Self, String> {
        let model = &load.model;
        if model.tables.iter().any(|t| {
            t.partitions
                .iter()
                .any(|p| p.kind == PartitionKind::Calculated)
                || t.columns
                    .iter()
                    .any(|c| c.expression.is_some() || c.is_calculated_table_column)
        }) {
            return Err(
                "Search needs physical inputs, without calculated tables or columns.".into(),
            );
        }
        let mut empty = Fixtures::parse(r#"{"partial":true,"tables":[]}"#, load)?;
        empty.partial = false;
        empty.defaults = Default::default();
        if empty.tables.is_empty()
            || empty.tables.len() > 32
            || empty.tables.iter().map(|t| t.columns.len()).sum::<usize>() > 512
        {
            return Err("Search needs 1-32 physical tables and at most 512 columns.".into());
        }
        let mut one = BTreeSet::new();
        let mut many = BTreeSet::new();
        let mut required = BTreeSet::new();
        let key = |c: &ColumnRef| (c.table.clone(), c.column.clone());
        for r in &model.relationships {
            let (Some(from), Some(to)) = (&r.from, &r.to) else {
                return Err("Incomplete relationship.".into());
            };
            if r.from_cardinality != Cardinality::Many
                || r.to_cardinality != Cardinality::One
                || r.date_only
            {
                return Err("Search needs regular many-to-one relationships.".into());
            }
            let ty = |c: &ColumnRef| {
                model
                    .tables
                    .iter()
                    .find(|t| t.name == c.table)
                    .and_then(|t| t.columns.iter().find(|col| col.name == c.column))?
                    .data_type
            };
            if ty(from) != ty(to) {
                return Err("Search requires matching relationship key types.".into());
            }
            one.insert(key(to));
            many.insert(key(from));
            if !model
                .preview
                .as_ref()
                .and_then(|p| {
                    p.fields
                        .get(&dax_model::facts::path(&["relationship", &r.name]))
                })
                .is_some_and(|f| f.contains_key("relyOnReferentialIntegrity"))
            {
                empty.allow_orphans.push(r.name.clone());
            } else {
                required.insert(key(from));
            }
        }
        let mut fields = Vec::new();
        for input in &empty.tables {
            let t = model.tables.iter().find(|t| t.name == input.name).unwrap();
            let mut periods = BTreeMap::new();
            for cal in &t.calendars {
                let name = dax_model::facts::path(&["calendar", &t.name, &cal.name]);
                let groups = model
                    .preview
                    .as_ref()
                    .and_then(|p| p.calendar_groups.get(&name))
                    .ok_or("Missing calendar tags.")?;
                for group in groups {
                    let n = match group.unit.as_str() {
                        "date" => None,
                        "month" => Some(202402),
                        "quarter" => Some(20241),
                        "year" => Some(2024),
                        _ => return Err("Unsupported calendar unit for search.".into()),
                    };
                    let ty = if n.is_none() {
                        DataType::DateTime
                    } else {
                        DataType::Int64
                    };
                    if !group.associated.is_empty()
                        || !t
                            .columns
                            .iter()
                            .any(|c| c.name == group.primary && c.data_type == Some(ty))
                        || periods.insert(&group.primary, n).is_some()
                    {
                        return Err(
                            "Use a single calendar with a physical date and integer period tags."
                                .into(),
                        );
                    }
                }
            }
            let mut columns = vec![];
            for header in &input.columns {
                let c = t.columns.iter().find(|c| c.name == header.name).unwrap();
                let k = (t.name.clone(), c.name.clone());
                let unique = c.is_key || c.is_unique || one.contains(&k);
                let day =
                    header.ty == ScalarType::DateTime && (unique || periods.contains_key(&c.name));
                columns.push(Field {
                    unique: unique || day,
                    foreign: many.contains(&k),
                    required: unique
                        || day
                        || c.is_nullable == Some(false)
                        || required.contains(&k),
                    day,
                    period: periods.get(&c.name).copied().flatten(),
                    sorted: c.sort_by_column.is_some(),
                });
            }
            fields.push(columns);
        }
        Ok(Self {
            load,
            empty,
            fields,
            seed,
        })
    }

    pub(in crate::suite) fn generate(&mut self, index: u32) -> (&'static str, Fixtures) {
        let pattern = PATTERNS[(index as usize).min(PATTERNS.len() - 1)];
        let mut next = || {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            self.seed >> 16
        };
        let mut data = self.empty.clone();
        for (input, fields) in data.tables.iter_mut().zip(&self.fields) {
            let mut count = match pattern {
                "empty" => 0,
                "singleton" => 1,
                "ties" => 3,
                "mixed" => 1 + next() % 4,
                _ => 2,
            };
            if fields.iter().any(|f| f.day) {
                count = count.max(1);
            }
            if fields
                .iter()
                .zip(&input.columns)
                .any(|(f, c)| (f.unique || f.sorted) && c.ty == ScalarType::Boolean)
            {
                count = count.min(2);
            }
            for i in 0..count {
                let mut row = vec![];
                for (j, (field, col)) in fields.iter().zip(&input.columns).enumerate() {
                    let random = next();
                    let id = i64::from(i + 1);
                    let n = if let Some(period) = field.period {
                        period
                    } else if field.foreign
                        && pattern == "outsideCalendar"
                        && col.ty == ScalarType::DateTime
                    {
                        20 + id
                    } else if field.unique || field.sorted {
                        id
                    } else if !field.required
                        && (pattern == "blank" && i == 0 || pattern == "mixed" && random % 9 == 0)
                    {
                        row.push(Value::Blank);
                        continue;
                    } else if field.foreign {
                        match pattern {
                            "unmatched" if i == 0 => 9,
                            "duplicate" => 1,
                            "mixed" => i64::from(1 + random % 4),
                            _ => id,
                        }
                    } else {
                        match pattern {
                            "zero" => (i64::from(i) + j as i64) % 2,
                            "duplicate" => 2,
                            "ties" if col.ty == ScalarType::String => id,
                            "ties" => {
                                if i < 2 {
                                    3
                                } else {
                                    1
                                }
                            }
                            "mixed" => i64::from(random % 17) - 5,
                            _ => id + j as i64,
                        }
                    };
                    row.push(value(col.ty, n));
                }
                input.rows.push(row);
            }
        }
        (pattern, data)
    }

    pub(in crate::suite) fn valid(&self, data: &mut Fixtures) -> bool {
        let mut issues = BTreeSet::new();
        data.check(self.load, &mut issues);
        if !issues.is_empty() {
            return false;
        }
        for (input, fields) in data.tables.iter().zip(&self.fields) {
            for (j, field) in fields.iter().enumerate() {
                if field.day {
                    let dates = data.modern_dates(&input.name, &input.columns[j].name, true);
                    let Some(dates) = dates else { return false };
                    let first = dates.first().unwrap().parse::<chrono::NaiveDate>().unwrap();
                    let last = dates.last().unwrap().parse::<chrono::NaiveDate>().unwrap();
                    if (last - first).num_days() + 1 != dates.len() as i64 {
                        return false;
                    }
                }
            }
        }
        true
    }
}

impl Fixtures {
    pub(in crate::suite) fn rows(&self) -> usize {
        self.tables.iter().map(|t| t.rows.len()).sum()
    }

    pub(in crate::suite) fn subset(&self, keep: impl Fn(usize) -> bool) -> Self {
        let mut copy = self.clone();
        let mut index = 0;
        for t in &mut copy.tables {
            t.rows.retain(|_| {
                index += 1;
                keep(index - 1)
            });
        }
        copy
    }

    pub(in crate::suite) fn samples(&self, column: &str) -> Vec<&Value> {
        for table in &self.tables {
            for (j, header) in table.columns.iter().enumerate() {
                if format!(
                    "{}{}",
                    dax_core::quote_table_name(&table.name),
                    dax_core::quote_bracketed_name(&header.name)
                ) == column
                {
                    let mut values = Vec::<&Value>::new();
                    for row in &table.rows {
                        if row[j] != Value::Blank && !values.contains(&&row[j]) {
                            values.push(&row[j]);
                        }
                    }
                    return values;
                }
            }
        }
        vec![]
    }

    pub(in crate::suite) fn generated(self) -> GeneratedFixture {
        GeneratedFixture {
            tables: self.tables,
            allow_orphans: self.allow_orphans,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = "table Dates
	column Day
		dataType: dateTime
		isKey
table Orders
	column Stamp
		dataType: dateTime
	column Serial
		dataType: int64
		isUnique
	column Amount
		dataType: decimal
		isNullable: false
relationship CalendarOrders
	fromColumn: Orders.Stamp
	toColumn: Dates.Day
";

    #[test]
    fn generated_dates_stay_contiguous_and_orphans_require_permission() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        let mut generator = Generator::new(&model, 88).unwrap();
        let (_, mut ties) = generator.generate(5);
        assert!(generator.valid(&mut ties));
        assert!(!generator.valid(&mut ties.subset(|i| i != 1)));
        assert!(generator.valid(&mut ties.subset(|i| i != 0)));
        let (_, mut outside) = generator.generate(7);
        assert!(generator.valid(&mut outside));
        outside.allow_orphans.clear();
        assert!(!generator.valid(&mut outside));

        let strict = format!("{MODEL}\trelyOnReferentialIntegrity\n");
        let model = dax_model::load_tmdl([("model.tmdl", strict.as_str())]);
        let mut generator = Generator::new(&model, 88).unwrap();
        let (_, mut outside) = generator.generate(7);
        assert!(!generator.valid(&mut outside));
    }

    #[test]
    fn a_unique_foreign_date_can_still_fall_outside_the_calendar() {
        let text = MODEL.replace("column Stamp", "column Stamp\n\t\tisUnique");
        let model = dax_model::load_tmdl([("model.tmdl", text.as_str())]);
        let mut generator = Generator::new(&model, 88).unwrap();
        let (_, mut data) = generator.generate(7);
        assert!(generator.valid(&mut data));
        let dates = data.modern_dates("Dates", "Day", true).unwrap();
        let orders = data.modern_dates("Orders", "Stamp", true).unwrap();
        assert!(orders.first().unwrap() > dates.last().unwrap());
    }

    #[test]
    fn seeded_mixed_rows_round_trip_through_the_normal_fixture_reader() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        let generate = |seed| {
            let mut generator = Generator::new(&model, seed).unwrap();
            (8..40)
                .map(|i| {
                    let (_, mut data) = generator.generate(i);
                    assert!(generator.valid(&mut data));
                    let text = serde_json::to_string(&data.generated()).unwrap();
                    Fixtures::parse(&text, &model).unwrap();
                    text
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(generate(42), generate(42));
        assert_ne!(generate(42), generate(43));
    }
}
