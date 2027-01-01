//! PBIR definition files, not PBIR-Legacy or the connection in definition.pbir.
use dax_contract::impact::{Analysis, Object, ReportGap, ReportReference, ReportSearch};
use dax_model::{Measure, Model};
use dax_semantics::impact::{ReferenceIndex, filter_tables};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// An empty set is a known, unaffected field. An absent key is a coverage gap.
type Field = (Object, Option<String>);
type Fields = BTreeMap<Field, BTreeSet<(Object, Option<Object>)>>;

fn member(kind: &str, table: &str, name: &str) -> Object {
    Object {
        kind: kind.into(),
        table: Some(table.into()),
        name: name.into(),
    }
}

fn key(o: &Object, level: Option<&str>) -> Field {
    let kind = if o.kind == "reportMeasure" {
        "measure"
    } else {
        &o.kind
    };
    (
        member(
            kind,
            &o.table.as_ref().unwrap().to_lowercase(),
            &o.name.to_lowercase(),
        ),
        level.map(str::to_lowercase),
    )
}

fn index_fields(
    fields: &mut Fields,
    model: &Model,
    affected: &BTreeSet<&Object>,
    selected_table: Option<&Object>,
) {
    let mut causes = BTreeMap::<&str, Vec<&Object>>::new();
    for &object in affected {
        if object.kind == "table" {
            causes.entry(&object.name).or_default().push(object);
        }
        for table in filter_tables(model, object) {
            causes.entry(table).or_default().push(object);
        }
    }
    for t in &model.tables {
        let table_causes = causes.get(t.name.as_str());
        let sort_keys: BTreeMap<_, _> = t
            .columns
            .iter()
            .filter_map(|c| Some((c.name.as_str(), c.sort_by_column.as_deref()?)))
            .collect();
        let mut add = |field: Field, o: &Object, column: Option<&str>| {
            let hits = fields.entry(field).or_default();
            if affected.contains(o) {
                hits.insert((o.clone(), None));
            }
            for &cause in table_causes.into_iter().flatten() {
                if o.kind != "measure" || Some(cause) == selected_table {
                    hits.insert((o.clone(), Some(cause.clone())));
                }
            }
            let sort = column.and_then(|name| sort_keys.get(name).copied());
            for name in column.into_iter().chain(sort) {
                let source = member("column", &t.name, name);
                if source != *o && affected.contains(&source) {
                    hits.insert((o.clone(), Some(source)));
                }
            }
        };
        for c in &t.columns {
            let column = member("column", &t.name, &c.name);
            add(key(&column, None), &column, Some(&c.name));
        }
        let declared: BTreeSet<_> = t.measures.iter().map(|m| m.name.to_lowercase()).collect();
        for m in &t.measures {
            let measure = member("measure", &t.name, &m.name);
            add(key(&measure, None), &measure, None);
            for (suffix, expression) in [
                ("Goal", &m.kpi_target),
                ("Status", &m.kpi_status),
                ("Trend", &m.kpi_trend),
            ] {
                if expression.is_some() {
                    let alias = format!("_{} {suffix}", m.name);
                    if !declared.contains(&alias.to_lowercase()) {
                        add(
                            key(&member("measure", &t.name, &alias), None),
                            &measure,
                            None,
                        );
                    }
                }
            }
        }
        for h in &t.hierarchies {
            let hierarchy = member("hierarchy", &t.name, &h.name);
            for level in &h.levels {
                if let Some(source) = &level.column {
                    add(key(&hierarchy, Some(&level.name)), &hierarchy, Some(source));
                    add(key(&hierarchy, None), &hierarchy, Some(source));
                }
            }
        }
    }
}

