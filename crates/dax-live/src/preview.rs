//! Edit-only settings. Resolve IDs before discarding the binding rows. Do not
//! request shared M, provider details, refresh policies or role membership.
use crate::rows::{Id, Rows, raw_id};
use dax_model::{Preview, facts};
use std::collections::BTreeMap;
use xmla_rs::{
    Connection, DiscoverRequest, Rowset, Value,
    tmschema::{self as tm, MetadataRow},
};

type Result<T> = std::result::Result<T, String>;

fn present(id: Option<Id>) -> Option<Id> {
    id.filter(|&n| n != 0)
}

fn required<T>(value: Option<T>, key: &str, field: &str) -> Result<T> {
    value.ok_or_else(|| {
        format!("Cannot read {key}.{field}; check metadata permissions and compatibility level.")
    })
}

fn label<'a>(n: Option<i64>, names: &'a [&str], key: &str, field: &str) -> Result<&'a str> {
    required(n.and_then(|i| names.get(i as usize)).copied(), key, field)
}

#[derive(Default)]
pub(super) struct Extra {
    level: i64,
    settings: Preview,
    contexts: BTreeMap<Id, Option<i64>>,
}

impl Extra {
    pub fn new(level: i64) -> Self {
        Self {
            level,
            ..Self::default()
        }
    }

    // These columns aren't projected by the pinned typed readers. Capture them
    // from the same Discover response, not a second read of the whole model.
    pub fn capture(&mut self, name: &str, set: &Rowset) -> Result<()> {
        self.capture_fields(name, |field| set.column_index(field), &set.rows)
    }

    fn capture_fields(
        &mut self,
        name: &str,
        index: impl Fn(&str) -> Option<usize>,
        rows: &[Vec<Value>],
    ) -> Result<()> {
        let number = |row: &[Value], index| match row.get(index) {
            Some(Value::Integer(n)) => Some(*n),
            _ => None,
        };
        if name == tm::Model::ROWSET {
            required(index("Collation"), "model", "collation")?;
            if self.level >= 1400 {
                required(index("DefaultMeasureID"), "model", "defaultMeasure")?;
            }
            if let [row] = rows {
                self.behavior(
                    "selectionExpressionBehavior",
                    index("SelectionExpressionBehavior").and_then(|i| number(row, i)),
                    1609,
                    &["automatic", "visual", "nonvisual"],
                )?;
            }
        } else {
            for (field, minimum) in [("RelatedColumnDetailsID", 1400), ("AlternateOfID", 1460)] {
                if self.level >= minimum {
                    required(index(field), name, field)?;
                }
            }
            if let Some(i) = index("ExpressionContext") {
                let id = required(index("ID"), name, "ID")?;
                for row in rows {
                    let id = required(row.get(id).and_then(raw_id), name, "ID")?;
                    self.contexts.insert(id, number(row, i));
                }
            }
        }
        Ok(())
    }

    fn behavior(
        &mut self,
        field: &'static str,
        n: Option<i64>,
        minimum: i64,
        names: &[&str],
    ) -> Result<()> {
        match n {
            None if self.level < minimum => {}
            Some(0) => {}
            _ => self
                .settings
                .put("model", field, label(n, names, "model", field)?),
        }
        Ok(())
    }

    pub fn read(
        self,
        c: &mut Connection,
        rows: &Rows,
        check: &impl Fn() -> Result<()>,
    ) -> Result<Preview> {
        self.resolve(rows, &mut Reader { c, check })
    }

