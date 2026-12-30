//! Comparable binding-model fields, using the TOM oracle's keys and defaults.

use crate::*;
use alloc::{collections::BTreeMap, format, string::ToString};
use core::fmt::Debug;

type Fields = BTreeMap<String, String>;
pub type Facts = BTreeMap<String, Fields>;

/// Join name components without letting a literal separator change the path.
pub fn path(parts: &[&str]) -> String {
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i != 0 {
            out.push('|');
        }
        for c in part.chars() {
            match c {
                '~' => out.push_str("~0"),
                '|' => out.push_str("~1"),
                _ => out.push(c),
            }
        }
    }
    out
}

/// Decode a single path component after splitting on the unescaped separators.
pub fn unescape(part: &str) -> String {
    part.replace("~1", "|").replace("~0", "~")
}

fn value(fields: &mut Fields, key: &str, text: &str) {
    if !text.is_empty() {
        fields.insert(key.into(), text.into());
    }
}

fn flag(fields: &mut Fields, key: &str, yes: bool) {
    if yes {
        value(fields, key, "true");
    }
}

fn enumeration(fields: &mut Fields, key: &str, item: impl Debug) {
    let mut text = format!("{item:?}");
    text[..1].make_ascii_lowercase();
    value(fields, key, &text);
}

fn expression(fields: &mut Fields, key: &str, body: &Option<Expression>) {
    if let Some(body) = body {
        value(fields, key, body.text());
    }
}

fn named(facts: &mut Facts, key: String) -> Result<&mut Fields, String> {
    use alloc::collections::btree_map::Entry;
    match facts.entry(key) {
        Entry::Vacant(entry) => Ok(entry.insert(Fields::new())),
        Entry::Occupied(entry) => Err(format!("Ambiguous model key: {}", entry.key())),
    }
}

fn endpoint(column: &Option<ColumnRef>) -> String {
    column
        .as_ref()
        .map_or_else(|| "|".into(), |c| path(&[&c.table, &c.column]))
}

pub fn extract(m: &Model) -> Result<Facts, String> {
    let mut facts = Facts::new();
    let f = named(&mut facts, "model".into())?;
    value(f, "name", &m.name);
    value(f, "culture", m.culture.as_deref().unwrap_or_default());
    enumeration(f, "defaultMode", m.default_mode);
    let names: Vec<_> = m.tables.iter().map(|t| t.name.as_str()).collect();
    value(
        named(&mut facts, "order|tables".into())?,
        "value",
        &path(&names),
    );
    for t in &m.tables {
        table(&mut facts, t)?;
    }
    for r in &m.relationships {
        let f = named(&mut facts, path(&["relationship", &r.name]))?;
        value(f, "from", &endpoint(&r.from));
        value(f, "to", &endpoint(&r.to));
        flag(f, "inactive", !r.is_active);
        flag(
            f,
            "bothDirections",
            r.cross_filtering == CrossFiltering::BothDirections,
        );
        flag(
            f,
            "automatic",
            r.cross_filtering == CrossFiltering::Automatic,
        );
        flag(f, "dateOnly", r.date_only);
        if r.from_cardinality != Cardinality::Many {
            enumeration(f, "fromCardinality", r.from_cardinality);
        }
        if r.to_cardinality != Cardinality::One {
            enumeration(f, "toCardinality", r.to_cardinality);
        }
        if r.security_filtering != SecurityFiltering::OneDirection {
            enumeration(f, "security", r.security_filtering);
        }
    }
    for function in &m.functions {
        let f = named(&mut facts, path(&["function", &function.name]))?;
        expression(f, "expression", &function.expression);
        value(
            f,
            "description",
            function.description.as_deref().unwrap_or_default(),
        );
        flag(f, "isHidden", function.is_hidden);
    }
    for role in &m.roles {
        let f = named(&mut facts, path(&["role", &role.name]))?;
        enumeration(f, "permission", role.permission);
        for t in &role.tables {
            let f = named(&mut facts, path(&["tablePermission", &role.name, &t.table]))?;
            expression(f, "expression", &t.filter);
            enumeration(f, "metadata", t.metadata);
            for c in &t.columns {
                let f = named(
                    &mut facts,
                    path(&["columnPermission", &role.name, &t.table, &c.column]),
                )?;
                enumeration(f, "metadata", c.metadata);
            }
        }
    }
    Ok(facts)
}

