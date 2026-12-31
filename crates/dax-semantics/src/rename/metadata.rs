//! TMDL names outside DAX. Resolve paths in their containing table, never
//! search/replace captions, partition names, annotations or physical fields.

use super::*;
use dax_model::Table;
use dax_tmdl::{Node, Token, is_reference, path_parts, split_path};
use std::borrow::Cow;

fn payload<'a>(node: &Node<'a>) -> Option<Cow<'a, str>> {
    node.value()
        .or_else(|| node.expression().map(|e| Cow::Owned(e.text().into())))
}

pub(super) fn collect(
    model: &Model,
    files: &Files,
    changed: &BTreeMap<String, String>,
    rename: Option<&Rename>,
    edits: &mut Vec<RenameEdit>,
) -> Result<Vec<Object>, String> {
    let mut targets = Vec::new();
    let sources: BTreeMap<_, _> = files
        .iter()
        .map(|(path, original)| {
            (
                path.as_str(),
                changed.get(path).unwrap_or(original).as_str(),
            )
        })
        .collect();
    for (path, _) in files {
        let text = sources[path.as_str()];
        let mut file = File {
            model,
            path,
            sources: &sources,
            rename,
            edits,
            targets: &mut targets,
        };
        for node in &dax_tmdl::parse(text).nodes {
            file.visit(node, "", None)?;
        }
    }
    Ok(targets)
}

struct File<'a> {
    model: &'a Model,
    path: &'a str,
    sources: &'a BTreeMap<&'a str, &'a str>,
    rename: Option<&'a Rename<'a>>,
    edits: &'a mut Vec<RenameEdit>,
    targets: &'a mut Vec<Object>,
}

impl<'a> File<'a> {
    // Empty declarations merge across files by their declared spelling. The
    // first one's source identifies the generated name, including any suffix.
    fn generated(&self, source: &Option<dax_model::Source>) -> bool {
        source.as_ref().is_some_and(|s| {
            let spelling = &self.sources[s.file.as_ref()][s.bytes.clone()];
            split_path(spelling).last().is_some_and(|p| p.is_empty())
        })
    }