    fn resolve(mut self, rows: &Rows, reader: &mut impl Supplemental) -> Result<Preview> {
        let [model] = rows.models.as_slice() else {
            return Err("Cannot read model settings; check metadata permissions.".into());
        };
        self.behavior(
            "valueFilterBehavior",
            model.value_filter_behavior,
            1606,
            &["automatic", "independent", "coalesced"],
        )?;
        let p = &mut self.settings;
        if let Some(text) = &model.collation {
            p.put("model", "collation", text);
        }
        match model.disable_auto_exists {
            None if self.level < 1566 => {}
            None => p.unreadable.push("model.disableAutoExists".into()),
            Some(-1) => {}
            Some(n) => p.put("model", "disableAutoExists", &n.to_string()),
        }
        let tables: BTreeMap<_, _> = rows
            .tables
            .iter()
            .map(|t| (t.id, t.name.as_str()))
            .collect();
        let table = |id| required(tables.get(&id).copied(), "table", "name");
        if let Some(id) = present(model.default_measure_id) {
            let m = required(
                rows.measures.iter().find(|m| m.id == id),
                "model",
                "defaultMeasure",
            )?;
            p.put(
                "model",
                "defaultMeasure",
                &facts::path(&[table(m.table_id)?, &m.name]),
            );
        }
        for t in &rows.tables {
            let key = facts::path(&["table", &t.name]);
            if required(t.show_as_variations_only, &key, "showAsVariationsOnly")? {
                p.put(&key, "showAsVariationsOnly", "true");
            }
        }
        for r in &rows.relationships {
            let key = facts::path(&[
                "relationship",
                required(r.name.as_ref(), "relationship", "name")?,
            ]);
            if required(
                r.rely_on_referential_integrity,
                &key,
                "relyOnReferentialIntegrity",
            )? {
                p.put(&key, "relyOnReferentialIntegrity", "true");
            }
        }
        let mut columns = BTreeMap::new();
        for col in rows.columns.iter().filter(|col| col.type_ != Some(3)) {
            let name = required(
                col.explicit_name
                    .as_deref()
                    .or(col.inferred_name.as_deref()),
                "column",
                "name",
            )?;
            let path = facts::path(&[table(col.table_id)?, name]);
            let key = format!("column|{path}");
            required(col.is_nullable, &key, "isNullable")?;
            required(col.is_unique, &key, "isUnique")?;
            if col.type_ == Some(2) {
                match self.contexts.get(&col.id).copied().flatten() {
                    None if self.level < 1705 => {}
                    Some(1) => {}
                    Some(2) => p.put(&key, "expressionContext", "usercontext"),
                    _ => p.unreadable.push(format!("{key}.expressionContext")),
                }
            }
            columns.insert(col.id, (col.table_id, name, path));
        }
        let column = |id| {
            required(
                columns.get(&id).map(|(_, _, path)| path.as_str()),
                "column",
                "ID",
            )
        };
        let local = |id, owner, key: &str| {
            required(
                columns
                    .get(&id)
                    .filter(|(t, _, _)| *t == owner)
                    .map(|(_, name, _)| *name),
                key,
                "column",
            )
        };
        if self.level >= 1400 {
            reader.sets(p, &tables)?;
        }
        for v in reader.variations()? {
            let key = format!(
                "variation|{}|{}",
                column(v.column_id)?,
                facts::path(&[&v.name])
            );
            p.put(
                &key,
                "isDefault",
                &required(v.is_default, &key, "isDefault")?.to_string(),
            );
            if let Some(id) = present(v.relationship_id) {
                let name = rows
                    .relationships
                    .iter()
                    .find(|r| r.id == id)
                    .and_then(|r| r.name.as_deref());
                p.put(&key, "relationship", required(name, &key, "relationship")?);
            }
            if let Some(id) = present(v.default_hierarchy_id) {
                let h = required(
                    rows.hierarchies.iter().find(|h| h.id == id),
                    &key,
                    "defaultHierarchy",
                )?;
                p.put(
                    &key,
                    "defaultHierarchy",
                    &facts::path(&[table(h.table_id)?, &h.name]),
                );
            }
            if let Some(id) = present(v.default_column_id) {
                p.put(&key, "defaultColumn", column(id)?);
            }
        }
        if rows
            .columns
            .iter()
            .any(|c| present(c.related_column_details_id).is_some())
        {
            let details = reader.details()?;
            let groups = reader.groups()?;
            for c in &rows.columns {
                let Some(id) = present(c.related_column_details_id) else {
                    continue;
                };
                let key = format!("column|{}", column(c.id)?);
                required(
                    details.iter().find(|d| d.id == id && d.column_id == c.id),
                    &key,
                    "relatedColumnDetails",
                )?;
                let mut names = Vec::new();
                for g in groups.iter().filter(|g| g.related_column_details_id == id) {
                    names.push(local(g.grouping_column_id, c.table_id, &key)?);
                }
                names.sort();
                p.put(&key, "groupByColumns", &format!("{names:?}"));
            }
        }
        if rows
            .columns
            .iter()
            .any(|c| present(c.alternate_of_id).is_some())
        {
            let alternates = reader.alternates()?;
            for c in &rows.columns {
                let Some(id) = present(c.alternate_of_id) else {
                    continue;
                };
                let key = format!("column|{}", column(c.id)?);
                let a = required(
                    alternates
                        .iter()
                        .find(|a| a.id == id && a.column_id == c.id),
                    &key,
                    "alternateOf",
                )?;
                if let Some(id) = present(a.base_column_id) {
                    p.put(&key, "baseColumn", column(id)?);
                }
                if let Some(id) = present(a.base_table_id) {
                    p.put(&key, "baseTable", table(id)?);
                }
                p.put(
                    &key,
                    "summarization",
                    label(
                        a.summarization,
                        &["groupby", "sum", "count", "min", "max"],
                        &key,
                        "summarization",
                    )?,
                );
            }
        }
        if !rows.calendars.is_empty() {
            let groups = reader.calendar_groups()?;
            let refs = reader.references()?;
            for g in groups {
                let cal = required(
                    rows.calendars.iter().find(|c| c.id == g.calendar_id),
                    "calendarColumnGroup",
                    "calendar",
                )?;
                let key = facts::path(&["calendar", table(cal.table_id)?, &cal.name]);
                let unit = label(g.time_unit, UNITS, &key, "timeUnit")?;
                let mut primary = None;
                let mut associated = Vec::new();
                for r in refs.iter().filter(|r| r.calendar_column_group_id == g.id) {
                    let name = local(r.column_id, cal.table_id, &key)?;
                    if required(r.is_primary_column, &key, "isPrimaryColumn")? {
                        if primary.replace(name).is_some() {
                            return Err(format!("Ambiguous {key}.primaryColumn."));
                        }
                    } else {
                        associated.push(name.to_owned());
                    }
                }
                p.group(&key, unit, primary.unwrap_or_default(), associated);
            }
        }
        Ok(self.settings)
    }
}

