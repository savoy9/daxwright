use super::{Model, Object, object, table};
use dax_contract::impact::{Change, ChangeKind};
use dax_model::facts::{self, Facts};
use std::collections::{BTreeMap, BTreeSet};

/// Compare loaded properties, not paths, declaration positions or file order.
/// Partitions and group settings describe the table that DAX can reference.
pub fn changes(before: &Model, current: &Model) -> Result<Vec<Change>, String> {
    let before = properties(before)?;
    let current = properties(current)?;
    let objects: BTreeSet<_> = before.keys().chain(current.keys()).collect();
    Ok(objects
        .into_iter()
        .filter_map(|key| {
            let change = match (before.get(key), current.get(key)) {
                (None, Some(_)) => ChangeKind::Added,
                (Some(_), None) => ChangeKind::Removed,
                (Some(a), Some(b)) if a != b => ChangeKind::Modified,
                _ => return None,
            };
            Some(Change {
                object: key.clone(),
                change,
            })
        })
        .collect())
}

fn properties(model: &Model) -> Result<BTreeMap<Object, Facts>, String> {
    let mut facts = facts::extract(model)?;
    if let Some(preview) = &model.preview {
        if let Some(field) = preview.unreadable.first() {
            return Err(format!(
                "Cannot compare unreadable model property: {field}."
            ));
        }
        for (key, fields) in &preview.fields {
            facts.entry(key.clone()).or_default().extend(fields.clone());
        }
    }
    let mut result = BTreeMap::<Object, Facts>::new();
    for (key, mut fields) in facts {
        // TOM fact keys separate parent and child names with '|'. Do not
        // guess which object changed if a composite key is ambiguous.
        let parts: Vec<_> = key.split('|').collect();
        let owner = match parts.as_slice() {
            ["order", "tables"] => continue,
            ["model"] => object("model", None, "model"),
            ["calculationGroup", t] | ["partition", t, _] => table(t),
            ["tablePermission", role, t] | ["columnPermission", role, t, _] => {
                object("role", Some(t), role)
            }
            ["calcItem", t, name] => object("calculationItem", Some(t), name),
            ["variation", t, column, _] => object("column", Some(t), column),
            [
                kind @ ("column" | "measure" | "hierarchy" | "calendar" | "set"),
                t,
                name,
            ] => object(kind, Some(t), name),
            [
                kind @ ("table" | "role" | "relationship" | "function"),
                name,
            ] => object(kind, None, name),
            _ => return Err(format!("Cannot compare ambiguous model key: {key}.")),
        };
        for value in fields.values_mut() {
            if value.contains("\r\n") {
                *value = value.replace("\r\n", "\n");
            }
        }
        result.entry(owner).or_default().insert(key, fields);
    }
    Ok(result)
}
