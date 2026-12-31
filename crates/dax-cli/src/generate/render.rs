use dax_model::{Measure, Model};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

fn name(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn declaration(out: &mut String, measure: &Measure, tag: &str) -> Result<(), String> {
    let invalid = || format!("Cannot safely encode TMDL for [{}].", measure.name);
    out.push('\n');
    if let Some(description) = &measure.description {
        for line in description.replace("\r\n", "\n").split('\n') {
            if line.contains(['\r', '\0']) {
                return Err(invalid());
            }
            writeln!(out, "\t/// {line}").unwrap();
        }
    }
    let expression = measure.expression.as_ref().ok_or_else(invalid)?;
    writeln!(out, "\tmeasure {} = ```", name(&measure.name)).unwrap();
    for line in expression.text().replace("\r\n", "\n").split('\n') {
        if line.contains(['\r', '\0']) || line.trim() == "```" {
            return Err(invalid());
        }
        writeln!(out, "\t\t\t{line}").unwrap();
    }
    out.push_str("\t\t\t```\n");
    for (key, value) in [
        ("formatString", &measure.format_string),
        ("displayFolder", &measure.display_folder),
    ] {
        if let Some(value) = value {
            if value.contains(['\r', '\n', '\0']) {
                return Err(invalid());
            }
            writeln!(out, "\t\t{key}: \"{}\"", value.replace('"', "\"\"")).unwrap();
        }
    }
    if measure.is_hidden {
        out.push_str("\t\tisHidden\n");
    }
    writeln!(out, "\t\tlineageTag: {tag}").unwrap();
    Ok(())
}

pub(super) fn render(model: &Model, files: &[(String, String)]) -> Result<String, String> {
    let has_variants =
        |table: &dax_model::Table| table.measures.iter().any(|m| m.generated.is_some());
    if !model.tables.iter().any(has_variants) {
        return Ok(String::new());
    }
    let mut ordered = BTreeSet::new();
    let mut tags = BTreeSet::new();
    let mut bases = BTreeMap::new();
    for (_, text) in files {
        let tree = dax_tmdl::parse(text);
        let nested = tree
            .nodes
            .iter()
            .filter(|n| n.is("model"))
            .flat_map(|n| &n.children);
        for node in tree.nodes.iter().chain(nested) {
            if node.is("database")
                && let Some(level) = node.child("compatibilityLevel")
                && level
                    .value()
                    .and_then(|v| v.parse::<u32>().ok())
                    .is_none_or(|n| n < 1540)
            {
                return Err(
                    "Measure lineage tags require compatibility level 1540 or later.".into(),
                );
            }
            if !node.is("table") {
                continue;
            }
            if node.is_ref()
                && let Some(table) = node.name()
            {
                ordered.insert(table.into_owned());
            }
            for m in node.children.iter().filter(|m| m.is("measure")) {
                if let Some(tag) = m.child("lineageTag").and_then(|n| n.value())
                    && let Some(base) = m.name()
                    && !tag.is_empty()
                {
                    tags.insert(tag.to_lowercase());
                    bases.insert(base.to_lowercase(), tag.into_owned());
                }
            }
        }
    }

    let mut out = String::new();
    let mut members = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
    // A partial table can be the first declaration read. Keep unreferenced
    // predecessors ahead of it without adding a competing ref list.
    let last = model
        .tables
        .iter()
        .rposition(|t| has_variants(t) && !ordered.contains(&t.name));
    for (i, table) in model.tables.iter().enumerate() {
        let mut measures: Vec<_> = table
            .measures
            .iter()
            .filter_map(|m| m.generated.as_ref().map(|origin| (m, origin)))
            .collect();
        if measures.is_empty() {
            if last.is_some_and(|end| i < end) && !ordered.contains(&table.name) {
                writeln!(out, "table {}\n", name(&table.name)).unwrap();
            }
            continue;
        }
        measures.sort_by_key(|(m, _)| &m.name);
        writeln!(out, "table {}", name(&table.name)).unwrap();
        for (m, origin) in measures {
            let base = origin.base.to_lowercase();
            let identity = match bases.get(&base) {
                Some(tag) => ("tag", tag),
                None => ("name", &base),
            };
            let key = serde_json::to_vec(&(origin.family.to_lowercase(), identity, &origin.suffix))
                .unwrap();
            let tag = format!("daxwright-{:x}", Sha256::digest(key));
            if !tags.insert(tag.clone()) {
                return Err(format!("Duplicate lineage tag for [{}].", m.name));
            }
            declaration(&mut out, m, &tag)?;
            for perspective in &m.perspectives {
                if !table.include_all_perspectives.contains(perspective) {
                    members
                        .entry(perspective)
                        .or_default()
                        .entry(&table.name)
                        .or_default()
                        .push(&m.name);
                }
            }
        }
        out.push('\n');
    }
    for (perspective, tables) in members {
        writeln!(out, "perspective {}", name(perspective)).unwrap();
        for (table, measures) in tables {
            writeln!(out, "\tperspectiveTable {}", name(table)).unwrap();
            for measure in measures {
                writeln!(out, "\t\tperspectiveMeasure {}", name(measure)).unwrap();
            }
        }
        out.push('\n');
    }
    Ok(out)
}
