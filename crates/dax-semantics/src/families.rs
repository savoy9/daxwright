//! Compose local and library variants before any consumer binds the model.
use crate::{Input, SourceKind, Target, bind, check};
use dax_core::{quote_bracketed_name, quote_table_name};
use dax_model::{Diagnostic, FileIndex, Load, Measure, MeasureOrigin, Model, Severity, Source};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipes<'a> {
    #[serde(borrow)]
    families: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Family<'a> {
    name: Option<String>,
    template: Option<String>,
    bases: Vec<String>,
    columns: Option<BTreeMap<String, Column>>,
    #[serde(borrow)]
    variants: Option<Vec<&'a RawValue>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Column {
    table: String,
    column: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Library<'a> {
    #[serde(borrow)]
    templates: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition<'a> {
    name: String,
    #[serde(borrow)]
    variants: Vec<&'a RawValue>,
}

pub struct Template {
    pub source: Source,
    variants: Vec<(Source, Variant)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Variant {
    suffix: String,
    name: Option<String>,
    #[serde(deserialize_with = "expression")]
    expression: String,
    description: Option<String>,
    format_string: Option<String>,
    display_folder: Option<String>,
    is_hidden: Option<bool>,
    inherit_perspectives: Option<bool>,
}

fn expression<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, expecting = "a DAX string or an array of DAX lines")]
    enum Expression {
        Text(String),
        Lines(Vec<String>),
    }
    Ok(match Expression::deserialize(input)? {
        Expression::Text(text) => text,
        Expression::Lines(lines) => lines.join("\n"),
    })
}

impl Variant {
    fn validate(&self) -> Result<(), &'static str> {
        if self.suffix.is_empty()
            || self.suffix.trim() != self.suffix
            || self.suffix.chars().any(char::is_control)
            || self.expression.trim().is_empty()
        {
            return Err(
                "Expected a nonempty suffix without surrounding whitespace and a DAX expression.",
            );
        }
        if let Some(pattern) = &self.name
            && (!pattern.contains("${base}")
                || pattern.replace("${base}", "").contains("${")
                || pattern.trim() != pattern
                || pattern.chars().any(char::is_control))
        {
            return Err(
                "Use ${base} in name without other placeholders, surrounding whitespace or control characters.",
            );
        }
        Ok(())
    }

    fn measure_name(&self, base: &str) -> String {
        match &self.name {
            Some(pattern) => pattern.replace("${base}", base),
            None => format!("{base} {}", self.suffix),
        }
    }
}

fn error(source: Source, message: String) -> Diagnostic {
    Diagnostic {
        code: "invalid-measure-family",
        severity: Severity::Error,
        source,
        message,
    }
}

struct Document<'a> {
    file: Arc<str>,
    text: &'a str,
}

impl Document<'_> {
    // RawValue borrows the exact JSON slice, including escapes and whitespace.
    fn source(&self, part: &str) -> Source {
        let start = part.as_ptr() as usize - self.text.as_ptr() as usize;
        Source {
            file: self.file.clone(),
            bytes: start..start + part.len(),
        }
    }

    fn variants(
        &self,
        raw: &[&RawValue],
        context: &str,
    ) -> Result<Vec<(Source, Variant)>, Diagnostic> {
        let mut keys = HashSet::new();
        raw.iter()
            .map(|raw| {
                let at = self.source(raw.get());
                let fail = |reason: String| error(at.clone(), format!("{context}: {reason}"));
                let v: Variant =
                    serde_json::from_str(raw.get()).map_err(|e| fail(e.to_string()))?;
                v.validate().map_err(|reason| fail(reason.into()))?;
                if !keys.insert(v.suffix.clone()) {
                    return Err(fail(format!("Duplicate variant key '{}'.", v.suffix)));
                }
                Ok((at, v))
            })
            .collect()
    }
}