fn table(facts: &mut Facts, t: &Table) -> Result<(), String> {
    let name = &t.name;
    let f = named(facts, path(&["table", name]))?;
    value(
        f,
        "description",
        t.description.as_deref().unwrap_or_default(),
    );
    flag(f, "isHidden", t.is_hidden);
    flag(f, "isPrivate", t.is_private);
    expression(f, "defaultDetailRows", &t.default_detail_rows);
    let names = |test: fn(&Column) -> bool| {
        let mut names: Vec<_> = t
            .columns
            .iter()
            .filter(|c| test(c))
            .map(|c| c.name.as_str())
            .collect();
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        path(&names)
    };
    value(f, "keys", &names(|c| c.is_key));
    value(
        f,
        "calculatedTableColumns",
        &names(|c| c.is_calculated_table_column),
    );
    for c in &t.columns {
        let f = named(facts, path(&["column", name, &c.name]))?;
        value(
            f,
            "description",
            c.description.as_deref().unwrap_or_default(),
        );
        flag(f, "isHidden", c.is_hidden);
        if let Some(ty) = c.data_type {
            enumeration(f, "dataType", ty);
        }
        value(
            f,
            "sourceColumn",
            c.source_column.as_deref().unwrap_or_default(),
        );
        value(
            f,
            "sortByColumn",
            c.sort_by_column.as_deref().unwrap_or_default(),
        );
        value(
            f,
            "formatString",
            c.format_string.as_deref().unwrap_or_default(),
        );
        value(
            f,
            "displayFolder",
            c.display_folder.as_deref().unwrap_or_default(),
        );
        expression(f, "expression", &c.expression);
    }
    for m in &t.measures {
        let f = named(facts, path(&["measure", name, &m.name]))?;
        value(
            f,
            "description",
            m.description.as_deref().unwrap_or_default(),
        );
        flag(f, "isHidden", m.is_hidden);
        if let Some(ty) = m.data_type {
            enumeration(f, "dataType", ty);
        }
        value(
            f,
            "formatString",
            m.format_string.as_deref().unwrap_or_default(),
        );
        value(
            f,
            "displayFolder",
            m.display_folder.as_deref().unwrap_or_default(),
        );
        expression(f, "expression", &m.expression);
        expression(f, "formatStringDefinition", &m.format_string_definition);
        expression(f, "detailRowsDefinition", &m.detail_rows);
        expression(f, "kpiTarget", &m.kpi_target);
        expression(f, "kpiStatus", &m.kpi_status);
        expression(f, "kpiTrend", &m.kpi_trend);
    }
    for h in &t.hierarchies {
        let f = named(facts, path(&["hierarchy", name, &h.name]))?;
        flag(f, "isHidden", h.is_hidden);
        let levels: Vec<_> = h
            .levels
            .iter()
            .map(|l| {
                let component = |name: &str| path(&[name]).replace('=', "~2");
                format!(
                    "{}={}",
                    component(&l.name),
                    component(l.column.as_deref().unwrap_or_default())
                )
            })
            .collect();
        value(f, "levels", &levels.join("|"));
    }
    for c in &t.calendars {
        named(facts, path(&["calendar", name, &c.name]))?;
    }
    for p in &t.partitions {
        let f = named(facts, path(&["partition", name, &p.name]))?;
        if p.kind != PartitionKind::M {
            enumeration(f, "kind", p.kind);
        }
        if p.mode != Mode::Import {
            enumeration(f, "mode", p.mode);
        }
        expression(f, "expression", &p.expression);
        expression(f, "coverage", &p.coverage);
    }
    if let Some(g) = &t.calculation_group {
        let f = named(facts, path(&["calculationGroup", name]))?;
        value(f, "precedence", &g.precedence.to_string());
        for (key, selection) in [
            ("noSelection", &g.no_selection),
            ("multipleOrEmpty", &g.multiple_or_empty_selection),
        ] {
            if let Some(s) = selection {
                expression(f, key, &s.expression);
                expression(f, &format!("{key}Format"), &s.format_string_definition);
            }
        }
        for (ordinal, i) in g.items.iter().enumerate() {
            let f = named(facts, path(&["calcItem", name, &i.name]))?;
            value(f, "ordinal", &ordinal.to_string());
            value(
                f,
                "description",
                i.description.as_deref().unwrap_or_default(),
            );
            expression(f, "expression", &i.expression);
            expression(f, "formatStringDefinition", &i.format_string_definition);
        }
    }
    Ok(())
}
