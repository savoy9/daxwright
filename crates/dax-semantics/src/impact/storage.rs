use super::{object, table};
use dax_contract::impact::{Dependent, Growth, Increase, Object, ObjectSize, Sizes};
use dax_model::{Model, vpax::Export};
use std::collections::{BTreeMap, BTreeSet};

// An export can predate the definition. Match names, never positions or guessed renames.
fn by_name<T>(items: &BTreeMap<String, T>) -> BTreeMap<String, Option<&T>> {
    let mut names = BTreeMap::new();
    for (name, item) in items {
        names
            .entry(name.to_lowercase())
            .and_modify(|v| *v = None)
            .or_insert(Some(item));
    }
    names
}

fn snapshot(model: &Model, export: &Export) -> BTreeMap<Object, Option<u64>> {
    let mut result = BTreeMap::new();
    let tables = by_name(&export.tables);
    for t in &model.tables {
        let stats = tables.get(&t.name.to_lowercase()).copied().flatten();
        let columns = stats.map(|s| by_name(&s.columns)).unwrap_or_default();
        let mut total = stats
            .filter(|s| s.columns.len() == t.columns.len())
            .map(|_| 0u64);
        for c in &t.columns {
            let bytes = columns
                .get(&c.name.to_lowercase())
                .copied()
                .flatten()
                .and_then(|c| c.total_bytes.as_ref())
                .map(|f| f.value);
            total = total.and_then(|n| n.checked_add(bytes?));
            result.insert(object("column", Some(&t.name), &c.name), bytes);
        }
        result.insert(table(&t.name), total);
    }
    result
}

pub fn sizes(model: &Model, export: &Export, roots: &[Object], dependents: &[Dependent]) -> Sizes {
    let mut involved = BTreeSet::new();
    for o in roots.iter().chain(dependents.iter().map(|d| &d.object)) {
        if let Some(home) = &o.table {
            involved.insert(table(home));
        }
        if matches!(o.kind.as_str(), "table" | "column") {
            involved.insert(o.clone());
        }
    }
    let objects = snapshot(model, export)
        .into_iter()
        .filter(|(o, _)| involved.contains(o))
        .map(|(object, bytes)| ObjectSize { object, bytes })
        .collect();
    Sizes {
        exported_at: export.exported_at.as_deref().map(String::from),
        objects,
    }
}

fn inventory(model: &Model) -> Result<BTreeMap<Object, ObjectSize>, String> {
    let export = model
        .vpax
        .as_ref()
        .filter(|e| e.has_definition)
        .ok_or("--max-growth-bytes requires two VPAX files with Model.bim.")?;
    let mut total =
        (!model.tables.is_empty() && model.tables.len() == export.tables.len()).then_some(0u64);
    let mut result = BTreeMap::new();
    for (object, bytes) in snapshot(model, export) {
        if object.kind == "table" {
            total = total.and_then(|n| n.checked_add(bytes?));
        }
        let mut key = object.clone();
        key.name = key.name.to_lowercase();
        key.table = key.table.map(|t| t.to_lowercase());
        if result.insert(key, ObjectSize { object, bytes }).is_some() {
            return Err("Ambiguous VPAX object names in growth comparison.".into());
        }
    }
    let model = object("model", None, "model");
    result.insert(
        model.clone(),
        ObjectSize {
            object: model,
            bytes: total,
        },
    );
    Ok(result)
}

pub fn growth(before: &Model, current: &Model, limit_bytes: u64) -> Result<Growth, String> {
    let before = inventory(before)?;
    let current = inventory(current)?;
    let mut result = Growth {
        limit_bytes,
        exceeded: Vec::new(),
        unknown: Vec::new(),
    };
    for key in before.keys().chain(current.keys()).collect::<BTreeSet<_>>() {
        let old = before.get(key);
        let new = current.get(key);
        let object = &new.or(old).unwrap().object;
        // Only absence from a complete definition is zero; missing statistics are unknown.
        let bytes = |entry: Option<&ObjectSize>| entry.map_or(Some(0), |s| s.bytes);
        let (Some(before_bytes), Some(current_bytes)) = (bytes(old), bytes(new)) else {
            result.unknown.push(object.clone());
            continue;
        };
        let growth_bytes = current_bytes.saturating_sub(before_bytes);
        if growth_bytes > limit_bytes {
            result.exceeded.push(Increase {
                object: object.clone(),
                before_bytes,
                current_bytes,
                growth_bytes,
            });
        }
    }
    Ok(result)
}
