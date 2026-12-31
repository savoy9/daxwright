//! PBIR definition files, not PBIR-Legacy or the connection in definition.pbir.
use dax_contract::impact::{Object, ReportGap, ReportReference, ReportSearch};
use dax_model::{Measure, Model};
use dax_semantics::{SourceKind, Target, bind};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

type Fields = BTreeMap<Object, Object>;

fn key(kind: &str, table: &str, name: &str) -> Object {
    Object {
        kind: kind.into(),
        table: Some(table.to_lowercase()),
        name: name.to_lowercase(),
    }
}

pub(super) fn search<'a>(
    paths: BTreeSet<&Path>,
    targets: impl Iterator<Item = &'a Object>,
    model: &Model,
    before: Option<&Model>,
) -> Vec<ReportSearch> {
    let mut fields = Fields::new();
    for target in targets {
        if let Some(table) = &target.table
            && matches!(target.kind.as_str(), "column" | "measure")
        {
            fields.insert(key(&target.kind, table, &target.name), target.clone());
        }
    }
    paths
        .into_iter()
        .map(|path| {
            let mut report = ReportSearch {
                path: path.display().to_string(),
                ..Default::default()
            };
            if let Err(reason) = read(path, &mut report, fields.clone(), model, before) {
                gap(&mut report, path, reason);
            }
            report.references.sort();
            report.references.dedup();
            report
        })
        .collect()
}

fn gap(report: &mut ReportSearch, path: &Path, reason: impl ToString) {
    report.not_analysed.push(ReportGap {
        path: path.display().to_string(),
        reason: reason.to_string(),
    });
}

fn read(
    path: &Path,
    report: &mut ReportSearch,
    mut fields: Fields,
    model: &Model,
    before: Option<&Model>,
) -> Result<(), String> {
    let folder = if path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("definition"))
    {
        path.to_owned()
    } else {
        path.join("definition")
    };
    for dir in [path, &folder] {
        if !dir
            .symlink_metadata()
            .map_err(|e| format!("Expected a PBIR definition folder: {e}"))?
            .is_dir()
        {
            return Err("Expected a regular PBIR definition folder.".into());
        }
    }
    let mut files = Vec::new();
    if let Err(e) = crate::visit_files(&folder, "json", &mut |p| {
        files.push(p.to_owned());
        Ok(())
    }) {
        gap(report, &folder, e);
    }
    if !files.contains(&folder.join("report.json")) {
        gap(
            report,
            &folder.join("report.json"),
            "Missing PBIR report.json.",
        );
    }
    let mut pages = BTreeMap::new();
    // Read extensions first, then page names before the visuals beneath them.
    files.sort_by_key(|p| {
        (
            p.file_name().unwrap() != "reportExtensions.json",
            p.components().count(),
        )
    });
    for file in files {
        let json = crate::read_text(&file)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
                    .map_err(|e| e.to_string())
            });
        let value = match json {
            Ok(v) if v.is_object() => v,
            Ok(_) => {
                gap(report, &file, "Expected a PBIR object.");
                continue;
            }
            Err(e) => {
                gap(report, &file, e);
                continue;
            }
        };
        report.files += 1;
        let relative = file.strip_prefix(&folder).unwrap();
        if relative == Path::new("reportExtensions.json") {
            match serde_json::from_value(value) {
                Ok(ext) => extensions(ext, &file, report, &mut fields, model, before),
                Err(e) => gap(report, &file, e),
            }
            continue;
        }
        let page = relative
            .strip_prefix("pages")
            .ok()
            .and_then(|p| p.parent()?.iter().next());
        if let Some(id) = page
            && relative.ends_with("page.json")
        {
            pages.insert(
                id.to_owned(),
                value["displayName"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| id.to_string_lossy().into_owned()),
            );
        }
        let visual = relative.parent().and_then(|dir| {
            if dir.parent()?.ends_with("visuals") {
                Some(
                    value["name"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| dir.file_name().unwrap().to_string_lossy().into_owned()),
                )
            } else {
                None
            }
        });
        let mut found = BTreeSet::new();
        if !scan(&value, &Value::Null, &mut found) {
            gap(
                report,
                &file,
                "Unresolved PBIR field or unsupported native expression.",
            );
        }
        for field in found {
            if let Some(target) = fields.get(&field) {
                report.references.push(ReportReference {
                    path: file.display().to_string(),
                    page: page.map(|id| {
                        pages
                            .get(id)
                            .cloned()
                            .unwrap_or_else(|| id.to_string_lossy().into_owned())
                    }),
                    visual: visual.clone(),
                    report_measure: None,
                    target: target.clone(),
                });
            }
        }
    }
    Ok(())
}

