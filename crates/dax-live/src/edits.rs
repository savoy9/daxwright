use crate::{LiveModel, availability_note};
use dax_model::{Expression, Load, Model, PartitionKind, facts};
use dax_semantics::{Bindings, SourceKind, Target, bind_expression, bind_model};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;

fn source_backed(kind: PartitionKind) -> bool {
    match kind {
        PartitionKind::Calculated => false,
        PartitionKind::Query
        | PartitionKind::None
        | PartitionKind::M
        | PartitionKind::Entity
        | PartitionKind::PolicyRange
        | PartitionKind::Inferred
        | PartitionKind::Parquet => true,
    }
}

fn preview_facts(model: &Model) -> Result<facts::Facts, String> {
    let mut facts = comparable(model)?;
    facts
        .get_mut("model")
        .expect("extracted model")
        .remove("defaultMode");
    for t in &model.tables {
        // Refresh can replace a single folder partition with many service ranges.
        for p in &t.partitions {
            if source_backed(p.kind) {
                facts.remove(&facts::path(&["partition", &t.name, &p.name]));
            }
        }
        // Calculated table columns map to the output of a DAX expression.
        if t.calculation_group.is_none() {
            for c in &t.columns {
                if !c.is_calculated_table_column && c.expression.is_none() {
                    facts
                        .get_mut(&facts::path(&["column", &t.name, &c.name]))
                        .expect("extracted column")
                        .remove("sourceColumn");
                }
            }
        }
    }
    Ok(facts)
}

fn comparable(model: &Model) -> Result<facts::Facts, String> {
    let mut facts = facts::extract(model)?;
    facts.remove("order|tables");
    for t in &model.tables {
        for p in &t.partitions {
            if p.kind == PartitionKind::M {
                facts
                    .get_mut(&facts::path(&["partition", &t.name, &p.name]))
                    .expect("extracted partition")
                    .remove("expression");
            }
        }
        for c in &t.columns {
            let key = facts::path(&["column", &t.name, &c.name]);
            let fields = facts.get_mut(&key).expect("extracted column");
            if c.is_unique {
                fields.insert("isUnique".into(), "true".into());
            }
            if c.is_nullable == Some(false) {
                fields.insert("isNullable".into(), "false".into());
            }
        }
    }
    for text in facts.values_mut().flat_map(|fields| fields.values_mut()) {
        if text.contains("\r\n") {
            *text = text.replace("\r\n", "\n");
        }
    }
    Ok(facts)
}

pub(crate) enum Difference {
    Live(String),
    New(String),
    Field(String, String),
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Live(key) => write!(f, "{key}: live only"),
            Self::New(key) => write!(f, "{key}: TMDL only"),
            Self::Field(key, field) => write!(f, "{key}.{field}"),
        }
    }
}

#[cfg(test)]
pub(crate) fn differences(expected: &Model, actual: &Model) -> Result<Vec<Difference>, String> {
    Ok(compare(comparable(expected)?, comparable(actual)?))
}

fn compare(expected: facts::Facts, mut actual: facts::Facts) -> Vec<Difference> {
    let mut changes = Vec::new();
    for (key, a) in expected {
        let Some(mut b) = actual.remove(&key) else {
            changes.push(Difference::New(key));
            continue;
        };
        if (key.starts_with("measure|") || key.starts_with("column|"))
            && a.contains_key("expression")
            && !a.contains_key("dataType")
        {
            b.remove("dataType");
        }
        for field in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            if a.get(field) != b.get(field) {
                changes.push(Difference::Field(key.clone(), field.clone()));
            }
        }
    }
    changes.extend(actual.into_keys().map(Difference::Live));
    changes
}

