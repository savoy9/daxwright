//! Expand the same compact, whole-year scaffold for search and fixture replay.
use super::{Fixtures, ScalarType, Value, generate::value};
use chrono::{Datelike, Days, NaiveDate};
use dax_contract::CalendarField;
use dax_model::{CrossFiltering, Model};
use std::collections::BTreeSet;

pub(in crate::suite) fn selections(column: &str) -> [String; 5] {
    let range = |start, end| format!(r#"{column} >= dt"{start}" && {column} <= dt"{end}""#);
    [
        format!(r#"{column} = dt"2024-03-01""#),
        range("2024-03-01", "2024-03-31"),
        range("2024-01-01", "2024-06-15"),
        format!(r#"{column} = dt"2024-02-29""#),
        format!(r#"{column} = dt"2024-12-31""#),
    ]
}

pub(super) fn period(field: CalendarField, date: NaiveDate) -> i64 {
    let year = i64::from(date.year());
    match field {
        CalendarField::Year => year,
        CalendarField::YearQuarter => year * 10 + i64::from(date.month0() / 3 + 1),
        CalendarField::YearMonth => year * 100 + i64::from(date.month()),
        _ => unreachable!("only period tags have a period number"),
    }
}

impl Fixtures {
    pub(in crate::suite) fn calendar_filters(&self) -> BTreeSet<String> {
        self.tables
            .iter()
            .filter(|t| self.calendars.contains_key(&t.name))
            .flat_map(|t| {
                t.columns
                    .iter()
                    .filter(|c| c.ty == ScalarType::DateTime)
                    .flat_map(|c| selections(&crate::plan::qualified(&t.name, &c.name)))
            })
            .collect()
    }

    pub(super) fn expand_calendars(&mut self) -> Result<(), String> {
        let mut cells = 1_000_000usize;
        for (name, calendar) in &self.calendars {
            let table = self
                .tables
                .iter_mut()
                .find(|t| &t.name == name)
                .ok_or_else(|| format!("{name}: missing calendar table."))?;
            if self.partial
                || !table.rows.is_empty()
                || calendar.columns.len() != table.columns.len()
                || !calendar.columns.contains(&CalendarField::Day)
                || calendar.first_year < 1901
                || calendar.last_year > 9998
                || calendar.first_year > calendar.last_year
            {
                return Err(format!(
                    "{name}: expected an empty, complete calendar table with a day and whole years in 1901-9998."
                ));
            }
            let start = NaiveDate::from_ymd_opt(calendar.first_year.into(), 1, 1).unwrap();
            let end = NaiveDate::from_ymd_opt(i32::from(calendar.last_year) + 1, 1, 1).unwrap();
            let count = (end - start).num_days() as usize;
            cells = cells
                .checked_sub(count.saturating_mul(table.columns.len()))
                .ok_or("Calendars can supply at most 1,000,000 cells.")?;
            for (column, field) in table.columns.iter().zip(&calendar.columns) {
                if (column.ty == ScalarType::DateTime) != (*field == CalendarField::Day)
                    || column.ty == ScalarType::Variant
                {
                    return Err(format!(
                        "{name}[{}]: invalid calendar field type.",
                        column.name
                    ));
                }
            }
            for i in 0..count {
                let date = start + Days::new(i as u64);
                table.rows.push(
                    table
                        .columns
                        .iter()
                        .zip(&calendar.columns)
                        .map(|(column, field)| match field {
                            CalendarField::Day => Value::DateTime(format!("{date}T00:00:00")),
                            CalendarField::Ordinal => value(column.ty, i as i64 + 1),
                            CalendarField::Parity => value(column.ty, (i as i64 + 1) % 2),
                            _ => value(column.ty, period(*field, date)),
                        })
                        .collect(),
                );
            }
        }
        Ok(())
    }

    // Unlike an arbitrary date key, the expanded range has no missing dates.
    // Check actual foreign keys too: allowOrphans isn't proof of a blank row.
    pub(in crate::suite) fn complete_calendar(
        &self,
        model: &Model,
        table: &str,
        column: &str,
        dates: &BTreeSet<&str>,
    ) -> bool {
        let Some(calendar) = self.calendars.get(table) else {
            return false;
        };
        model.relationships.iter().all(|r| {
            let (Some(to), Some(from)) = (&r.to, &r.from) else {
                return false;
            };
            if from.table == table {
                return false;
            }
            if to.table != table {
                return true;
            }
            if r.cross_filtering != CrossFiltering::OneDirection {
                return false;
            }
            let Some(fact) = self.tables.iter().find(|t| t.name == from.table) else {
                return false;
            };
            let Some(i) = fact.columns.iter().position(|c| c.name == from.column) else {
                return false;
            };
            if to.column == column {
                return fact.rows.iter().all(|row| {
                    matches!(&row[i], Value::DateTime(s)
                        if s.strip_suffix("T00:00:00").is_some_and(|d| dates.contains(d)))
                });
            }
            // A surrogate relationship does not itself mark the date column.
            let marked = model.tables.iter().any(|t| {
                t.name == table
                    && t.columns
                        .iter()
                        .any(|c| c.name == column && (c.is_key || c.is_unique))
            });
            let ordinal = self
                .tables
                .iter()
                .find(|t| t.name == table)
                .is_some_and(|t| {
                    t.columns.iter().zip(&calendar.columns).any(|(c, rule)| {
                        c.name == to.column
                            && c.ty == ScalarType::Integer
                            && *rule == CalendarField::Ordinal
                    })
                });
            marked && ordinal && fact.rows.iter().all(|row| {
                matches!(row[i], Value::Integer(n) if (1..=dates.len() as i64).contains(&n))
            })
        })
    }
}