/// Expose the exact declaration spans for ownership checks, not reserialized JSON.
pub fn templates(path: &str, text: &str) -> Result<BTreeMap<String, Template>, Diagnostic> {
    let doc = Document {
        file: path.into(),
        text,
    };
    let library: Library = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| error(doc.source(text), e.to_string()))?;
    let mut result = BTreeMap::new();
    let mut names = HashSet::new();
    for raw in library.templates {
        let source = doc.source(raw.get());
        let def: Definition =
            serde_json::from_str(raw.get()).map_err(|e| error(source.clone(), e.to_string()))?;
        if def.name.trim().is_empty()
            || !names.insert(def.name.to_lowercase())
            || def.variants.is_empty()
        {
            return Err(error(
                source,
                format!(
                    "Expected a unique template name and variants: '{}'.",
                    def.name
                ),
            ));
        }
        let variants = doc.variants(&def.variants, &def.name)?;
        result.insert(def.name, Template { source, variants });
    }
    Ok(result)
}

pub fn compose(load: Load, path: &str, text: &str) -> Load {
    compose_with_templates(load, path, text, None)
}

pub fn compose_with_templates(
    load: Load,
    path: &str,
    text: &str,
    library: Option<(&str, &str)>,
) -> Load {
    compose_with(load, path, text, library, |load| check(load, Input::Model))
}

pub fn compose_cached(
    load: Load,
    path: &str,
    text: &str,
    library: Option<(&str, &str)>,
    cache: &mut crate::BindingCache,
) -> Load {
    compose_with(load, path, text, library, |load| {
        crate::check_bound(load, &cache.bind(&load.model))
    })
}

fn compose_with(
    load: Load,
    path: &str,
    text: &str,
    library: Option<(&str, &str)>,
    validate: impl FnOnce(&Load) -> dax_contract::CommandResult,
) -> Load {
    let mut load = expand_for_check(load, path, text, library, &[]);
    // Even readers that only bind a query must not accept a broken recipe.
    if !load.has_errors()
        && load
            .model
            .tables
            .iter()
            .any(|t| t.measures.iter().any(|m| m.generated.is_some()))
    {
        let checked = validate(&load);
        for d in checked.diagnostics {
            if d.severity == dax_contract::Severity::Error
                && let dax_contract::Source::Tmdl { path: p } = &d.span.source
                && (p == path || library.is_some_and(|(file, _)| p == file))
            {
                load.diagnostics.push(error(
                    Source {
                        file: p.as_str().into(),
                        bytes: d.span.start as usize..d.span.end as usize,
                    },
                    format!("{} ({})", d.message, d.code),
                ));
            }
        }
    }
    load
}

/// Upgrade checks bind both complete models themselves. Only the old side may
/// omit selections for templates that the proposed install introduces.
pub fn expand_for_check(
    mut load: Load,
    path: &str,
    text: &str,
    library: Option<(&str, &str)>,
    incoming: &[&str],
) -> Load {
    if load.has_errors() {
        return load;
    }
    let doc = Document {
        file: path.into(),
        text,
    };
    load.model.has_measure_families = true;
    load.model
        .files
        .insert(doc.file.clone(), Arc::new(FileIndex::new(text)));
    if let Some((file, body)) = library {
        load.model
            .files
            .insert(file.into(), Arc::new(FileIndex::new(body)));
    }
    match expand(&load.model, doc, library, incoming) {
        Err(d) => load.diagnostics.push(d),
        Ok(measures) if measures.is_empty() => (),
        Ok(measures) => {
            let mut pending = Vec::new();
            for Expansion {
                table,
                measure,
                slots,
            } in measures
            {
                let target = &mut load.model.tables[table].measures;
                pending.push((table, target.len(), slots));
                target.push(measure);
            }
            for (table, index, slots) in pending {
                if let Err(d) = qualify_slots(&mut load.model, table, index, slots) {
                    load.diagnostics.push(d);
                }
            }
        }
    }
    load
}

struct Expansion {
    table: usize,
    measure: Measure,
    slots: Vec<Slot>,
}

