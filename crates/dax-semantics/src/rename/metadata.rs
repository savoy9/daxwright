//! TMDL names outside DAX. Resolve paths in their containing table, never
//! search/replace captions, partition names, annotations or physical fields.

use super::*;
use dax_model::Table;
use dax_tmdl::{Node, Token, is_reference, path_parts, split_path};

pub(super) fn collect(
    model: &Model,
    files: &Files,
    changed: &BTreeMap<String, String>,
    rename: Option<&Rename>,
    edits: &mut Vec<RenameEdit>,
) -> Result<Vec<Object>, String> {
    let mut targets = Vec::new();
    for (path, original) in files {
        let text = changed.get(path).unwrap_or(original);
        let mut file = File {
            model,
            path,
            text,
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
    text: &'a str,
    rename: Option<&'a Rename<'a>>,
    edits: &'a mut Vec<RenameEdit>,
    targets: &'a mut Vec<Object>,
}

impl<'a> File<'a> {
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
            | "parametervaluescolumn" => "column",
            "defaulthierarchy" => "hierarchy",
            "connectiondetails" | "credential" => return Ok(()),
            "sourcecolumn" => {
                // Calculated partitions can inherit a qualified output header.
                // It is not a physical source, nor necessarily a model reference:
                // the partition could have created the same label explicitly.
                if let Some(r) = self.rename
                    && let Some(t) = home
                    && t.partitions
                        .iter()
                        .any(|p| p.kind == dax_model::PartitionKind::Calculated)
                    && let Some(value) = n.value()
                    && let Some((table, column)) = value.split_once('[')
                    && !table.is_empty()
                    && (r.matches("table", None, table)
                        || r.matches("column", Some(table), column.trim_end_matches(']')))
                {
                    return Err(error());
                }
                return Ok(());
            }
            "set" | "linguisticmetadata" | "columnorigin" | "excludedartifact" => {
                if let Some(r) = self.rename
                    && self.text[n.span().start..n.span().end]
                        .to_lowercase()
                        .contains(&r.old.name.to_lowercase())
                {
                    return Err(error());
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
            let parts = split_path(raw);
            let ranges = path_parts(raw);
            let name = parts.last().ok_or_else(error)?;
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
                    let t = table(name)?;
                    field(0, kind, None, &t.name);
                    home = Some(t);
                }
                ("function", [_]) => {
                    let f = self
                        .model
                        .functions
                        .iter()
                        .find(|f| same(&f.name, name))
                        .ok_or_else(error)?;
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