// Semantic queries use a local From alias; standalone fields carry Entity directly.
fn scan(value: &Value, sources: &Value, found: &mut BTreeSet<Object>) -> bool {
    let sources = value.get("From").unwrap_or(sources);
    let mut complete = true;
    match value {
        Value::Array(items) => {
            for item in items {
                complete &= scan(item, sources, found);
            }
        }
        Value::Object(map) => {
            for (name, child) in map {
                if matches!(
                    name.as_str(),
                    "NativeColumn" | "NativeMeasure" | "NativeVisualCalculation"
                ) {
                    complete = false;
                }
                // A visual's role can itself be named Column or Measure.
                if matches!(
                    name.as_str(),
                    "Measure" | "Column" | "PropertyVariationSource"
                ) && (child.get("Expression").is_some() || child.get("Property").is_some())
                {
                    let source = &child["Expression"]["SourceRef"];
                    let entity = source["Entity"].as_str().or_else(|| {
                        let alias = source["Source"].as_str()?;
                        sources.as_array()?.iter().find(|s| s["Name"] == alias)?["Entity"].as_str()
                    });
                    if let (Some(table), Some(property)) = (entity, child["Property"].as_str()) {
                        let kind = if name == "Measure" {
                            "measure"
                        } else {
                            "column"
                        };
                        found.insert(key(kind, table, property));
                    } else {
                        complete = false;
                    }
                }
                complete &= scan(child, sources, found);
            }
        }
        _ => {}
    }
    complete
}

#[derive(Deserialize)]
struct Extensions {
    #[serde(default)]
    entities: Vec<Entity>,
}

#[derive(Deserialize)]
struct Entity {
    name: String,
    #[serde(default)]
    measures: Vec<Extension>,
}

#[derive(Deserialize)]
struct Extension {
    name: String,
    expression: String,
}

fn extensions(
    ext: Extensions,
    path: &Path,
    report: &mut ReportSearch,
    fields: &mut Fields,
    model: &Model,
    before: Option<&Model>,
) {
    let mut unresolved: BTreeSet<_> = ext
        .entities
        .iter()
        .flat_map(|entity| entity.measures.iter().map(|m| m.name.as_str()))
        .collect();
    let mut affected = Fields::new();
    for base in std::iter::once(model).chain(before) {
        let mut uses = BTreeMap::<Object, BTreeSet<Object>>::new();
        let mut extended = base.clone();
        for entity in &ext.entities {
            if let Some(t) = extended
                .tables
                .iter_mut()
                .find(|t| t.name.to_lowercase() == entity.name.to_lowercase())
            {
                t.measures.extend(entity.measures.iter().map(|m| Measure {
                    name: m.name.clone(),
                    ..Default::default()
                }));
            }
        }
        for entity in &ext.entities {
            for m in &entity.measures {
                let owner = Object {
                    kind: "reportMeasure".into(),
                    table: Some(entity.name.clone()),
                    name: m.name.clone(),
                };
                let b = bind(
                    &extended,
                    &m.expression,
                    SourceKind::Measure,
                    Some(&entity.name),
                );
                if b.syntax.diagnostics.is_empty()
                    && b.diagnostics.is_empty()
                    && extended
                        .tables
                        .iter()
                        .any(|t| t.name.to_lowercase() == entity.name.to_lowercase())
                {
                    unresolved.remove(m.name.as_str());
                }
                for r in b.syntax.references(&m.expression) {
                    let target = match b.target(r.node) {
                        Some(Target::Measure(id)) => key("measure", &id.table, &id.name),
                        Some(Target::Column { table, name }) => key("column", table, name),
                        _ => continue,
                    };
                    uses.entry(target).or_default().insert(owner.clone());
                }
            }
        }
        // Never join edges across model versions.
        let mut pending: Vec<_> = uses
            .keys()
            .filter_map(|key| fields.get(key).map(|o| (key.clone(), o.clone())))
            .collect();
        while let Some((field, target)) = pending.pop() {
            for owner in uses.remove(&field).into_iter().flatten() {
                report.references.push(ReportReference {
                    path: path.display().to_string(),
                    page: None,
                    visual: None,
                    report_measure: Some(owner.name.clone()),
                    target: target.clone(),
                });
                let id = key("measure", owner.table.as_ref().unwrap(), &owner.name);
                affected.insert(id.clone(), owner.clone());
                pending.push((id, owner));
            }
        }
    }
    fields.extend(affected);
    for name in unresolved {
        gap(
            report,
            path,
            format!("Could not fully bind report measure [{name}]."),
        );
    }
}
