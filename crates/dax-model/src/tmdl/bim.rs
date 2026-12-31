//! Adapt TOM JSON to the same declarations used for TMDL. JSON escapes and
//! arrays change byte offsets, so only decoded expression spans escape here.
use super::*;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

type Result<T> = core::result::Result<T, String>;

/// Read a TMSL database definition (not a create/alter command).
pub fn load_bim(text: &str) -> Result<Load> {
    let db: Members = parse(text.trim_start_matches('\u{feff}'), "database")?;
    let level =
        db.0.get("compatibilitylevel")
            .map(|v| parse(v.get(), "compatibilityLevel"))
            .transpose()?;
    let model =
        db.0.get("model")
            .ok_or("Expected a BIM database with a model object.")?;
    let root = object("model", model, "model", false)?;
    let mut loader = Loader::default();
    let model = loader.model(&root, level);
    if let Some(d) = loader.diagnostics.first() {
        return Err(format!("{}: {}", d.source.file, d.message));
    }
    Ok(Load {
        model,
        diagnostics: Vec::new(),
    })
}

fn parse<'a, T: Deserialize<'a>>(text: &'a str, path: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| format!("{path}: {e}"))
}

// Borrow fields until their containing object decides their shape. A JSON
// Value would silently replace an earlier declaration with a duplicate key.
struct Members<'a>(BTreeMap<String, &'a RawValue>);

impl<'de> Deserialize<'de> for Members<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> core::result::Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Members<'de>;
            fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                f.write_str("a BIM object")
            }
            fn visit_map<M: MapAccess<'de>>(
                self,
                mut map: M,
            ) -> core::result::Result<Self::Value, M::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
                    if fields.insert(key.to_ascii_lowercase(), value).is_some() {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate property {key}"
                        )));
                    }
                }
                Ok(Members(fields))
            }
        }
        d.deserialize_map(Fields)
    }
}