    fn visit(
        &mut self,
        n: &Node<'_>,
        parent: &str,
        mut home: Option<&'a Table>,
    ) -> Result<(), String> {
        let key = n.keyword().to_ascii_lowercase();
        let error = || {
            format!(
                "{}:{}: cannot safely resolve {}.",
                self.path,
                n.header.keyword.span.start,
                n.keyword()
            )
        };
        let kind = match key.as_str() {
            "table" | "perspectivetable" | "tablepermission" | "basetable" => "table",
            "function" => "function",
            "measure" | "perspectivemeasure" | "defaultmeasure" => "measure",
            "column"
            | "perspectivecolumn"
            | "columnpermission"
            | "fromcolumn"
            | "tocolumn"
            | "sortbycolumn"
            | "defaultcolumn"
            | "primarycolumn"
            | "associatedcolumn"
            | "groupbycolumn"
            | "basecolumn"
            | "columnorigin"
            | "parametervaluescolumn" => "column",
            "defaulthierarchy" => "hierarchy",
            "connectiondetails" | "credential" => return Ok(()),
            "sourcecolumn" => {
                // Calculated partitions can inherit an output header.
                // It is not a physical source, nor necessarily a model reference:
                // the partition could have created the same label explicitly.
                if let Some(r) = self.rename
                    && let Some(t) = home
                    && t.partitions
                        .iter()
                        .any(|p| p.kind == dax_model::PartitionKind::Calculated)
                    && inherited_header(r.old, &payload(n).ok_or_else(error)?)
                {
                    return Err(error());
                }
                return Ok(());
            }
            "set" | "linguisticmetadata" | "excludedartifact" => {
                if let Some(r) = self.rename {
                    let value = payload(n).ok_or_else(error)?;
                    let payload = value.as_ref();
                    let unsafe_reference = match key.as_str() {
                        "linguisticmetadata" => {
                            let json = serde_json::from_str(payload).map_err(|_| error())?;
                            mentions(&json, &r.old.name)
                        }
                        "excludedartifact" if is_reference(payload) => {
                            split_path(payload).iter().any(|p| same(p, &r.old.name))
                        }
                        _ => !payload.is_empty(),
                    };
                    if unsafe_reference {
                        return Err(error());
                    }
                }
                return Ok(());
            }
            _ => "",
        };
        if !kind.is_empty() {
            let token = n.header.name.or(n.header.value).ok_or_else(error)?;
            if n.header.name.is_none() && n.block.is_some() {
                return Err(error());
            }
            let value = n.header.name.is_none().then(|| n.value()).flatten();
            let raw = value.as_deref().unwrap_or(token.text);
            if !is_reference(raw) {
                return Err(error());
            }
            let mut parts = split_path(raw);
            let mut ranges = path_parts(raw);
            // In a named declaration TOM takes the final component. Only
            // property values such as fromColumn can change the owning table.
            if n.header.name.is_some() {
                let last = parts.len() - 1;
                parts.drain(..last);
                ranges.drain(..last);
            }
            let name = parts.last().ok_or_else(error)?;
            let name = if name.is_empty() && !n.is_ref() {
                match kind {
                    "table" => self
                        .model
                        .tables
                        .iter()
                        .find(|t| self.generated(&t.source))
                        .map(|t| t.name.as_str()),
                    "column" => home
                        .and_then(|t| t.columns.iter().find(|c| self.generated(&c.source)))
                        .map(|c| c.name.as_str()),
                    "measure" => home
                        .and_then(|t| t.measures.iter().find(|m| self.generated(&m.source)))
                        .map(|m| m.name.as_str()),
                    _ => None,
                }
                .ok_or_else(error)?
            } else {
                name.as_ref()
            };
            let table = |s: &str| {
                self.model
                    .tables
                    .iter()
                    .find(|t| same(&t.name, s))
                    .ok_or_else(error)
            };
            let mut field = |i: usize, kind: &str, scope: Option<&Table>, name: &str| {
                let mut target = Object {
                    kind: kind.into(),
                    table: scope.map(|t| t.name.clone()),
                    name: name.into(),
                };
                if let Some(r) = self.rename {
                    if r.matches(kind, target.table.as_deref(), name) {
                        self.edits
                            .push(replace(self.path, token, raw, ranges[i].clone(), r.new));
                        target.name = r.new.into();
                    }
                    if target
                        .table
                        .as_deref()
                        .is_some_and(|t| r.matches("table", None, t))
                    {
                        target.table = Some(r.new.into());
                    }
                }
                self.targets.push(target);
            };
            match (kind, parts.as_slice()) {
                ("table", [_]) => {
                    let t = match table(name) {
                        Err(_) if n.is_ref() => return Ok(()),
                        result => result?,
                    };
                    field(0, kind, None, &t.name);
                    home = Some(t);
                }
                ("function", [_]) => {
                    let f = self.model.functions.iter().find(|f| same(&f.name, name));
                    if n.is_ref() && f.is_none() {
                        return Ok(());
                    }
                    let f = f.ok_or_else(error)?;
                    field(0, kind, None, &f.name);
                }
                ("column" | "measure" | "hierarchy", [_] | [_, _]) => {
                    let owner = match parts.as_slice() {
                        [q, _] => {
                            let t = table(q)?;
                            field(0, "table", None, &t.name);
                            t
                        }
                        [_] if key == "defaultmeasure" => {
                            let mut owners = self
                                .model
                                .tables
                                .iter()
                                .filter(|t| t.measures.iter().any(|m| same(&m.name, name)));
                            let t = owners.next().ok_or_else(error)?;
                            if owners.next().is_some() {
                                return Err(error());
                            }
                            t
                        }
                        [_] if matches!(
                            key.as_str(),
                            "defaultcolumn"
                                | "columnorigin"
                                | "defaulthierarchy"
                                | "basecolumn"
                                | "fromcolumn"
                                | "tocolumn"
                        ) =>
                        {
                            return Err(error());
                        }
                        _ => home.ok_or_else(error)?,
                    };
                    let canonical = match kind {
                        "column" => owner
                            .columns
                            .iter()
                            .map(|c| &c.name)
                            .find(|s| same(s, name)),
                        "measure" => owner
                            .measures
                            .iter()
                            .map(|m| &m.name)
                            .find(|s| same(s, name)),
                        _ => owner
                            .hierarchies
                            .iter()
                            .map(|h| &h.name)
                            .find(|s| same(s, name)),
                    }
                    .ok_or_else(error)?;
                    field(parts.len() - 1, kind, Some(owner), canonical);
                    if key == "column"
                        && parent == "table"
                        && let Some(r) = self.rename
                        && r.matches("column", Some(&owner.name), name)
                        && let Some(flag) = n.child("isNameInferred")
                        && !flag
                            .value()
                            .is_some_and(|v| v.eq_ignore_ascii_case("false"))
                    {
                        return Err(format!(
                            "{}:{}: isNameInferred could undo the rename.",
                            self.path,
                            flag.span().start
                        ));
                    }
                }
                _ => return Err(error()),
            }
        }
        for child in &n.children {
            self.visit(child, &key, home)?;
        }
        Ok(())
    }
}

fn inherited_header(old: &Object, value: &str) -> bool {
    // XMLA labels can contain literal brackets. Compare complete spellings
    // rather than inferring the separator from the first or last bracket.
    let name = &old.name;
    let prefixes = |table: &str| [table.to_owned(), quote_table_name(table)];
    match (old.kind.as_str(), old.table.as_deref()) {
        ("table", _) => prefixes(name).iter().any(|p| {
            value
                .to_lowercase()
                .starts_with(&format!("{p}[").to_lowercase())
        }),
        ("column", Some(table)) => [format!("[{name}]"), quote_bracketed_name(name)]
            .iter()
            .any(|label| {
                same(value, label)
                    || prefixes(table)
                        .iter()
                        .any(|p| same(value, &format!("{p}{label}")))
            }),
        _ => false,
    }
}

fn mentions(value: &serde_json::Value, name: &str) -> bool {
    let matches = |s: &str| same(s, name) || split_path(s).iter().any(|part| same(part, name));
    match value {
        serde_json::Value::Object(o) => o.iter().any(|(k, v)| matches(k) || mentions(v, name)),
        serde_json::Value::Array(a) => a.iter().any(|v| mentions(v, name)),
        serde_json::Value::String(s) => matches(s),
        _ => false,
    }
}

fn replace(path: &str, token: Token<'_>, raw: &str, part: Range<usize>, new: &str) -> RenameEdit {
    // A property can itself be a double-quoted string containing a path.
    let quoted = token.text != raw;
    let offset = |i| {
        token.span.start
            + i
            + if quoted {
                1 + raw[..i].matches('"').count()
            } else {
                0
            }
    };
    let mut replacement = quote_table_name(new);
    if quoted {
        replacement = replacement.replace('"', "\"\"");
    }
    edit(path, offset(part.start)..offset(part.end), replacement)
}