fn check_settings(folder: &Model, live: &Model) -> Result<(), String> {
    let expected = folder
        .preview
        .as_ref()
        .ok_or("Missing TMDL edit metadata.")?;
    let actual = live.preview.as_ref().ok_or("Missing live edit metadata.")?;
    if let Some(object) = expected.unreadable.iter().chain(&actual.unreadable).next() {
        return Err(format!("Cannot compare {object}."));
    }
    for (side, other) in [(expected, actual), (actual, expected)] {
        for (key, fields) in &side.fields {
            let opposite = other.fields.get(key);
            for (field, value) in fields {
                if opposite.and_then(|f| f.get(field)) != Some(value) {
                    return Err(format!(
                        "Structural difference: {key}.{field}. A query cannot override this setting."
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) struct Definition<'a> {
    pub table: Option<&'a str>,
    pub name: &'a str,
    pub body: &'a Expression,
}

/// Query-scoped replacements reusable across queries on the same live model.
#[derive(Default)]
pub struct Edits<'a> {
    pub(crate) definitions: Vec<Definition<'a>>,
    pub(crate) warning: Option<String>,
    pub(crate) model_names: HashSet<String>,
}

impl<'a> Edits<'a> {
    fn reserve_names(&mut self, model: &Model) {
        for table in &model.tables {
            self.model_names.insert(table.name.to_lowercase());
            self.model_names
                .extend(table.columns.iter().map(|c| c.name.to_lowercase()));
            for m in &table.measures {
                self.model_names.insert(m.name.to_lowercase());
                for (suffix, body) in [
                    ("goal", &m.kpi_target),
                    ("status", &m.kpi_status),
                    ("trend", &m.kpi_trend),
                ] {
                    if body.is_some() {
                        self.model_names
                            .insert(format!("_{} {suffix}", m.name.to_lowercase()));
                    }
                }
            }
        }
    }

    /// A compiler without a function catalog needs the model functions in DEFINE.
    pub fn model_functions(model: &'a Model) -> Result<Self, String> {
        let mut edits = Self::default();
        edits.reserve_names(model);
        for f in &model.functions {
            if !edits.model_names.insert(f.name.to_lowercase()) {
                return Err("Duplicate model function.".into());
            }
            edits.definitions.push(Definition {
                table: None,
                name: &f.name,
                body: f.expression.as_ref().ok_or("Missing function body.")?,
            });
        }
        Ok(edits)
    }

    /// Local compilers need all functions, including ones outside the edit closure.
    pub fn with_model_functions(self, model: &'a Model) -> Result<Self, String> {
        let mut all = Self::model_functions(model)?;
        all.definitions
            .extend(self.definitions.into_iter().filter(|d| d.table.is_some()));
        Ok(all)
    }

    pub fn definition_count(&self) -> usize {
        self.definitions.len()
    }

    /// Includes unchanged definitions reissued because they depend on an edit.
    pub fn overrides(&self, target: &Target) -> bool {
        self.definitions.iter().any(|d| match target {
            Target::Measure(m) => d.table == Some(m.table.as_str()) && d.name == m.name,
            Target::Function(name) => d.table.is_none() && d.name == name,
            _ => false,
        })
    }

    /// All query-scoped measure definitions, including transitive callers.
    pub fn measures(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.definitions
            .iter()
            .filter_map(|d| Some((d.table?, d.name)))
    }

    pub fn between(live: &LiveModel, folder: &'a Load) -> Result<Self, String> {
        if folder.has_errors() {
            return Err("Cannot apply edits from an incomplete TMDL model.".into());
        }
        if let Some(note) = availability_note(&live.unavailable) {
            return Err(format!("Cannot verify all dependents. {note}"));
        }
        check_settings(&folder.model, &live.model)?;
        let mut edits = Self::default();
        let model = &folder.model;
        let mut changed = HashSet::new();
        let mut added = HashSet::new();
        for diff in compare(preview_facts(model)?, preview_facts(&live.model)?) {
            match &diff {
                Difference::Field(_, field)
                    if matches!(field.as_str(), "description" | "displayFolder") =>
                {
                    edits.warning = Some("Descriptions and display folders differ; using live presentation metadata.".into());
                }
                Difference::New(key) if redefinable(key) => {
                    added.insert(key.clone());
                    changed.insert(key.clone());
                }
                Difference::Field(key, field) if redefinable(key) && field == "expression" => {
                    changed.insert(key.clone());
                }
                _ => {
                    return Err(format!(
                        "Structural difference: {diff}. Deploy or revert this change before previewing."
                    ));
                }
            }
        }
        if changed.is_empty() {
            return Ok(edits);
        }
        edits.expand(model, changed, &added)?;
        Ok(edits)
    }

    fn expand(
        &mut self,
        model: &'a Model,
        mut changed: HashSet<String>,
        added: &HashSet<String>,
    ) -> Result<(), String> {
        let mut callers = HashMap::<String, Vec<String>>::new();
        let mut definitions = Vec::new();
        let mut fixed = HashSet::new();
        let mut record = |owner: &str, text: &str, bindings: &Bindings| -> Result<(), String> {
            if !bindings.syntax.diagnostics.is_empty() {
                return Err(format!(
                    "Cannot establish dependencies: syntax recovery in {owner}. Check the TMDL first."
                ));
            }
            for r in bindings.syntax.references(text) {
                let dependency = match bindings.target(r.node) {
                    Some(Target::Measure(m)) => facts::path(&["measure", &m.table, &m.name]),
                    Some(Target::Function(name)) => facts::path(&["function", name]),
                    None | Some(Target::Unresolved | Target::Unknown | Target::Ambiguous) => {
                        return Err(format!(
                            "Unresolved name '{}' in {owner} could hide a dependent. Resolve it or deploy the changes first.",
                            r.name
                        ));
                    }
                    _ => continue,
                };
                callers
                    .entry(dependency)
                    .or_default()
                    .push(owner.to_owned());
            }
            Ok(())
        };
        if let Some(preview) = &model.preview {
            for (key, fields) in &preview.fields {
                if key.starts_with("set|") {
                    let text = &fields["expression"];
                    record(key, text, &bind_expression(model, text))?;
                    fixed.insert(key.clone());
                }
            }
        }
        for body in bind_model(model) {
            // Only the deployed partitions determine which rows the query reads.
            if body.kind == SourceKind::DataCoverage {
                continue;
            }
            let owner = if let Some(m) = &body.measure {
                facts::path(&["measure", &m.table, &m.name])
            } else if body.kind == SourceKind::UdfBody {
                facts::path(&["function", body.object])
            } else {
                let key =
                    facts::path(&[body.property, body.table.unwrap_or_default(), body.object]);
                fixed.insert(key.clone());
                key
            };
            record(&owner, body.expression.text(), &body.bindings)?;
            if !fixed.contains(&owner) {
                definitions.push((
                    owner,
                    Definition {
                        table: body.table,
                        name: body.object,
                        body: body.expression,
                    },
                ));
            }
        }

        let mut queue: VecDeque<_> = changed.iter().cloned().collect();
        while let Some(key) = queue.pop_front() {
            for caller in callers.remove(&key).unwrap_or_default() {
                if fixed.contains(&caller) {
                    return Err(format!(
                        "{caller} depends on {key} and cannot be redefined. Deploy the changes first."
                    ));
                }
                if changed.insert(caller.clone()) {
                    queue.push_back(caller);
                }
            }
        }
        self.reserve_names(model);
        for table in &model.tables {
            for m in &table.measures {
                let key = facts::path(&["measure", &table.name, &m.name]);
                if added.contains(&key)
                    && (m.is_hidden || m.data_type.is_some() || m.format_string.is_some())
                {
                    return Err(format!(
                        "Cannot define visibility, data type or format string for new measure [{}]. Deploy the change first.",
                        m.name
                    ));
                }
                if changed.contains(&key)
                    && (m.format_string_definition.is_some()
                        || m.detail_rows.is_some()
                        || m.kpi_target.is_some()
                        || m.kpi_status.is_some()
                        || m.kpi_trend.is_some())
                {
                    return Err(format!(
                        "Cannot preserve dynamic format, detail rows or KPI properties of [{}]. Deploy the changes first.",
                        m.name
                    ));
                }
            }
        }
        for f in &model.functions {
            self.model_names.insert(f.name.to_lowercase());
            if f.is_hidden && added.contains(&facts::path(&["function", &f.name])) {
                return Err(format!(
                    "Cannot define visibility for new function {}. Deploy the change first.",
                    f.name
                ));
            }
        }
        for (key, definition) in definitions {
            if changed.remove(&key) {
                if definition.table.is_none()
                    && !definition
                        .name
                        .split('.')
                        .all(dax_core::is_valid_bare_identifier)
                {
                    return Err(format!(
                        "Cannot safely emit function name '{}'. Deploy the change first.",
                        definition.name
                    ));
                }
                self.definitions.push(definition);
            }
        }
        if !changed.is_empty() {
            return Err("Missing measure or function expression. Deploy the changes first.".into());
        }
        self.definitions.sort_by_key(|d| d.table.is_some());
        Ok(())
    }
}

fn redefinable(key: &str) -> bool {
    key.starts_with("measure|") || key.starts_with("function|")
}
