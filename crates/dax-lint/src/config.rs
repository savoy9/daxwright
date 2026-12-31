use crate::pattern::Pattern;
use dax_contract::{Diagnostic, Owner, Severity, Source};
use serde::Deserialize;
use serde_yaml_ng::{Mapping, Value, from_str, from_value, to_string};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const BUILTINS: &str = include_str!("rules.yaml");

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Ignore {
    Offset { file: PathBuf, start: u32 },
    Object { object: Owner },
}

impl Ignore {
    pub fn matches(&self, d: &Diagnostic, folder: &Path) -> bool {
        match self {
            Self::Offset { file, start } => {
                let (Source::Tmdl { path } | Source::DaxFile { path }) = &d.span.source else {
                    return false;
                };
                *start == d.span.start
                    && Path::new(path)
                        .strip_prefix(folder)
                        .is_ok_and(|p| p == file)
            }
            Self::Object { object } => match (&d.location, &d.span.source) {
                (Some(l), _) => &l.object == object,
                (
                    None,
                    Source::Model {
                        table,
                        object: name,
                        property,
                    },
                ) => {
                    object.table == *table
                        && object.name == *name
                        && property.split('.').next() == Some(object.kind.as_str())
                }
                _ => false,
            },
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Offset { file, start } => format!("{} at byte {start}", file.display()),
            Self::Object { object } => object.to_string(),
        }
    }
}

pub(crate) struct Rule {
    pub severity: Option<Severity>,
    pub message: String,
    pub option: Option<String>,
    pub limit: Option<u64>,
    pub prefix: Option<String>,
    pub measure_only: bool,
    pub ignore: Vec<Ignore>,
    definition: Mapping,
}

/// Compiled once, including tests of the effective (merged) patterns.
pub struct Rules {
    pub(crate) rules: BTreeMap<String, Rule>,
    pub(crate) patterns: Vec<(String, Pattern)>,
}

fn entries(yaml: &str) -> Result<Mapping, String> {
    let mut map: Mapping = from_str(yaml).map_err(|e| e.to_string())?;
    let format = map.remove("format");
    let rules = map
        .remove("rules")
        .or_else(|| format.map(|_| Value::Null))
        .ok_or("expected a rules: map")?;
    if let Some(key) = map.keys().next() {
        return Err(format!(
            "unexpected top-level key {key:?}; expected rules or format"
        ));
    }
    match rules {
        Value::Null => Ok(Mapping::new()), // commented starter
        Value::Mapping(map) => Ok(map),
        _ => Err("expected a rules: map".into()),
    }
}

fn field<'a>(map: &'a Mapping, name: &str) -> Result<&'a str, String> {
    map.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("expected nonempty {name}"))
}

fn level(value: &str) -> Result<Option<Severity>, String> {
    match value {
        "error" => Ok(Some(Severity::Error)),
        "warning" => Ok(Some(Severity::Warning)),
        "info" => Ok(Some(Severity::Info)),
        "off" => Ok(None),
        _ => Err(format!(
            "invalid severity {value:?}; use error, warning, info or off"
        )),
    }
}

fn merge(base: Option<&Value>, change: Value) -> Result<Mapping, String> {
    let mut map = base
        .and_then(Value::as_mapping)
        .cloned()
        .unwrap_or_default();
    if base.is_none() && change.get("pattern").is_none() {
        return Err("unknown rule; custom rules require a pattern".into());
    }
    let pattern = base.is_none() || map.contains_key("pattern");
    let changes = match change {
        Value::String(s) => {
            let key = if level(&s).is_err() && map.contains_key("option") {
                "option"
            } else {
                "severity"
            };
            Mapping::from_iter([(Value::from(key), Value::String(s))])
        }
        Value::Number(n) if map.contains_key("limit") => {
            Mapping::from_iter([("limit".into(), Value::Number(n))])
        }
        Value::Mapping(m) if !m.is_empty() => m,
        _ => return Err("expected a severity, option or nonempty settings map".into()),
    };
    if map.get("severity").and_then(Value::as_str) == Some("off")
        && ["option", "prefix", "limit"]
            .iter()
            .any(|k| changes.contains_key(*k))
        && !changes.contains_key("severity")
    {
        map.insert("severity".into(), "warning".into());
    }
    for (key, value) in changes {
        match key.as_str() {
            Some("severity" | "ignore") => (),
            Some(k @ ("option" | "limit" | "prefix")) if map.contains_key(k) => (),
            Some("message" | "pattern" | "bad" | "good" | "scope") if pattern => (),
            _ => return Err(format!("unsupported setting {key:?}")),
        }
        map.insert(key, value);
    }
    Ok(map)
}

