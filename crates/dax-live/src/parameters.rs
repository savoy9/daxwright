use crate::query::{Dax, dax_span, diagnostic, syntax};
use chrono::{NaiveDateTime, Timelike};
use dax_contract::{Diagnostic, Source, SourceSpan, Value};
use dax_core::{ParseArena, ReferenceKind, SourceKind};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::BTreeMap;
use xmla_rs::Value as Cell;

/// Keys are folded once. Do not include values in diagnostics or replay text.
#[derive(Clone, Default, PartialEq, Serialize)]
pub struct Parameters(BTreeMap<String, Value>);

impl<'de> Deserialize<'de> for Parameters {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Map;
        impl<'de> de::Visitor<'de> for Map {
            type Value = Parameters;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of parameter names to typed scalars")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Parameters, A::Error> {
                let mut values = BTreeMap::new();
                while let Some(name) = map.next_key::<String>()? {
                    let value = map.next_value::<Value>().map_err(|_| de::Error::custom(
                        "Expected a typed scalar parameter, e.g. {\"kind\":\"integer\",\"value\":\"42\"}.",
                    ))?;
                    cell(&value).map_err(de::Error::custom)?;
                    if name.is_empty() || name.starts_with('@') {
                        return Err(de::Error::custom("Use parameter names without @."));
                    }
                    if values.insert(name.to_lowercase(), value).is_some() {
                        return Err(de::Error::custom("Duplicate parameter (case insensitive)."));
                    }
                }
                Ok(Parameters(values))
            }
        }
        d.deserialize_map(Map)
    }
}

fn cell(value: &Value) -> Result<Cell, &'static str> {
    Ok(match value {
        Value::Blank => Cell::Blank,
        Value::String(s) => {
            if s.chars().any(|c| matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')) {
                return Err("Parameter text contains an invalid XML character.");
            }
            Cell::Text(s.clone())
        }
        Value::Boolean(b) => Cell::Boolean(*b),
        Value::Integer(n) => Cell::Integer(*n),
        Value::Currency(n) => Cell::Decimal(rust_decimal::Decimal::new(*n, 4)),
        Value::Double(n) => {
            if !n.is_finite() || n.to_bits() == (-0.0f64).to_bits() {
                return Err("Expected a finite double parameter other than negative zero.");
            }
            Cell::Double(*n)
        }
        Value::DateTime(s) => {
            let dt = s
                .parse::<NaiveDateTime>()
                .map_err(|_| "Expected ISO dateTime without a time zone.")?;
            if !s.starts_with(&dt.format("%Y-%m-%dT%H:%M:%S").to_string())
                || s.as_str() < "0100-01-02"
                || dt.nanosecond() >= 1_000_000_000
                || !dt.nanosecond().is_multiple_of(10_000_000)
                || s.get(22..)
                    .is_some_and(|tail| !tail.trim_end_matches('0').is_empty())
            {
                return Err(
                    "Expected dateTime from 0100-01-02 through 9999-12-31 in exact 10 ms steps.",
                );
            }
            Cell::DateTime(dt)
        }
    })
}

pub(crate) fn references(tree: &ParseArena, text: &str) -> BTreeMap<String, SourceSpan> {
    let mut names = BTreeMap::new();
    for r in tree
        .references(text)
        .filter(|r| r.kind == ReferenceKind::Parameter)
    {
        let span = tree.trimmed_span(tree.nodes[r.node.index()].parent.unwrap_or(r.node));
        names
            .entry(r.name.to_lowercase())
            .or_insert_with(|| dax_span(span.start, span.end()));
    }
    names
}

impl Parameters {
    /// Bind result strings for a collation probe without embedding them in DAX.
    pub fn text_sequence(strings: &[String]) -> Result<Self, String> {
        let mut values = BTreeMap::new();
        for (i, s) in strings.iter().enumerate() {
            let value = Value::String(s.clone());
            cell(&value)?;
            values.insert(format!("s{i}"), value);
        }
        Ok(Self(values))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn diagnostics(&self, input: Dax<'_>) -> Vec<Diagnostic> {
        self.check_inputs([(None, input)])
    }

    pub fn check_inputs<'a>(
        &self,
        inputs: impl IntoIterator<Item = (Option<&'a str>, Dax<'a>)>,
    ) -> Vec<Diagnostic> {
        self.check_with(inputs, |_, supplied| Ok(supplied))
    }

    /// Consult shared defaults only for references in this query. Explicit
    /// parameters still have to be used, and all values must be XMLA-safe.
    pub fn bind_query(
        &mut self,
        text: &str,
        resolve: impl Fn(&str, bool) -> Result<Option<Value>, String>,
    ) -> Vec<Diagnostic> {
        let mut defaults = BTreeMap::new();
        let errors = self.check_with([(None, Dax::Query(text))], |name, supplied| {
            if let Some(value) = resolve(name, supplied)?
                && !supplied
            {
                cell(&value)?;
                defaults.insert(name.to_owned(), value);
                return Ok(true);
            }
            Ok(supplied)
        });
        if errors.is_empty() {
            self.0.append(&mut defaults);
        }
        errors
    }