const UNITS: &[&str] = &[
    "unknown",
    "year",
    "semester",
    "semesterofyear",
    "quarter",
    "quarterofyear",
    "quarterofsemester",
    "month",
    "monthofyear",
    "monthofsemester",
    "monthofquarter",
    "week",
    "weekofyear",
    "weekofsemester",
    "weekofquarter",
    "weekofmonth",
    "date",
    "dayofyear",
    "dayofsemester",
    "dayofquarter",
    "dayofmonth",
    "dayofweek",
];

struct Reader<'a> {
    c: &'a mut Connection,
    check: &'a dyn Fn() -> Result<()>,
}

// Project non-exhaustive driver rows at the boundary, as for binding rows.
macro_rules! supplemental {
    ($($method:ident: $name:ident { $($key:ident: $ty:ty),+ $(,)? })+) => {
        $(
            struct $name {
                $($key: $ty,)+
            }
        )+

        trait Supplemental {
            fn sets(&mut self, p: &mut Preview, tables: &BTreeMap<Id, &str>) -> Result<()>;
            $(fn $method(&mut self) -> Result<Vec<$name>>;)+
        }

        impl Supplemental for Reader<'_> {
            fn sets(&mut self, p: &mut Preview, tables: &BTreeMap<Id, &str>) -> Result<()> {
                (self.check)()?;
                let rows = self.c.discover(&DiscoverRequest::new("TMSCHEMA_SETS"))
                    .map_err(|e| crate::failure("TMSCHEMA_SETS", e))?;
                sets(p, tables, |field| rows.column_index(field), &rows.rows)
            }

            $(fn $method(&mut self) -> Result<Vec<$name>> {
                (self.check)()?;
                let rows = self.c.metadata::<tm::$name>()
                    .map_err(|e| crate::failure(tm::$name::ROWSET, e))?;
                Ok(rows.into_iter().map(|row| $name { $($key: row.$key,)+ }).collect())
            })+
        }
    };
}

supplemental! {
    variations: Variation { column_id: Id, name: String, is_default: Option<bool>,
        relationship_id: Option<Id>, default_hierarchy_id: Option<Id>, default_column_id: Option<Id> }
    details: RelatedColumnDetails { id: Id, column_id: Id }
    groups: GroupByColumn { related_column_details_id: Id, grouping_column_id: Id }
    alternates: AlternateOf { id: Id, column_id: Id, base_column_id: Option<Id>,
        base_table_id: Option<Id>, summarization: Option<i64> }
    calendar_groups: CalendarColumnGroup { id: Id, calendar_id: Id, time_unit: Option<i64> }
    references: CalendarColumnReference { calendar_column_group_id: Id, column_id: Id,
        is_primary_column: Option<bool> }
}

fn sets(
    p: &mut Preview,
    tables: &BTreeMap<Id, &str>,
    column: impl Fn(&str) -> Option<usize>,
    rows: &[Vec<Value>],
) -> Result<()> {
    const NAME: &str = "TMSCHEMA_SETS";
    let index = |field| required(column(field), NAME, field);
    let (table, name, expression, dynamic) = (
        index("TableID")?,
        index("Name")?,
        index("Expression")?,
        index("IsDynamic")?,
    );
    for row in rows {
        let (Some(id), Some(Value::Text(name))) = (row.get(table).and_then(raw_id), row.get(name))
        else {
            return Err("Cannot read calculated set name or table.".into());
        };
        let table = required(tables.get(&id), name, "table")?;
        let (Some(Value::Text(text)), Some(Value::Boolean(dynamic))) =
            (row.get(expression), row.get(dynamic))
        else {
            return Err(format!(
                "Cannot read set|{table}|{name} expression or isDynamic."
            ));
        };
        p.calculated_set(table, name, text, *dynamic);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
