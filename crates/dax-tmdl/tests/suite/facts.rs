//! Reads the same facts from the syntax tree as `oracle/Program.cs` reads from TOM. This is a
//! test-only stand-in for a model loader: it covers just what the oracle writes.

use std::collections::BTreeMap;
use std::fmt::Write;

use dax_tmdl::{Node, Tree, split_path};
use sha2::{Digest, Sha256};

/// Object key -> field -> value. Empty values are left out.
pub type Facts = BTreeMap<String, BTreeMap<String, String>>;

pub fn extract(trees: &[Tree<'_>], digest: bool) -> Facts {
    let mut reader = Reader {
        digest,
        ..Reader::default()
    };
    for node in trees.iter().flat_map(|t| &t.nodes) {
        reader.top(node);
    }
    let mut order = reader.refs.clone();
    order.retain(|t| reader.tables.contains(t));
    for table in &reader.tables {
        if !order.contains(table) {
            order.push(table.clone());
        }
    }
    reader.put("order|tables", &[("value", Some(order.join("|")))]);
    reader.facts
}

fn name(node: &Node<'_>) -> String {
    node.name().unwrap_or_default().into_owned()
}

/// Value after `:` or `=`.
fn text(node: &Node<'_>) -> Option<String> {
    node.expression()
        .map(|e| e.text().to_owned())
        .or_else(|| node.value().map(|v| v.into_owned()))
}

fn objects<'t, 'a>(
    node: &'t Node<'a>,
    keyword: &'static str,
) -> impl Iterator<Item = &'t Node<'a>> {
    node.children
        .iter()
        .filter(move |c| c.is(keyword) && !c.is_ref())
}

fn property(node: &Node<'_>, keyword: &'static str) -> Option<String> {
    node.child(keyword).and_then(text)
}

fn property_is(node: &Node<'_>, keyword: &'static str, value: &str) -> Option<String> {
    property(node, keyword)
        .filter(|v| v.eq_ignore_ascii_case(value))
        .map(|_| "true".into())
}

fn hidden(node: &Node<'_>) -> Option<String> {
    let child = node.child("isHidden")?;
    text(child)
        .is_none_or(|v| v.is_empty() || v.eq_ignore_ascii_case("true"))
        .then(|| "true".into())
}

/// Object path as TOM's names joined with `|`.
fn path(node: &Node<'_>, keyword: &'static str) -> Option<String> {
    Some(split_path(&property(node, keyword)?).join("|"))
}

#[derive(Default)]
struct Reader {
    digest: bool,
    facts: Facts,
    tables: Vec<String>,
    refs: Vec<String>,
}

impl Reader {
    fn put(&mut self, key: &str, fields: &[(&str, Option<String>)]) {
        let facts = self.facts.entry(key.into()).or_default();
        for (field, value) in fields {
            let Some(value) = value.as_deref().filter(|v| !v.is_empty()) else {
                continue;
            };
            let mut value = value.to_owned();
            if self.digest && value.len() > 80 {
                let mut hash = format!("sha256:{}:", value.len());
                for byte in Sha256::digest(&value) {
                    write!(hash, "{byte:02x}").unwrap();
                }
                value = hash;
            }
            facts.insert((*field).into(), value);
        }
    }

    fn annotations(&mut self, key: &str, node: &Node<'_>) {
        for a in objects(node, "annotation") {
            let key = format!("annotation|{key}|{}", name(a));
            self.put(&key, &[("value", text(a))]);
        }
    }

    fn top(&mut self, node: &Node<'_>) {
        let name = name(node);
        if node.is_ref() {
            if node.is("table") {
                self.refs.push(name);
            }
            return;
        }
        let described = [
            ("expression", text(node)),
            ("description", node.description()),
        ];
        match node.keyword().to_ascii_lowercase().as_str() {
            "model" => {
                self.annotations("model", node);
                for child in node.children.iter().filter(|c| !c.is("annotation")) {
                    self.top(child);
                }
            }
            "annotation" => {
                let key = format!("annotation|model|{name}");
                self.put(&key, &[("value", text(node))]);
            }
            "table" => self.table(node, &name),
            "relationship" => {
                let both = property_is(node, "crossFilteringBehavior", "bothDirections");
                self.put(
                    &format!("relationship|{name}"),
                    &[
                        ("from", path(node, "fromColumn")),
                        ("to", path(node, "toColumn")),
                        ("inactive", property_is(node, "isActive", "false")),
                        ("bothDirections", both),
                    ],
                );
            }
            "expression" => self.put(&format!("expression|{name}"), &described),
            "function" => self.put(&format!("function|{name}"), &described),
            "role" => {
                self.put(&format!("role|{name}"), &[]);
                for p in objects(node, "tablePermission") {
                    let key = format!("tablePermission|{name}|{}", self::name(p));
                    self.put(&key, &[("expression", text(p))]);
                }
            }
            // `culture` is the older keyword. As a property it has no name.
            "culture" | "cultureinfo" if node.header.name.is_some() => {
                let captions: usize = objects(node, "translations").map(captions).sum();
                let captions = (captions > 0).then(|| captions.to_string());
                self.put(&format!("culture|{name}"), &[("translations", captions)]);
            }
            "perspective" => {
                let mut tables: Vec<_> =
                    objects(node, "perspectiveTable").map(self::name).collect();
                tables.sort();
                let key = format!("perspective|{name}");
                self.put(&key, &[("tables", Some(tables.join("|")))]);
            }
            _ => {}
        }
    }

    fn table(&mut self, node: &Node<'_>, table: &str) {
        if !self.tables.iter().any(|t| t == table) {
            self.tables.push(table.into());
        }
        let key = format!("table|{table}");
        let description = ("description", node.description());
        self.put(&key, &[description, ("isHidden", hidden(node))]);
        self.annotations(&key, node);
        for column in objects(node, "column") {
            let key = format!("column|{table}|{}", name(column));
            self.column_or_measure(&key, column);
            self.put(
                &key,
                &[
                    ("sourceColumn", property(column, "sourceColumn")),
                    ("dataType", property(column, "dataType")),
                    ("sortByColumn", path(column, "sortByColumn")),
                ],
            );
        }
        for measure in objects(node, "measure") {
            let key = format!("measure|{table}|{}", name(measure));
            self.column_or_measure(&key, measure);
            let format = property(measure, "formatStringDefinition");
            let detail = property(measure, "detailRowsDefinition");
            let kpi = |k| measure.child("kpi").and_then(|kpi| property(kpi, k));
            self.put(
                &key,
                &[
                    ("formatStringDefinition", format),
                    ("detailRowsDefinition", detail),
                    ("kpiTarget", kpi("targetExpression")),
                    ("kpiStatus", kpi("statusExpression")),
                ],
            );
        }
        for hierarchy in objects(node, "hierarchy") {
            let levels: Vec<_> = objects(hierarchy, "level")
                .map(|l| format!("{}={}", name(l), path(l, "column").unwrap_or_default()))
                .collect();
            let key = format!("hierarchy|{table}|{}", name(hierarchy));
            self.put(&key, &[("levels", Some(levels.join("|")))]);
        }
        for partition in objects(node, "partition") {
            let kind = text(partition).unwrap_or_default();
            if !kind.eq_ignore_ascii_case("calculationGroup") {
                let has_text = ["m", "calculated"].contains(&kind.as_str());
                let source = property(partition, "source").filter(|_| has_text);
                let key = format!("partition|{table}|{}", name(partition));
                self.put(&key, &[("expression", source)]);
            }
        }
        for item in objects(node, "calculationGroup").flat_map(|g| objects(g, "calculationItem")) {
            let format = property(item, "formatStringDefinition");
            self.put(
                &format!("calcItem|{table}|{}", name(item)),
                &[
                    ("description", item.description()),
                    ("expression", text(item)),
                    ("formatStringDefinition", format),
                ],
            );
        }
        for calendar in objects(node, "calendar") {
            self.put(&format!("calendar|{table}|{}", name(calendar)), &[]);
        }
    }

    fn column_or_measure(&mut self, key: &str, node: &Node<'_>) {
        self.put(
            key,
            &[
                ("description", node.description()),
                ("isHidden", hidden(node)),
                ("formatString", property(node, "formatString")),
                ("displayFolder", property(node, "displayFolder")),
                ("expression", text(node)),
            ],
        );
        self.annotations(key, node);
    }
}

fn captions(node: &Node<'_>) -> usize {
    let own = node.is("caption") && text(node).is_some_and(|v| !v.is_empty());
    usize::from(own) + node.children.iter().map(captions).sum::<usize>()
}