    fn check_with<'a>(
        &self,
        inputs: impl IntoIterator<Item = (Option<&'a str>, Dax<'a>)>,
        mut resolve: impl FnMut(&str, bool) -> Result<bool, String>,
    ) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        let mut unused = self.0.keys().collect::<std::collections::BTreeSet<_>>();
        for (path, input) in inputs {
            let (text, kind) = match input {
                Dax::Expression(text) => (text, SourceKind::Expression),
                Dax::Query(text) => (text, SourceKind::Query),
            };
            if (self.is_empty() && !text.contains('@')) || text.len() > u32::MAX as usize {
                continue;
            }
            let tree = syntax(text, kind);
            if !tree.diagnostics.is_empty() {
                unused.clear();
                continue;
            }
            let first = errors.len();
            for (name, mut span) in references(&tree, text) {
                unused.remove(&name);
                let supplied = self.0.contains_key(&name);
                let (code, message) = match resolve(&name, supplied) {
                    Ok(true) => continue,
                    Ok(false) => (
                        "missing-parameter",
                        format!(
                            "Missing value for @{name} at bytes {}..{}.",
                            span.start, span.end
                        ),
                    ),
                    Err(e) => ("invalid-parameter", format!("@{name}: {e}")),
                };
                if let Some(path) = path {
                    span.source = Source::DaxFile { path: path.into() };
                }
                errors.push(*diagnostic(code, message, span));
            }
            if kind == dax_core::SourceKind::Query {
                dax_semantics::locate_query(&tree, text, &mut errors[first..]);
            }
        }
        for name in unused {
            errors.push(*diagnostic(
                "unused-parameter",
                format!("Unused parameter @{name}."),
                dax_span(0, 0),
            ));
        }
        errors
    }

    // Generated replays can omit projections (and thus parameters). Bind only
    // references still in that statement; never send unused values to XMLA.
    pub(crate) fn request<'a>(
        &self,
        text: &'a str,
        names: &[String],
    ) -> Result<xmla_rs::Query<'a>, String> {
        let mut request = xmla_rs::Query::new(text);
        for name in names {
            let value = self
                .0
                .get(name)
                .ok_or_else(|| format!("Cannot replay DAX: missing parameter @{name}."))?;
            request = request.bind(name, cell(value)?);
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edits, Query};

    #[test]
    fn only_external_references_bind_and_replays_use_the_remaining_subset() {
        let text = "EVALUATE ROW(\"@alias\", @P, \"x\", @p + @Qty) // @ignored";
        let values: Parameters =
            serde_json::from_str(r#"{"p":{"kind":"integer","value":"42"}}"#).unwrap();
        let errors = values.diagnostics(Dax::Query(text));
        assert_eq!(errors.len(), 1);
        let span = &errors[0].span;
        assert_eq!(&text[span.start as usize..span.end as usize], "@Qty");
        let original = Query::prepare(Dax::Query(text), &Edits::default()).unwrap();
        assert_eq!(original.parameters, ["p", "qty"]);
        assert!(values.request(text, &original.parameters).is_err());
        let replay = "EVALUATE ROW(\"@alias\", @P)";
        let prepared = Query::prepare(Dax::Query(replay), &Edits::default()).unwrap();
        assert_eq!(prepared.dax(), replay);
        assert!(values.request(replay, &prepared.parameters).is_ok());
        assert_eq!(
            values.diagnostics(Dax::Query("EVALUATE { \"@p\" }"))[0].code,
            "unused-parameter"
        );
    }

    #[test]
    fn typed_values_preserve_precision_and_reject_lossy_or_ambiguous_input() {
        let p: Parameters = serde_json::from_str(
            r#"{
                "i":{"kind":"integer","value":"9007199254740993"},
                "c":{"kind":"currency","value":"-12345"},
                "t":{"kind":"string","value":"2024-01-01"},
                "d":{"kind":"double","value":"1.25"},
                "b":{"kind":"boolean","value":true},
                "a":{"kind":"dateTime","value":"2024-01-01T00:00:00.010"},
                "z":{"kind":"blank"}
            }"#,
        )
        .unwrap();
        assert_eq!(cell(&p.0["i"]).unwrap(), Cell::Integer(9007199254740993));
        assert_eq!(
            cell(&p.0["c"]).unwrap(),
            Cell::Decimal("-1.2345".parse().unwrap())
        );
        assert_eq!(cell(&p.0["t"]).unwrap(), Cell::Text("2024-01-01".into()));
        assert_eq!(cell(&p.0["z"]).unwrap(), Cell::Blank);
        for input in [
            r#"{"p":1}"#,
            r#"{"p":[]}"#,
            r#"{"p":{"kind":"currency","value":1}}"#,
            r#"{"p":{"kind":"blank"},"P":{"kind":"blank"}}"#,
            r#"{"p":{"kind":"double","value":"-0"}}"#,
            r#"{"p":{"kind":"dateTime","value":"2024-01-01T00:00:00.001"}}"#,
            r#"{"p":{"kind":"dateTime","value":"2024-01-01T00:00:00.0000000001"}}"#,
        ] {
            assert!(
                serde_json::from_str::<Parameters>(input).is_err(),
                "{input}"
            );
        }
    }
}
