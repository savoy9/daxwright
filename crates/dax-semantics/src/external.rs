//! Names supplied by deployment. Never add placeholders to the model's tables.
use dax_model::{Diagnostic, ExternalNames, FileIndex, Load, Severity, Source};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Declarations {
    tables: Vec<String>,
    measures: Vec<String>,
}

/// Bind recipes with the declarations, but compare names with the expanded model.
pub fn compose(
    mut load: Load,
    file: Option<(&str, &str)>,
    expand: impl FnOnce(Load) -> Load,
) -> Result<Load, String> {
    let Some((path, text)) = file else {
        return Ok(expand(load));
    };
    let json = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !json.trim_start().starts_with('{') {
        return Err(format!(
            "{path}: expected an object with tables or measures."
        ));
    }
    let declarations: Declarations =
        serde_json::from_str(json).map_err(|e| format!("{path}: {e}"))?;
    let mut names = ExternalNames::default();
    for (kind, patterns, dest) in [
        ("table", declarations.tables, &mut names.tables),
        ("measure", declarations.measures, &mut names.measures),
    ] {
        for pattern in patterns {
            if pattern.trim() != pattern
                || pattern.chars().any(char::is_control)
                || !pattern.chars().any(|c| c != '*' && !c.is_whitespace())
            {
                return Err(format!(
                    "{path}: expected a {kind} name or pattern with a literal part and no surrounding whitespace or control characters."
                ));
            }
            dest.push(pattern.to_lowercase());
        }
    }
    load.model.external = names;
    let mut load = expand(load);
    let model = &load.model;
    let mut stale = Vec::new();
    for (kind, name) in model.tables.iter().flat_map(|t| {
        std::iter::once(("table", &t.name)).chain(t.measures.iter().map(|m| ("measure", &m.name)))
    }) {
        let patterns = if kind == "table" {
            &model.external.tables
        } else {
            &model.external.measures
        };
        if !patterns.is_empty() && patterns.contains(&name.to_lowercase()) {
            stale.push(Diagnostic {
                code: "stale-external",
                severity: Severity::Warning,
                source: Source { file: path.into(), bytes: 0..0 },
                message: format!("Remove the external {kind} '{name}': the model defines it. Using the definition."),
            });
        }
    }
    if !stale.is_empty() {
        load.model
            .files
            .insert(path.into(), Arc::new(FileIndex::new(text)));
        load.diagnostics.extend(stale);
    }
    Ok(load)
}

pub(crate) fn matches(patterns: &[String], name: &str) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let name = name.to_lowercase();
    patterns.iter().any(|pattern| {
        let Some((prefix, rest)) = pattern.split_once('*') else {
            return pattern == &name;
        };
        let mut parts = rest.split('*');
        let suffix = parts.next_back().unwrap();
        let Some(mut remaining) = name
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
        else {
            return false;
        };
        for part in parts {
            let Some((_, tail)) = remaining.split_once(part) else {
                return false;
            };
            remaining = tail;
        }
        true
    })
}
