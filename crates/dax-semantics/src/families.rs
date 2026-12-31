//! Compose source measures and local variants before any consumer binds the model.
use crate::{Input, SourceKind, Target, bind, check};
use dax_core::{quote_bracketed_name, quote_table_name};
use dax_model::{Diagnostic, FileIndex, Load, Measure, MeasureOrigin, Model, Severity, Source};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    collections::{HashMap, HashSet},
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
    name: String,
    bases: Vec<String>,
    #[serde(borrow)]
    variants: Vec<&'a RawValue>,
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

/// The file is a JSON document supplied by the caller, never a path to execute.
pub fn compose(load: Load, path: &str, text: &str) -> Load {
    compose_with(load, path, text, |load| check(load, Input::Model))
}

pub fn compose_cached(load: Load, path: &str, text: &str, cache: &mut crate::BindingCache) -> Load {
    compose_with(load, path, text, |load| {
        crate::check_bound(load, &cache.bind(&load.model))
    })
}

fn compose_with(
    mut load: Load,
    path: &str,
    text: &str,
    validate: impl FnOnce(&Load) -> dax_contract::CommandResult,
) -> Load {
    if load.has_errors() {
        return load;
    }
    let file: Arc<str> = path.into();
    load.model.has_measure_families = true;
    load.model
        .files
        .insert(file.clone(), Arc::new(FileIndex::new(text)));
    match expand(&load.model, &file, text) {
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
            // Even readers that only bind a query must not accept a broken recipe.
            if load.has_errors() {
                return load;
            }
            let checked = validate(&load);
            for d in checked.diagnostics {
                if d.severity == dax_contract::Severity::Error
                    && matches!(&d.span.source, dax_contract::Source::Tmdl { path: p } if p == path)
                {
                    load.diagnostics.push(error(
                        Source {
                            file: file.clone(),
                            bytes: d.span.start as usize..d.span.end as usize,
                        },
                        format!("{} ({})", d.message, d.code),
                    ));
                }
            }
        }
    }
    load
}

struct Expansion {
    table: usize,
    measure: Measure,
    slots: Vec<Range<usize>>,
}

fn expand(model: &Model, file: &Arc<str>, text: &str) -> Result<Vec<Expansion>, Diagnostic> {
    // RawValue borrows the exact JSON slice, including escapes and whitespace.
    let source = |part: &str| {
        let start = part.as_ptr() as usize - text.as_ptr() as usize;
        Source {
            file: file.clone(),
            bytes: start..start + part.len(),
        }
    };
    let recipes: Recipes = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| error(source(text), e.to_string()))?;
    let mut families = HashSet::new();
    let mut names: HashSet<_> = model
        .tables
        .iter()
        .flat_map(|t| t.measures.iter().map(|m| m.name.to_lowercase()))
        .collect();
    let mut result = Vec::new();
    for raw in recipes.families {
        let at = source(raw.get());
        let family: Family =
            serde_json::from_str(raw.get()).map_err(|e| error(at.clone(), e.to_string()))?;
        if family.name.trim().is_empty()
            || !families.insert(family.name.to_lowercase())
            || family.variants.is_empty()
        {
            return Err(error(
                at,
                format!(
                    "Expected a unique family name and variants: '{}'.",
                    family.name
                ),
            ));
        }
        let mut keys = HashSet::new();
        let variants = family
            .variants
            .iter()
            .map(|raw| {
                let at = source(raw.get());
                let fail = |reason: String| {
                    error(
                        at.clone(),
                        format!("{} ({:?}): {reason}", family.name, family.bases),
                    )
                };
                let v: Variant =
                    serde_json::from_str(raw.get()).map_err(|e| fail(e.to_string()))?;
                v.validate().map_err(|reason| fail(reason.into()))?;
                if !keys.insert(v.suffix.clone()) {
                    return Err(fail(format!("Duplicate variant key '{}'.", v.suffix)));
                }
                Ok((at, v))
            })
            .collect::<Result<Vec<_>, Diagnostic>>()?;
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
                        family.name,
                        quote_bracketed_name(name)
                    ),
                ));
            };
            for (at, variant) in &variants {
                let fail = |reason: String| {
                    error(
                        at.clone(),
                        format!(
                            "{} / {} for base {}: {reason}",
                            family.name,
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
                let (expression, slots) =
                    render(&variant.expression, &base.name, &variants).map_err(fail)?;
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
                            family: family.name.clone(),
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
    }
    Ok(result)
}

fn render(
    mut template: &str,
    base: &str,
    variants: &[(Source, Variant)],
) -> Result<(String, Vec<Range<usize>>), String> {
    let mut dax = String::new();
    let mut slots = Vec::new();
    while let Some((prefix, tail)) = template.split_once("${") {
        dax.push_str(prefix);
        let (key, rest) = tail.split_once('}').ok_or("Unclosed placeholder.")?;
        let name = if key == "base" {
            base.to_owned()
        } else if let Some(suffix) = key.strip_prefix("variant:")
            && let Some((_, variant)) = variants.iter().find(|(_, v)| v.suffix == suffix)
        {
            variant.measure_name(base)
        } else {
            return Err(format!("Unknown placeholder or variant: ${{{key}}}."));
        };
        let start = dax.len();
        dax.push_str(&quote_bracketed_name(&name));
        slots.push(start..dax.len());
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
    slots: Vec<Range<usize>>,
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
    for slot in slots.into_iter().rev() {
        let Some(&node) = references.get(&slot) else {
            return Err(fail(
                "Use each placeholder as a complete, unquoted measure reference.",
            ));
        };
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