impl Rules {
    pub fn parse(yaml: &str) -> Result<Self, String> {
        let mut all = entries(BUILTINS)?;
        for (key, value) in entries(yaml)? {
            let name = key.as_str().ok_or("expected a rule name")?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            {
                return Err(format!(
                    "invalid rule name {name:?}; use lowercase letters, digits and hyphens"
                ));
            }
            let map = merge(all.get(&key), value).map_err(|e| format!("{name}: {e}"))?;
            all.insert(key, Value::Mapping(map));
        }
        let mut result = Rules {
            rules: BTreeMap::new(),
            patterns: Vec::new(),
        };
        for (key, value) in all {
            let name = key.as_str().unwrap();
            let Value::Mapping(map) = value else {
                unreachable!()
            };
            result.add(name, map).map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(result)
    }

    fn add(&mut self, name: &str, map: Mapping) -> Result<(), String> {
        let severity = level(field(&map, "severity")?)?;
        let message = field(&map, "message")?.to_owned();
        let option = if map.contains_key("option") {
            let s = field(&map, "option")?;
            match (name, s) {
                ("divide", "possible-zero" | "always")
                | ("keepfilters", "only-needed" | "always")
                | ("comments", "all" | "todo")
                | ("userelationship-rls", "endpoints" | "include-propagated") => Some(s.to_owned()),
                _ => return Err(format!("invalid option {s:?}")),
            }
        } else {
            None
        };
        let limit = map
            .get("limit")
            .map(|v| v.as_u64().ok_or("expected a nonnegative integer limit"))
            .transpose()?;
        let prefix = if map.contains_key("prefix") {
            let prefix = field(&map, "prefix")?;
            if !dax_core::is_valid_bare_identifier(&format!("{prefix}Value")) {
                return Err("invalid variable prefix".into());
            }
            Some(prefix.to_owned())
        } else {
            None
        };
        let measure_only = match map.get("scope").map(Value::as_str) {
            None | Some(Some("all")) => false,
            Some(Some("measure")) => true,
            _ => return Err("expected scope: measure or all".into()),
        };
        let ignore: Vec<Ignore> = match map.get("ignore") {
            Some(v) => from_value(v.clone()).map_err(|e| format!("ignore: {e}"))?,
            None => vec![],
        };
        for entry in &ignore {
            match entry {
                Ignore::Offset { file, .. }
                    if file.as_os_str().is_empty()
                        || file
                            .components()
                            .any(|c| !matches!(c, std::path::Component::Normal(_))) =>
                {
                    return Err("ignore.file must be relative to the input folder".into());
                }
                Ignore::Object { object }
                    if object.kind.trim().is_empty()
                        || object.name.trim().is_empty()
                        || object.table.as_ref().is_some_and(|t| t.trim().is_empty()) =>
                {
                    return Err("ignore.object requires nonempty names".into());
                }
                _ => (),
            }
        }
        if map.contains_key("pattern") {
            let pattern =
                Pattern::compile(field(&map, "pattern")?).map_err(|e| format!("pattern: {e}"))?;
            for example in ["bad", "good"] {
                pattern
                    .example(field(&map, example)?, example == "bad")
                    .map_err(|e| format!("{example}: {e}"))?;
            }
            if severity.is_some() {
                self.patterns.push((name.into(), pattern));
            }
        }
        self.rules.insert(
            name.into(),
            Rule {
                severity,
                message,
                option,
                limit,
                prefix,
                measure_only,
                ignore,
                definition: map,
            },
        );
        Ok(())
    }

    pub fn starter() -> String {
        let mut output = String::from("rules:\n");
        for (name, value) in entries(BUILTINS).expect("built-in rules") {
            let mut settings = value.as_mapping().unwrap().clone();
            if !settings.contains_key("pattern") {
                settings.remove("message");
            }
            let yaml = to_string(&Mapping::from_iter([(name, Value::Mapping(settings))])).unwrap();
            for line in yaml.lines() {
                output.push_str("  # ");
                output.push_str(line);
                output.push('\n');
            }
        }
        output
    }

    pub fn definition(&self, name: &str) -> Result<String, String> {
        let rule = self
            .rules
            .get(name)
            .ok_or_else(|| format!("unknown rule: {name}"))?;
        to_string(&BTreeMap::from([(
            "rules",
            BTreeMap::from([(name, &rule.definition)]),
        )]))
        .map_err(|e| e.to_string())
    }
}