fn quoted(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

fn reference(raw: &RawValue, field: &str, member: &str) -> Result<String> {
    let Members(parts) = parse(raw.get(), field)?;
    let part = |key: &str| {
        let v = parts
            .get(key)
            .ok_or_else(|| format!("{field} needs {key}"))?;
        Ok::<_, String>(quoted(&parse::<String>(v.get(), field)?))
    };
    Ok(format!("{}.{}", part("table")?, part(member)?))
}

fn object(kind: &str, raw: &RawValue, path: &str, named: bool) -> Result<Object> {
    let Members(fields) = parse(raw.get(), path)?;
    let name = match fields.get("name") {
        Some(v) => parse::<String>(v.get(), path)?,
        None if kind == "model" => "Model".into(),
        None => String::new(),
    };
    if named && name.is_empty() {
        return Err(format!("{path} needs a name"));
    }
    let mut obj = Object {
        kind: kind.into(),
        name,
        ..Default::default()
    };
    // For projection errors only. Never exposed as a file or TMDL span.
    let at = Source {
        file: Arc::from(path),
        bytes: 0..0,
    };
    for (key, v) in &fields {
        let field = format!("{path}.{key}");
        let key = key.as_str();
        match (kind, key) {
            // TOM serializes processing state and internal indexes on live exports.
            (
                _,
                "modifiedtime"
                | "structuremodifiedtime"
                | "refreshedtime"
                | "state"
                | "errormessage",
            )
            | ("column", "attributehierarchy") => continue,
            ("alternateof", "basecolumn") => {
                obj.property(key, reference(v, &field, "column")?, &at)?;
                continue;
            }
            ("model", "defaultmeasure") | ("variation", "defaulthierarchy" | "defaultcolumn") => {
                obj.property(key, reference(v, &field, &key["default".len()..])?, &at)?;
                continue;
            }
            ("groupbycolumn", "groupingcolumn") | ("associatedcolumn", "column") => {
                obj.property("value", quoted(&parse::<String>(v.get(), &field)?), &at)?;
                continue;
            }
            ("tablepermission" | "columnpermission", "name") => {}
            (_, "name") | ("relationship", "fromtable" | "totable") => continue,
            ("relationship", "type") => {
                if !parse::<String>(v.get(), &field)?.eq_ignore_ascii_case("singleColumn") {
                    return Err(format!("{field}: expected a single-column relationship"));
                }
                continue;
            }
            ("source", "type") => continue,
            // As in TMDL, connection details, translations and other
            // non-binding metadata don't form part of the owned model.
            (_, "extendedproperties" | "changedproperties" | "excludedartifacts")
            | (
                "model",
                "datasources"
                | "cultures"
                | "expressions"
                | "querygroups"
                | "bindinginfos"
                | "analyticsaimetadata"
                | "packages",
            )
            | ("role", "members")
            | ("table", "refreshpolicy")
            | ("perspectivetable", "columns" | "hierarchies") => continue,
            (_, "annotations") if kind != "table" => continue,
            _ => {
                let child = match (kind, key) {
                    ("table", "hierarchies") => "hierarchy",
                    ("perspective", "tables") => "perspectivetable",
                    ("perspectivetable", "measures") => "perspectivemeasure",
                    ("calendar", "columngroups") => "calendarcolumngroup",
                    _ => key.strip_suffix('s').unwrap_or(key),
                };
                if key != child
                    && matches!(
                        schema::kind(kind, child, true),
                        Kind::Named | Kind::Repeated
                    )
                {
                    let mut items = Vec::new();
                    for (i, item) in parse::<Vec<&RawValue>>(v.get(), &field)?
                        .into_iter()
                        .enumerate()
                    {
                        let path = format!("{field}[{i}]");
                        let named = schema::kind(kind, child, true) == Kind::Named;
                        let item = object(child, item, &path, named)?;
                        if child == "column"
                            && item
                                .text("type")
                                .is_some_and(|t| t.eq_ignore_ascii_case("rowNumber") || t == "3")
                        {
                            continue;
                        }
                        items.push(item);
                    }
                    if matches!(child, "level" | "calculationitem") {
                        items.sort_by_key(|o| o.integer("ordinal").unwrap_or_default());
                    }
                    for item in items {
                        if !item.name.is_empty()
                            && obj
                                .index
                                .insert(
                                    (child.into(), item.name.to_lowercase()),
                                    obj.children.len(),
                                )
                                .is_some()
                        {
                            return Err(format!("{field}: duplicate {child} {}", item.name));
                        }
                        obj.children.push(item);
                    }
                    continue;
                }
                match schema::kind(kind, key, false) {
                    Kind::Single => {
                        if key == "source" {
                            let Members(source) = parse(v.get(), &field)?;
                            let ty = match source.get("type") {
                                Some(ty) => parse(ty.get(), &field)?,
                                None if source.contains_key("query") => "query".into(),
                                None => return Err(format!("{field} needs a type")),
                            };
                            obj.property("sourcetype", ty, &at)?;
                        }
                        obj.children.push(object(key, v, &field, false)?);
                        continue;
                    }
                    Kind::Property => {}
                    _ if kind == "column" && key == "expression" => {}
                    _ => return Err(format!("Unsupported BIM property: {field}")),
                }
            }
        }
        let text = match v.get().as_bytes()[0] {
            b'"' => parse::<String>(v.get(), &field)?,
            b'[' if key.ends_with("expression")
                || matches!(key, "description" | "value" | "query") =>
            {
                parse::<Vec<String>>(v.get(), &field)?.join("\n")
            }
            b't' | b'f' if schema::flag(key) => v.get().into(),
            b'-' | b'0'..=b'9' if !key.ends_with("expression") => v.get().into(),
            _ => return Err(format!("Unsupported BIM value: {field}")),
        };
        let text = match (kind, key) {
            ("relationship", "fromcolumn" | "tocolumn") => {
                let table = if key == "fromcolumn" {
                    "fromtable"
                } else {
                    "totable"
                };
                let target = fields
                    .get(table)
                    .ok_or_else(|| format!("{path} needs {table}"))?;
                format!(
                    "{}.{}",
                    quoted(&parse::<String>(target.get(), path)?),
                    quoted(&text)
                )
            }
            ("level", "column")
            | ("alternateof", "basetable")
            | ("column", "sortbycolumn")
            | ("variation", "relationship")
            | ("calendarcolumngroup", "primarycolumn") => quoted(&text),
            _ => text,
        };
        obj.property(key, text, &at)?;
    }
    match kind {
        "relationship" if obj.text("fromcolumn").is_none() || obj.text("tocolumn").is_none() => {
            return Err(format!("{path} needs both relationship endpoints"));
        }
        "measure"
        | "function"
        | "calculationitem"
        | "formatstringdefinition"
        | "detailrowsdefinition"
        | "defaultdetailrowsdefinition"
        | "datacoveragedefinition"
            if obj.text("expression").is_none() =>
        {
            return Err(format!("{path} needs an expression"));
        }
        "column"
            if obj
                .text("type")
                .is_some_and(|s| s.eq_ignore_ascii_case("calculated") || s == "2")
                && obj.text("expression").is_none() =>
        {
            return Err(format!("{path} needs a calculated column expression"));
        }
        "partition"
            if obj.decoded("sourcetype") == Some(PartitionKind::Calculated)
                && obj.definition("source").is_none() =>
        {
            return Err(format!("{path} needs a calculated table expression"));
        }
        _ => {}
    }
    Ok(obj)
}

impl Object {
    fn property(&mut self, key: &str, text: String, at: &Source) -> Result<()> {
        if !schema::valid(&self.kind, key, &text) || self.fields.contains_key(key) {
            return Err(format!("{}.{}: invalid or duplicate value", at.file, key));
        }
        self.fields.insert(
            key.into(),
            Field {
                at: at.clone(),
                value: text.into(),
            },
        );
        Ok(())
    }
}