pub(super) fn search<'a>(
    paths: BTreeSet<&Path>,
    roots: &'a [Object],
    selected: Option<&Object>,
    versions: impl Iterator<Item = (&'a Model, &'a Analysis)>,
) -> Vec<ReportSearch> {
    let mut fields = Fields::new();
    let mut models = Vec::new();
    let selected_table = selected.filter(|o| o.kind == "table");
    let mut extension_roots = roots.to_vec();
    for (model, analysis) in versions {
        let affected = roots
            .iter()
            .chain(analysis.dependents.iter().map(|d| &d.object))
            .collect();
        index_fields(&mut fields, model, &affected, selected_table);
        // Selecting a table includes its measures even when referenced without
        // a qualifier. Comparisons already have roots for added/removed measures.
        if let Some(table) = selected_table
            && let Some(t) = model.tables.iter().find(|t| t.name == table.name)
        {
            extension_roots.extend(
                t.measures
                    .iter()
                    .map(|m| member("measure", &t.name, &m.name)),
            );
        }
        models.push(model);
    }
    paths
        .into_iter()
        .map(|path| {
            let mut report = ReportSearch {
                path: path.display().to_string(),
                ..Default::default()
            };
            if let Err(reason) = read(path, &mut report, fields.clone(), &models, &extension_roots)
            {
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
    models: &[&Model],
    roots: &[Object],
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
        let metadata = dir
            .symlink_metadata()
            .map_err(|e| format!("Expected a PBIR definition folder: {e}"))?;
        if !metadata.is_dir() || crate::is_link(&metadata) {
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
    let mut declared_pages = BTreeSet::new();
    let mut defined_pages = BTreeSet::new();
    let metadata = folder.join("pages").join("pages.json");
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
        if file == metadata {
            if let Some(order) = value.get("pageOrder") {
                match Vec::<String>::deserialize(order) {
                    Ok(names) => declared_pages.extend(names),
                    Err(e) => gap(report, &file, format!("Invalid pageOrder: {e}")),
                }
            }
            if let Some(active) = value.get("activePageName") {
                if let Some(name) = active.as_str() {
                    declared_pages.insert(name.to_owned());
                } else {
                    gap(report, &file, "Invalid activePageName.");
                }
            }
            continue;
        }
        if relative == Path::new("reportExtensions.json") {
            match serde_json::from_value(value) {
                Ok(ext) => extensions(ext, &file, report, &mut fields, models, roots),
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
            && relative.components().count() == 3
        {
            match value["name"].as_str() {
                Some(name) if !name.is_empty() => {
                    defined_pages.insert(name.to_owned());
                }
                _ => gap(report, &file, "Missing PBIR page name."),
            }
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
        for (field, level) in found {
            let Some(hits) = fields.get(&key(&field, level.as_deref())) else {
                gap(
                    report,
                    &file,
                    format!(
                        "Cannot resolve {} {}[{}] level {:?} in the supplied models.",
                        field.kind,
                        field.table.as_deref().unwrap(),
                        field.name,
                        level
                    ),
                );
                continue;
            };
            for (target, cause) in hits {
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
                    level: level.clone(),
                    affected_by: cause.clone(),
                });
            }
        }
    }
    for name in declared_pages.difference(&defined_pages) {
        gap(
            report,
            &metadata,
            format!("Missing page.json for declared page {name:?}."),
        );
    }
    Ok(())
}

// Semantic queries use a local From alias; standalone fields carry Entity directly.
fn scan(value: &Value, sources: &Value, found: &mut BTreeSet<Field>) -> bool {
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
                // Process a hierarchy level together with its hierarchy, not as
                // a whole hierarchy (which would include unrelated levels).
                if matches!(
                    name.as_str(),
                    "Measure"
                        | "Column"
                        | "PropertyVariationSource"
                        | "Hierarchy"
                        | "HierarchyLevel"
                ) && !child.is_string()
                    && child.get("projections").is_none()
                {
                    let (field, level) = if name == "HierarchyLevel" {
                        let Some(level) = child["Level"].as_str() else {
                            complete = false;
                            continue;
                        };
                        (&child["Expression"]["Hierarchy"], Some(level.to_owned()))
                    } else {
                        (child, None)
                    };
                    if field["Expression"].get("PropertyVariationSource").is_some() {
                        complete &= scan(&field["Expression"], sources, found);
                        continue;
                    }
                    let source = &field["Expression"]["SourceRef"];
                    let entity = source["Entity"].as_str().or_else(|| {
                        let alias = source["Source"].as_str()?;
                        sources.as_array()?.iter().find(|s| s["Name"] == alias)?["Entity"].as_str()
                    });
                    let (kind, property) = match name.as_str() {
                        "Hierarchy" | "HierarchyLevel" => ("hierarchy", "Hierarchy"),
                        "Measure" => ("measure", "Property"),
                        _ => ("column", "Property"),
                    };
                    if let (Some(table), Some(property)) = (entity, field[property].as_str()) {
                        found.insert((member(kind, table, property), level));
                    } else {
                        complete = false;
                    }
                    continue;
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
    models: &[&Model],
    roots: &[Object],
) {
    let mut unresolved: BTreeSet<_> = ext
        .entities
        .iter()
        .flat_map(|entity| entity.measures.iter().map(|m| m.name.as_str()))
        .collect();
    // Reuse the model index for KPI aliases, function calls and whole-table reads.
    for &base in models {
        let mut extended = base.clone();
        extended.vpax = None;
        let mut local = BTreeSet::new();
        let mut hosted = Vec::new();
        for entity in &ext.entities {
            if let Some(t) = extended
                .tables
                .iter_mut()
                .find(|t| t.name.to_lowercase() == entity.name.to_lowercase())
            {
                // Report measures need their home table even for constant DAX.
                // A partition edit alone doesn't change that association.
                let home = roots.iter().find(|o| {
                    o.kind == "table"
                        && o.name == t.name
                        && (models.len() == 1
                            || models
                                .iter()
                                .any(|m| !m.tables.iter().any(|x| x.name == t.name)))
                });
                for m in &entity.measures {
                    let object = member("measure", &t.name, &m.name);
                    let hits = fields.entry(key(&object, None)).or_default();
                    // A local declaration shadows generated KPI aliases, whose
                    // hits name the owning measure rather than the field.
                    let name = m.name.to_lowercase();
                    hits.retain(|(target, _)| target.name.to_lowercase() == name);
                    if let Some(table) = home {
                        let owner = member("reportMeasure", &t.name, &m.name);
                        hits.insert((owner, Some(table.clone())));
                        hosted.push(object.clone());
                        report.references.push(ReportReference {
                            path: path.display().to_string(),
                            page: None,
                            visual: None,
                            report_measure: Some(m.name.clone()),
                            target: table.clone(),
                            level: None,
                            affected_by: None,
                        });
                    }
                    local.insert(object);
                    t.measures.push(Measure {
                        name: m.name.clone(),
                        expression: Some(m.expression.clone().into()),
                        ..Default::default()
                    });
                }
            }
        }
        let index = ReferenceIndex::new(&extended);
        let mut analysis = index.dependents(roots);
        // Trace callers separately: roots are excluded from their own dependents.
        if !hosted.is_empty() {
            analysis
                .dependents
                .extend(index.dependents(&hosted).dependents);
        }
        for object in &local {
            if !analysis.not_analysed.iter().any(|g| &g.object == object) {
                unresolved.remove(object.name.as_str());
            }
        }
        for d in analysis
            .dependents
            .into_iter()
            .filter(|d| local.contains(&d.object))
        {
            let via_home = hosted.contains(&d.object);
            let mut owner = d.object;
            owner.kind = "reportMeasure".into();
            if !via_home {
                fields
                    .entry(key(&owner, None))
                    .or_default()
                    .insert((owner.clone(), None));
            }
            for reference in d.references {
                let mut target = reference.target;
                if local.contains(&target) {
                    target.kind = "reportMeasure".into();
                }
                report.references.push(ReportReference {
                    path: path.display().to_string(),
                    page: None,
                    visual: None,
                    report_measure: Some(owner.name.clone()),
                    target,
                    level: None,
                    affected_by: None,
                });
            }
        }
    }
    for name in unresolved {
        gap(
            report,
            path,
            format!("Could not fully bind report measure [{name}]."),
        );
    }
}