fn expand(
    model: &Model,
    doc: Document<'_>,
    library: Option<(&str, &str)>,
    incoming: &[&str],
) -> Result<Vec<Expansion>, Diagnostic> {
    let templates = match library {
        Some((file, body)) => templates(file, body)?,
        None => BTreeMap::new(),
    };
    let recipes: Recipes = serde_json::from_str(doc.text.trim_start_matches('\u{feff}'))
        .map_err(|e| error(doc.source(doc.text), e.to_string()))?;
    let mut families = HashSet::new();
    let mut names: HashSet<_> = model
        .tables
        .iter()
        .flat_map(|t| t.measures.iter().map(|m| m.name.to_lowercase()))
        .collect();
    let mut result = Vec::new();
    for raw in recipes.families {
        let at = doc.source(raw.get());
        let family: Family =
            serde_json::from_str(raw.get()).map_err(|e| error(at.clone(), e.to_string()))?;
        let local;
        let (family_name, variants) = match (&family.name, &family.template, &family.variants) {
            (Some(name), None, Some(raw)) if family.columns.is_none() => {
                if templates.keys().any(|t| crate::bind::same(t, name)) {
                    return Err(error(
                        at,
                        format!("Local family '{name}' conflicts with a library template."),
                    ));
                }
                local = doc.variants(raw, &format!("{name} ({:?})", family.bases))?;
                (name, &local)
            }
            (None, Some(name), None) => {
                let Some(template) = templates.get(name) else {
                    if incoming.contains(&name.as_str()) {
                        continue;
                    }
                    return Err(error(
                        at,
                        format!("Unknown measure template '{name}'. Install its library first."),
                    ));
                };
                (name, &template.variants)
            }
            _ => {
                return Err(error(
                    at,
                    "Use either name and variants, or template and optional columns.".into(),
                ));
            }
        };
        if family_name.trim().is_empty()
            || !families.insert(family_name.to_lowercase())
            || variants.is_empty()
        {
            return Err(error(
                at,
                format!(
                    "Expected a unique family name and variants: '{}'.",
                    family_name
                ),
            ));
        }
        let columns = family.columns.unwrap_or_default();
        let mut used = HashSet::new();
        for name in &family.bases {
            let mut bases = model.tables.iter().enumerate().flat_map(|(i, t)| {
                t.measures
                    .iter()
                    .filter(|m| m.generated.is_none() && crate::bind::same(&m.name, name))
                    .map(move |m| (i, m))
            });
            let Some((table, base)) = bases.next().filter(|_| bases.next().is_none()) else {
                return Err(error(
                    at,
                    format!(
                        "{}: expected one source measure {}.",
                        family_name,
                        quote_bracketed_name(name)
                    ),
                ));
            };
            for (at, variant) in variants {
                let fail = |reason: String| {
                    error(
                        at.clone(),
                        format!(
                            "{} / {} for base {}: {reason}",
                            family_name,
                            variant.suffix,
                            quote_bracketed_name(&base.name)
                        ),
                    )
                };
                let name = variant.measure_name(&base.name);
                if !names.insert(name.to_lowercase())
                    || model.tables[table]
                        .columns
                        .iter()
                        .any(|c| crate::bind::same(&c.name, &name))
                {
                    return Err(fail(format!(
                        "{} already exists.",
                        quote_bracketed_name(&name)
                    )));
                }
                let (expression, slots) = render(
                    &variant.expression,
                    &base.name,
                    variants,
                    &columns,
                    &mut used,
                )
                .map_err(fail)?;
                let metadata = |value: &Option<String>, inherited: &Option<String>| {
                    value
                        .as_ref()
                        .map(|s| s.replace("${base}", &base.name))
                        .or_else(|| inherited.clone())
                };
                result.push(Expansion {
                    table,
                    slots,
                    measure: Measure {
                        name,
                        source: Some(at.clone()),
                        generated: Some(MeasureOrigin {
                            family: family_name.clone(),
                            base: base.name.clone(),
                            suffix: variant.suffix.clone(),
                        }),
                        expression: Some(expression.into()),
                        description: metadata(&variant.description, &base.description),
                        display_folder: metadata(&variant.display_folder, &base.display_folder),
                        is_hidden: variant.is_hidden.unwrap_or(base.is_hidden),
                        format_string: variant
                            .format_string
                            .clone()
                            .or_else(|| base.format_string.clone()),
                        perspectives: if variant.inherit_perspectives.unwrap_or(true) {
                            base.perspectives.clone()
                        } else {
                            model.tables[table].include_all_perspectives.clone()
                        },
                        ..Measure::default()
                    },
                });
            }
        }
        if !family.bases.is_empty()
            && let Some(key) = columns.keys().find(|key| !used.contains(key.as_str()))
        {
            return Err(error(
                at,
                format!("{family_name}: unknown column parameter '{key}'."),
            ));
        }
    }
    Ok(result)
}

