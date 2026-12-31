//! Compose source measures and local variants before any consumer binds the model.
use crate::{Coverage, Input, SourceKind, check_with_coverage};
use dax_core::{parse, quote_bracketed_name};
use dax_model::{Diagnostic, FileIndex, Load, Measure, MeasureOrigin, Model, Severity, Source};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{collections::HashSet, sync::Arc};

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
    expression: String,
    description: Option<String>,
    format_string: Option<String>,
    display_folder: Option<String>,
    is_hidden: Option<bool>,
    inherit_perspectives: Option<bool>,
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
pub fn compose(mut load: Load, path: &str, text: &str) -> Load {
    if load.has_errors() {
        return load;
    }
    let file: Arc<str> = path.into();
    load.model
        .files
        .insert(file.clone(), Arc::new(FileIndex::new(text)));
    match expand(&load.model, &file, text) {
        Err(d) => load.diagnostics.push(d),
        Ok(measures) if measures.is_empty() => (),
        Ok(measures) => {
            for (table, measure) in measures {
                load.model.tables[table].measures.push(measure);
            }
            // Even readers that only bind a query must not accept a broken recipe.
            let checked = check_with_coverage(&load, Input::Model, Coverage::Strict);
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

fn expand(model: &Model, file: &Arc<str>, text: &str) -> Result<Vec<(usize, Measure)>, Diagnostic> {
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
        let variants = family
            .variants
            .iter()
            .map(|raw| {
                let at = source(raw.get());
                let v: Variant = serde_json::from_str(raw.get()).map_err(|e| {
                    error(
                        at.clone(),
                        format!("{} ({:?}): {e}", family.name, family.bases),
                    )
                })?;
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
                let suffix = &variant.suffix;
                if suffix.is_empty()
                    || suffix.trim() != suffix
                    || suffix.chars().any(char::is_control)
                    || variant.expression.trim().is_empty()
                {
                    return Err(fail("Expected a nonempty suffix without surrounding whitespace and a DAX expression.".into()));
                }
                let name = format!("{} {suffix}", base.name);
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
                let expression =
                    render(&variant.expression, &base.name, &variants).map_err(fail)?;
                let metadata = |value: &Option<String>, inherited: &Option<String>| {
                    value
                        .as_ref()
                        .map(|s| s.replace("${base}", &base.name))
                        .or_else(|| inherited.clone())
                };
                result.push((
                    table,
                    Measure {
                        name,
                        source: Some(at.clone()),
                        generated: Some(MeasureOrigin {
                            family: family.name.clone(),
                            base: base.name.clone(),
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
                ));
            }
        }
    }
    Ok(result)
}

fn render(
    mut template: &str,
    base: &str,
    variants: &[(Source, Variant)],
) -> Result<String, String> {
    let mut dax = String::new();
    let mut slots = HashSet::new();
    while let Some((prefix, tail)) = template.split_once("${") {
        dax.push_str(prefix);
        let (key, rest) = tail.split_once('}').ok_or("Unclosed placeholder.")?;
        let name = if key == "base" {
            base.to_owned()
        } else if let Some(suffix) = key.strip_prefix("variant:")
            && variants.iter().any(|(_, v)| v.suffix == suffix)
        {
            format!("{base} {suffix}")
        } else {
            return Err(format!("Unknown placeholder or variant: ${{{key}}}."));
        };
        let start = dax.len();
        dax.push_str(&quote_bracketed_name(&name));
        slots.insert(start..dax.len());
        template = rest;
    }
    dax.push_str(template);
    // Quoting is safe only in a reference position, not inside a string,
    // comment, or another identifier. Never re-expand text from a name.
    let tree = parse(&dax, crate::bind::parse_options(SourceKind::Measure));
    for r in tree.references(&dax) {
        let span = tree.trimmed_span(r.node);
        slots.remove(&(span.start as usize..span.end() as usize));
    }
    if !slots.is_empty() {
        return Err("Use each placeholder as a complete, unquoted measure reference.".into());
    }
    Ok(dax)
}
