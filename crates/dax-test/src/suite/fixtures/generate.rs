//! Generate only physical input rows. Validate every subset before it reaches an engine.
use super::{Fixtures, Value, calendar::period};
use crate::plan::qualified;
use chrono::{Days, NaiveDate};
use dax_contract::{CalendarField, FixtureCalendar, GeneratedFixture, ScalarType};
use dax_core::TokenKind;
use dax_model::{Cardinality, ColumnRef, DataType, Load, PartitionKind};
use dax_semantics::{Kind, Target, lookup};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::suite) struct Generator<'a> {
    load: &'a Load,
    empty: Fixtures,
    fields: Vec<Vec<Field>>,
    seed: u32,
    samples: Samples,
    pub(in crate::suite) dates: Vec<String>,
}

#[derive(Default)]
struct Samples {
    strings: Vec<String>,
    numbers: Vec<f64>,
    columns: BTreeSet<(String, String)>,
    calendars: BTreeSet<String>,
    operands: BTreeSet<(String, String)>,
    time: bool,
    shift: bool,
}

impl Samples {
    fn collect(&mut self, b: &dax_semantics::Bindings, text: &str) {
        for r in b.syntax.references(text) {
            match b.target(r.node) {
                Some(Target::Column { table, name }) => {
                    self.columns.insert((table.clone(), name.clone()));
                }
                Some(Target::Calendar { table, .. }) => {
                    self.calendars.insert(table.clone());
                }
                Some(Target::Builtin(name)) => {
                    self.shift |= matches!(*name, "DATEADD" | "SAMEPERIODLASTYEAR");
                    if let Some(slot) = lookup(name).and_then(|f| {
                        f.arguments
                            .iter()
                            .position(|a| matches!(a.kind, Kind::DateSet | Kind::Calendar))
                    }) {
                        self.time = true;
                        if let Some(Target::Column { table, name }) = b.syntax.nodes[r.node.index()]
                            .parent
                            .and_then(|call| b.syntax.argument_slots(call).nth(slot).flatten())
                            .and_then(|arg| b.target(arg))
                        {
                            self.operands.insert((table.clone(), name.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut minus = false;
        for token in b.syntax.tokens.iter() {
            let source = token.span.text(text);
            if token.kind == TokenKind::StringLiteralToken
                && self.strings.len() < 16
                && source.len() <= 258
            {
                let s = token.value_text(text).into_owned();
                if !self.strings.contains(&s) {
                    self.strings.push(s);
                }
            } else if let Ok(n) = source.parse::<f64>()
                && n.is_finite()
            {
                // A preceding minus may be subtraction rather than negation.
                for n in minus.then_some(-n).into_iter().chain([n]) {
                    for v in [n, n - 1., n + 1.] {
                        if self.numbers.len() < 48 && !self.numbers.contains(&v) {
                            self.numbers.push(v);
                        }
                    }
                }
            }
            minus = source == "-";
        }
    }

    fn sample(&self, ty: ScalarType, index: usize) -> Option<Value> {
        if ty == ScalarType::String {
            return self.strings.get(index).cloned().map(Value::String);
        }
        let &n = self.numbers.get(index)?;
        match ty {
            ScalarType::Double => Some(Value::Double(n)),
            ScalarType::Integer if n.abs() < i64::MAX as f64 => Some(Value::Integer(n as i64)),
            ScalarType::Currency if (n * 10000.).abs() < i64::MAX as f64 => {
                Some(Value::Currency((n * 10000.).round() as i64))
            }
            _ => None,
        }
    }
}

struct Field {
    unique: bool,
    one: bool,
    foreign: bool,
    calendar_key: bool,
    required: bool,
    day: bool,
    period: Option<CalendarField>,
    sort_by: Option<usize>,
}

pub(super) fn value(ty: ScalarType, n: i64) -> Value {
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

const PATTERNS: [&str; 11] = [
    "empty",
    "singleton",
    "blank",
    "zero",
    "duplicate",
    "ties",
    "unmatched",
    "outsideCalendar",
    "quarterEnd",
    "yearEnd",
    "fraction",
];

const PERIODS: [(&str, [&str; 4]); 4] = [
    (
        "matchingPeriods",
        ["2023-03-01", "2023-03-02", "2024-02-29", "2024-03-01"],
    ),
    (
        "partialPeriods",
        ["2023-01-01", "2023-06-14", "2024-01-01", "2024-06-14"],
    ),
    (
        "quarterBoundary",
        ["2023-03-31", "2023-04-01", "2024-03-31", "2024-04-01"],
    ),
    (
        "yearBoundary",
        ["2023-01-01", "2023-12-31", "2024-01-01", "2024-12-31"],
    ),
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
                        "month" => Some(CalendarField::YearMonth),
                        "quarter" => Some(CalendarField::YearQuarter),
                        "year" => Some(CalendarField::Year),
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
                let day = header.ty == ScalarType::DateTime
                    && (c.is_key || periods.contains_key(&c.name));
                let sort_by = c
                    .sort_by_column
                    .as_ref()
                    .map(|name| {
                        input
                            .columns
                            .iter()
                            .position(|h| &h.name == name)
                            .ok_or("Missing physical sort column.")
                    })
                    .transpose()?;
                columns.push(Field {
                    unique: unique || day,
                    one: one.contains(&k),
                    foreign: many.contains(&k),
                    calendar_key: false,
                    required: c.is_key
                        || one.contains(&k)
                        || day
                        || c.is_nullable == Some(false)
                        || required.contains(&k),
                    day,
                    period: periods.get(&c.name).copied().flatten(),
                    sort_by,
                });
            }
            fields.push(columns);
        }
        Ok(Self {
            load,
            empty,
            fields,
            seed,
            samples: Samples::default(),
            dates: vec![],
        })
    }

    pub(in crate::suite) fn inspect(&mut self, expressions: [&str; 2]) -> Result<(), String> {
        crate::plan::visit_expressions(&self.load.model, expressions, |b, text| {
            self.samples.collect(b, text)
        })?;
        for r in &self.load.model.relationships {
            if let (Some(from), Some(to)) = (&r.from, &r.to)
                && self
                    .samples
                    .columns
                    .contains(&(from.table.clone(), from.column.clone()))
            {
                self.samples
                    .columns
                    .insert((to.table.clone(), to.column.clone()));
            }
        }
        let mut other_dates = vec![];
        for (table, fields) in self.empty.tables.iter().zip(&self.fields) {
            let mut dense = false;
            for (c, f) in table.columns.iter().zip(fields) {
                if c.ty != ScalarType::DateTime {
                    continue;
                }
                let key = (table.name.clone(), c.name.clone());
                if self.samples.operands.contains(&key)
                    || f.day && self.samples.calendars.contains(&table.name)
                {
                    self.dates.push(qualified(&table.name, &c.name));
                    dense = true;
                } else if self.samples.columns.contains(&key) {
                    other_dates.push(qualified(&table.name, &c.name));
                    dense |= f.day || f.one;
                }
            }
            if !dense {
                continue;
            }
            let mut columns: Vec<_> = table
                .columns
                .iter()
                .zip(fields)
                .map(|(c, f)| {
                    if c.ty == ScalarType::DateTime {
                        CalendarField::Day
                    } else {
                        f.period.unwrap_or(CalendarField::Ordinal)
                    }
                })
                .collect();
            for (c, field) in table.columns.iter().zip(fields) {
                let rule = field
                    .period
                    .or_else(|| (c.ty == ScalarType::Boolean).then_some(CalendarField::Parity));
                if let (Some(rule), Some(sort)) = (rule, field.sort_by)
                    && columns[sort] == CalendarField::Ordinal
                {
                    columns[sort] = rule;
                }
            }
            self.empty.calendars.insert(
                table.name.clone(),
                FixtureCalendar {
                    first_year: 2023,
                    last_year: 2024,
                    columns,
                },
            );
        }
        if !self.samples.shift || self.dates.is_empty() {
            self.dates.extend(other_dates);
        }
        if self.empty.calendars.is_empty() {
            return Ok(());
        }
        for r in &self.load.model.relationships {
            let (Some(from), Some(to)) = (&r.from, &r.to) else {
                continue;
            };
            if self.empty.calendars.contains_key(&to.table)
                && let Some((table, fields)) = self
                    .empty
                    .tables
                    .iter()
                    .zip(&mut self.fields)
                    .find(|(t, _)| t.name == from.table)
                && let Some(i) = table.columns.iter().position(|c| c.name == from.column)
            {
                fields[i].calendar_key = true;
            }
        }
        self.empty.expand_calendars()
    }

    pub(in crate::suite) fn missing_dates(&self) -> bool {
        self.samples.time && self.dates.is_empty()
    }

    pub(in crate::suite) fn prioritize_dates(&self, columns: &mut Vec<String>) {
        if self.dates.is_empty() {
            return;
        }
        // Shift functions need contiguous selections. Arbitrary filters on
        // other attributes can leave holes in an otherwise complete calendar.
        columns.retain(|c| !self.samples.shift && !self.dates.contains(c));
        columns.splice(..0, self.dates.iter().take(3).cloned());
        columns.truncate(3);
    }

    pub(in crate::suite) fn generate(&mut self, index: u32) -> (&'static str, Fixtures) {
        let index = index as usize;
        let periods = if self.dates.is_empty() {
            &[][..]
        } else {
            &PERIODS[..]
        };
        let ordinary = index.saturating_sub(periods.len());
        let paired = periods.get(index);
        let sample = ordinary.saturating_sub(PATTERNS.len());
        let pattern = paired
            .map(|p| p.0)
            .or_else(|| PATTERNS.get(ordinary).copied())
            .unwrap_or(
                if sample < self.samples.strings.len().max(self.samples.numbers.len()) {
                    "literal"
                } else {
                    "mixed"
                },
            );
        let boundary = match pattern {
            "quarterEnd" => NaiveDate::from_ymd_opt(2024, 3, 30),
            "yearEnd" => NaiveDate::from_ymd_opt(2024, 12, 30),
            _ => None,
        };
        let mut next = || {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            self.seed >> 16
        };
        let mut data = self.empty.clone();
        for (input, fields) in data.tables.iter_mut().zip(&self.fields) {
            if data.calendars.contains_key(&input.name) {
                continue;
            }
            let mut count = match pattern {
                _ if paired.is_some() => 4,
                "empty" => 0,
                "singleton" | "literal" => 1,
                "ties" => 3,
                "quarterEnd" | "yearEnd" => 4,
                "mixed" => next() % 5,
                _ => 2,
            };
            if fields.iter().any(|f| f.day) {
                count = count.max(1);
            }
            if fields
                .iter()
                .zip(&input.columns)
                .any(|(f, c)| f.unique && c.ty == ScalarType::Boolean)
            {
                count = count.min(2);
            }
            for i in 0..count {
                let mut row = vec![];
                let date = if let Some((_, days)) = paired {
                    days[i as usize].parse::<NaiveDate>().unwrap()
                } else {
                    boundary.unwrap_or_else(|| NaiveDate::from_ymd_opt(2024, 2, 2).unwrap())
                        + Days::new(i.into())
                };
                for (j, (field, col)) in fields.iter().zip(&input.columns).enumerate() {
                    let random = next();
                    let id = i64::from(i + 1);
                    if let Some(tag) = field.period {
                        row.push(Value::Integer(period(tag, date)));
                        continue;
                    }
                    let outside = field.calendar_key
                        && (pattern == "outsideCalendar" || pattern == "unmatched" && i == 0);
                    if (paired.is_some() || boundary.is_some() || outside)
                        && (col.ty == ScalarType::DateTime
                            || field.calendar_key && col.ty == ScalarType::Integer)
                    {
                        let day = if outside {
                            NaiveDate::from_ymd_opt(2025, 1, i + 1).unwrap()
                        } else {
                            date
                        };
                        row.push(if col.ty == ScalarType::DateTime {
                            Value::DateTime(format!("{day}T00:00:00"))
                        } else {
                            let start = NaiveDate::from_ymd_opt(2023, 1, 1).unwrap();
                            Value::Integer((day - start).num_days() + 1)
                        });
                        continue;
                    }
                    if pattern == "literal"
                        && let Some(value) = self.samples.sample(col.ty, sample)
                    {
                        row.push(value);
                        continue;
                    }
                    if !field.required
                        && (pattern == "blank" && i == 0
                            || pattern == "mixed" && (!field.unique || i == 0) && random % 9 == 0)
                    {
                        row.push(Value::Blank);
                        continue;
                    }
                    let n = if field.foreign
                        && pattern == "outsideCalendar"
                        && col.ty == ScalarType::DateTime
                    {
                        20 + id
                    } else if field.unique || field.sort_by.is_some() {
                        id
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
                    row.push(match (pattern, col.ty) {
                        ("fraction", ScalarType::Currency) => Value::Currency(n * 10000 + 1234),
                        ("fraction", ScalarType::Double) => Value::Double(n as f64 + 0.125),
                        _ => value(col.ty, n),
                    });
                }
                for (j, field) in fields.iter().enumerate() {
                    if let Some(sort) = field.sort_by
                        && !fields[sort].day
                        && fields[sort].period.is_none()
                        && let Some(previous) = input.rows.iter().find(|r| r[j] == row[j])
                    {
                        row[sort] = previous[sort].clone();
                    }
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
                if let Some(sort) = field.sort_by
                    && input.rows.iter().enumerate().any(|(i, row)| {
                        input.rows[..i]
                            .iter()
                            .any(|other| row[j] == other[j] && row[sort] != other[sort])
                    })
                {
                    return false;
                }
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

    pub(in crate::suite) fn variable_rows(&self) -> usize {
        self.tables
            .iter()
            .filter(|t| !self.calendars.contains_key(&t.name))
            .map(|t| t.rows.len())
            .sum()
    }

    pub(in crate::suite) fn subset(&self, keep: impl Fn(usize) -> bool) -> Self {
        let mut copy = self.clone();
        let mut index = 0;
        for t in &mut copy.tables {
            if copy.calendars.contains_key(&t.name) {
                continue;
            }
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
                if qualified(&table.name, &header.name) == column {
                    let mut values = Vec::<&Value>::new();
                    for row in &table.rows {
                        if row[j] != Value::Blank && !values.contains(&&row[j]) {
                            values.push(&row[j]);
                            if values.len() == 3 {
                                break;
                            }
                        }
                    }
                    return values;
                }
            }
        }
        vec![]
    }

    pub(in crate::suite) fn generated(mut self) -> GeneratedFixture {
        for table in &mut self.tables {
            if self.calendars.contains_key(&table.name) {
                table.rows.clear();
            }
        }
        GeneratedFixture {
            tables: self.tables,
            allow_orphans: self.allow_orphans,
            calendars: self.calendars,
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
    fn calendar_is_fixed_while_sales_shrink_and_replay() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        let mut generator = Generator::new(&model, 88).unwrap();
        generator
            .inspect(["MAX(Dates[Day]) - 365", "MAX(Dates[Day])"])
            .unwrap();
        let (_, mut data) = generator.generate(0);
        assert!(generator.valid(&mut data));
        let days = data.modern_dates("Dates", "Day", true).unwrap();
        assert_eq!(days.len(), 731);
        assert!(days.contains("2024-02-29"));
        let sales = data.modern_dates("Orders", "Stamp", true).unwrap();
        assert!(sales.is_subset(&days));
        assert!(sales.contains("2023-03-01") && sales.contains("2024-03-01"));
        assert!(!sales.contains("2024-03-02"));
        let reduced = data.subset(|i| i == 0);
        assert_eq!(reduced.variable_rows(), 1);
        let expanded = serde_json::to_value(&reduced).unwrap();
        let mut compact = serde_json::to_value(reduced.generated()).unwrap();
        let replay = Fixtures::parse(&compact.to_string(), &model).unwrap();
        assert_eq!(serde_json::to_value(replay).unwrap(), expanded);
        compact["calendars"]["Dates"]["lastYear"] = 2022.into();
        assert!(Fixtures::parse(&compact.to_string(), &model).is_err());
    }

    #[test]
    fn unique_fact_dates_still_shrink_and_the_shift_operand_gets_the_filters() {
        let text = MODEL.replace("Orders", "Activity").replace(
            "\tcolumn Serial",
            "\tcolumn Created\n\t\tdataType: dateTime\n\t\tisUnique\n\tcolumn Posted\n\t\tdataType: dateTime\n\tcolumn Serial",
        );
        let model = dax_model::load_tmdl([("model.tmdl", text.as_str())]);
        let mut generator = Generator::new(&model, 88).unwrap();
        generator
            .inspect([
                "CALCULATE(SUM(Activity[Amount]), SAMEPERIODLASTYEAR(Dates[Day]))",
                "MAX(Activity[Created]) + MAX(Activity[Posted]) - MAX(Activity[Stamp])",
            ])
            .unwrap();
        let mut columns = vec![];
        generator.prioritize_dates(&mut columns);
        assert_eq!(columns, [qualified("Dates", "Day")]);
        let (_, mut data) = generator.generate(0);
        assert!(generator.valid(&mut data));
        assert_eq!(data.variable_rows(), 4);
        assert_eq!(data.subset(|i| i == 0).variable_rows(), 1);
    }

    #[test]
    fn period_patterns_do_not_replace_blanks_duplicates_or_orphans() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        let mut generator = Generator::new(&model, 88).unwrap();
        generator
            .inspect(["COUNTBLANK(Orders[Stamp])", "0"])
            .unwrap();
        for (i, pattern) in PATTERNS.iter().enumerate() {
            let (name, data) = generator.generate((PERIODS.len() + i) as u32);
            assert_eq!(name, *pattern);
            let orders = data.tables.iter().find(|t| t.name == "Orders").unwrap();
            let stamp = orders
                .columns
                .iter()
                .position(|c| c.name == "Stamp")
                .unwrap();
            match name {
                "blank" => assert_eq!(orders.rows[0][stamp], Value::Blank),
                "duplicate" => assert_eq!(orders.rows[0][stamp], orders.rows[1][stamp]),
                "unmatched" | "outsideCalendar" => {
                    let days = data.modern_dates("Dates", "Day", true).unwrap();
                    assert!(!data.complete_calendar(&model.model, "Dates", "Day", &days));
                }
                _ => {}
            }
        }
    }

    #[test]
    fn boolean_sort_and_surrogate_dates_survive_replay() {
        let text = MODEL.replace("table Orders", "\tcolumn Id\n\t\tdataType: int64\n\tcolumn Weekend\n\t\tdataType: boolean\n\t\tsortByColumn: FlagOrder\n\tcolumn FlagOrder\n\t\tdataType: int64\ntable Orders")
            .replace("column Stamp\n\t\tdataType: dateTime", "column Stamp\n\t\tdataType: int64")
            .replace("toColumn: Dates.Day", "toColumn: Dates.Id");
        let unique = text.replace("isKey", "isUnique");
        let model = dax_model::load_tmdl([("model.tmdl", unique.as_str())]);
        let mut generator = Generator::new(&model, 88).unwrap();
        generator
            .inspect([
                "CALCULATE(SUM(Orders[Amount]), SAMEPERIODLASTYEAR(Dates[Day]))",
                "0",
            ])
            .unwrap();
        let (_, mut data) = generator.generate(0);
        assert!(generator.valid(&mut data));
        let json = serde_json::to_string(&data.generated()).unwrap();
        let mut replay = Fixtures::parse(&json, &model).unwrap();
        assert!(generator.valid(&mut replay));
        let days = replay.modern_dates("Dates", "Day", true).unwrap();
        assert!(replay.complete_calendar(&model.model, "Dates", "Day", &days));
        let marked = dax_model::load_tmdl([("model.tmdl", text.as_str())]);
        assert!(replay.complete_calendar(&marked.model, "Dates", "Day", &days));
        let orders = replay.tables.iter().find(|t| t.name == "Orders").unwrap();
        let stamp = orders
            .columns
            .iter()
            .position(|c| c.name == "Stamp")
            .unwrap();
        assert_eq!(orders.rows[0][stamp], Value::Integer(60));
        assert_eq!(orders.rows[3][stamp], Value::Integer(426));
    }

    #[test]
    fn a_date_relationship_alone_does_not_change_ordinary_search() {
        let model = dax_model::load_tmdl([("model.tmdl", MODEL)]);
        let mut generator = Generator::new(&model, 88).unwrap();
        generator
            .inspect(["SUM(Orders[Amount])", "COUNTROWS(Orders)"])
            .unwrap();
        assert!(generator.dates.is_empty());
        assert_eq!(generator.generate(0).0, "empty");
        assert_eq!(generator.generate(8).1.rows(), 8);
    }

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
        assert!(generator.valid(&mut data.subset(|i| i < dates.len())));
    }

    #[test]
    fn unique_nullable_columns_allow_one_blank_and_tables_can_empty_independently() {
        let model = dax_model::load_tmdl([(
            "model.tmdl",
            "table A
	column Serial
		dataType: int64
		isUnique
table B
	column Id
		dataType: int64
		isKey",
        )]);
        let mut generator = Generator::new(&model, 88).unwrap();
        let (_, mut data) = generator.generate(2);
        assert!(generator.valid(&mut data));
        assert_eq!(data.tables[0].rows[0][0], Value::Blank);
        data.tables[0].rows[1][0] = Value::Blank;
        assert!(!generator.valid(&mut data));
        let shapes: BTreeSet<_> = (11..80)
            .map(|i| {
                let (_, mut data) = generator.generate(i);
                assert!(generator.valid(&mut data));
                (
                    data.tables[0].rows.is_empty(),
                    data.tables[1].rows.is_empty(),
                )
            })
            .collect();
        assert!(shapes.contains(&(true, false)) && shapes.contains(&(false, true)));
    }

    #[test]
    fn calendar_tags_follow_dates_and_repeated_months_have_one_sort_value() {
        let model = dax_model::load_tmdl([(
            "model.tmdl",
            "table Dates
	calendar Periods
		calendarColumnGroup = date
			primaryColumn: Day
		calendarColumnGroup = month
			primaryColumn: Month
		calendarColumnGroup = quarter
			primaryColumn: Quarter
		calendarColumnGroup = year
			primaryColumn: Year
	column Day
		dataType: dateTime
	column Month
		dataType: int64
		sortByColumn: MonthOrder
	column MonthOrder
		dataType: int64
	column Quarter
		dataType: int64
	column Year
		dataType: int64",
        )]);
        let mut generator = Generator::new(&model, 88).unwrap();
        let (_, mut data) = generator.generate(9);
        assert!(generator.valid(&mut data));
        let rows = &mut data.tables[0].rows;
        for (i, (month, quarter, year)) in [(1, (202412, 20244, 2024)), (2, (202501, 20251, 2025))]
        {
            assert_eq!(rows[i][1], Value::Integer(month));
            assert_eq!(rows[i][3], Value::Integer(quarter));
            assert_eq!(rows[i][4], Value::Integer(year));
        }
        rows[1][2] = Value::Integer(99);
        assert!(!generator.valid(&mut data));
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