struct Slot {
    range: Range<usize>,
    column: bool,
}

fn render<'a>(
    mut template: &'a str,
    base: &str,
    variants: &[(Source, Variant)],
    columns: &BTreeMap<String, Column>,
    used: &mut HashSet<&'a str>,
) -> Result<(String, Vec<Slot>), String> {
    let mut dax = String::new();
    let mut slots = Vec::new();
    while let Some((prefix, tail)) = template.split_once("${") {
        dax.push_str(prefix);
        let (key, rest) = tail.split_once('}').ok_or("Unclosed placeholder.")?;
        let start = dax.len();
        let column = key.strip_prefix("column:");
        if let Some(param) = column {
            if param.trim().is_empty() {
                return Err("Expected a column parameter name.".into());
            }
            let value = columns
                .get(param)
                .ok_or_else(|| format!("Missing column parameter '{param}'."))?;
            used.insert(param);
            dax.push_str(&quote_table_name(&value.table));
            dax.push_str(&quote_bracketed_name(&value.column));
        } else if key == "base" {
            dax.push_str(&quote_bracketed_name(base));
        } else if let Some(suffix) = key.strip_prefix("variant:")
            && let Some((_, variant)) = variants.iter().find(|(_, v)| v.suffix == suffix)
        {
            dax.push_str(&quote_bracketed_name(&variant.measure_name(base)));
        } else {
            return Err(format!("Unknown placeholder or variant: ${{{key}}}."));
        };
        slots.push(Slot {
            range: start..dax.len(),
            column: column.is_some(),
        });
        template = rest;
    }
    dax.push_str(template);
    Ok((dax, slots))
}

// Keep ordinary references unqualified, but never let an iterator column
// capture a placeholder. Insert qualifiers backwards to preserve byte ranges.
fn qualify_slots(
    model: &mut Model,
    table: usize,
    index: usize,
    slots: Vec<Slot>,
) -> Result<(), Diagnostic> {
    let home = &model.tables[table];
    let measure = &home.measures[index];
    let origin = measure.generated.as_ref().unwrap();
    let fail = |reason: &str| {
        error(
            measure.source.clone().unwrap(),
            format!(
                "{} / {} for base {}: {reason}",
                origin.family,
                quote_bracketed_name(&measure.name),
                quote_bracketed_name(&origin.base)
            ),
        )
    };
    let text = measure.expression.as_ref().unwrap().text();
    let b = bind(model, text, SourceKind::Measure, Some(&home.name));
    if b.syntax.diagnostics.iter().any(crate::check::parser_limit) {
        return Err(fail("Parser limit reached; cannot validate generated DAX."));
    }
    let references: HashMap<_, _> = b
        .syntax
        .references(text)
        .map(|r| {
            let span = b.syntax.trimmed_span(r.node);
            (span.start as usize..span.end() as usize, r.node)
        })
        .collect();
    let mut qualified = None;
    for Slot {
        range: slot,
        column,
    } in slots.into_iter().rev()
    {
        let Some(&node) = references.get(&slot) else {
            return Err(fail(
                "Use each placeholder as a complete, unquoted reference.",
            ));
        };
        if column {
            if !matches!(b.target(node), Some(Target::Column { .. })) {
                return Err(fail(&format!("Expected a model column: {}.", &text[slot])));
            }
            continue;
        }
        if !matches!(b.target(node), Some(Target::Measure(m)) if m.table == home.name) {
            qualified
                .get_or_insert_with(|| text.to_owned())
                .insert_str(slot.start, &quote_table_name(&home.name));
        }
    }
    if let Some(dax) = qualified {
        model.tables[table].measures[index].expression = Some(dax.into());
    }
    Ok(())
}
