use crate::{String, Vec, facts::Facts};
use alloc::{collections::BTreeMap, format};

#[derive(Clone, Debug)]
pub struct CalendarGroup {
    pub unit: String,
    pub primary: String,
    pub associated: Vec<String>,
}

/// Supplemental, name-keyed query settings. Source definitions stay out.
#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub fields: Facts,
    pub unreadable: Vec<String>,
    /// Resolved references, before formatting them for structural comparison.
    pub calendar_groups: BTreeMap<String, Vec<CalendarGroup>>,
}

impl Preview {
    pub fn put(&mut self, object: &str, field: &str, value: &str) {
        let fields = self.fields.entry(object.into()).or_default();
        if fields.insert(field.into(), value.into()).is_some() {
            self.unreadable
                .push(format!("{object}.{field} (ambiguous)"));
        }
    }

    pub fn group(&mut self, object: &str, unit: &str, primary: &str, mut associated: Vec<String>) {
        associated.sort();
        self.put(
            object,
            &format!("calendarColumnGroup.{unit}"),
            &format!("{primary:?}{associated:?}"),
        );
        self.calendar_groups
            .entry(object.into())
            .or_default()
            .push(CalendarGroup {
                unit: unit.into(),
                primary: primary.into(),
                associated,
            });
    }

    pub fn calculated_set(&mut self, table: &str, name: &str, expression: &str, dynamic: bool) {
        let key = crate::facts::path(&["set", table, name]);
        if expression.trim().is_empty() {
            self.unreadable.push(format!("{key}.expression"));
        }
        self.put(&key, "expression", &expression.replace("\r\n", "\n"));
        if dynamic {
            self.put(&key, "isDynamic", "true");
        }
    }
}
