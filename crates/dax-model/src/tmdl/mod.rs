//! Accumulate partial declarations before resolving references. Only this layer
//! needs to distinguish a TMDL default property from an ordinary one.

use super::*;
use alloc::collections::{BTreeMap, btree_map::Entry};
use alloc::format;
pub use dax_tmdl::Severity;
use dax_tmdl::{Node, Operator, Span, split_path};

mod bim;
mod build;
pub use bim::load_bim;
mod preview;
mod schema;
use schema::{Decode, Kind};

#[derive(Clone, Debug)]
pub struct Diagnostic {
    /// Stable identifier. Syntax diagnostics retain their daxwright-tmdl codes.
    pub code: &'static str,
    pub severity: Severity,
    pub source: Source,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct Load {
    pub model: Model,
    pub diagnostics: Vec<Diagnostic>,
}

impl Load {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }
}

/// Load a folder given `(file identifier, contents)` pairs. Pass files in folder
/// order (sorted files before subfolders) for objects without an explicit `ref`.
/// Nothing borrows the input. A fragment need not include model.tmdl or database.tmdl.
pub fn load_tmdl<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Load {
    let mut loader = Loader::default();
    let mut root = Object {
        kind: "model".into(),
        name: "Model".into(),
        ..Object::default()
    };
    let mut database = Object {
        kind: "database".into(),
        ..Object::default()
    };
    for (file, contents) in files {
        let file = Arc::from(file);
        let tree = dax_tmdl::parse(contents);
        for d in tree.diagnostics {
            loader.diagnostics.push(Diagnostic {
                code: d.code.as_str(),
                severity: d.severity(),
                source: location(&file, d.span),
                message: d.code.message().into(),
            });
        }
        for node in &tree.nodes {
            if node.is_ref() {
                loader.reference(&file, node);
            } else if node.is("database") {
                loader.declare(&file, &mut database, node);
            } else if node.is("model") {
                loader.declare(&file, &mut root, node);
            } else if schema::kind(
                "model",
                &node.keyword().to_ascii_lowercase(),
                node.header.name.is_some(),
            ) == Kind::Property
            {
                loader.error(
                    "misplaced-property",
                    declaration(&file, node),
                    "a property needs a containing object".into(),
                );
            } else {
                loader.member(&file, &mut root, node);
            }
        }
        loader.files.insert(
            file,
            Arc::new(FileIndex {
                positions: Positions::new(contents),
                owners: core::mem::take(&mut loader.owners),
            }),
        );
    }
    let level = database.integer("compatibilitylevel");
    let model = loader.model(&root, level);
    Load {
        model,
        diagnostics: loader.diagnostics,
    }
}

fn location(file: &Arc<str>, span: Span) -> Source {
    Source {
        file: file.clone(),
        bytes: span.start..span.end,
    }
}

fn declaration(file: &Arc<str>, n: &Node<'_>) -> Source {
    location(file, n.header.name.unwrap_or(n.header.keyword).span)
}

struct Field {
    at: Source,
    value: Expression,
}

#[derive(Default)]
struct Object {
    kind: String,
    name: String,
    source: Option<Source>,
    description: Option<String>,
    fields: BTreeMap<String, Field>,
    children: Vec<Object>,
    index: BTreeMap<(String, String), usize>,
    generated: BTreeMap<(String, String), usize>,
}

impl Object {
    fn all<'a>(&'a self, kind: &'static str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter(move |child| child.kind == kind)
    }

    fn child(&self, kind: &'static str) -> Option<&Self> {
        self.all(kind).next()
    }

    fn find(&self, kind: &str, name: &str) -> Option<&Self> {
        let key = (kind.into(), name.to_lowercase());
        let i = self.index.get(&key).or_else(|| self.generated.get(&key))?;
        self.children.get(*i)
    }

    fn generated_name(&self, kind: &str) -> Option<String> {
        let base = match kind {
            "measure" => "Measure",
            "table" => "Table",
            "column" => "Column",
            _ => return None,
        };
        let mut name = String::from(base);
        let mut suffix = 1;
        while self.find(kind, &name).is_some() {
            name = format!("{base} {suffix}");
            suffix += 1;
        }
        Some(name)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(|f| f.value.text())
    }

    fn string(&self, key: &str) -> Option<String> {
        self.text(key).map(String::from)
    }

    fn decoded<T: Decode>(&self, key: &str) -> Option<T> {
        T::decode(self.text(key)?)
    }

    fn integer(&self, key: &str) -> Option<i32> {
        self.text(key)?.parse().ok()
    }

    fn flag(&self, key: &str) -> bool {
        self.text(key)
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }

    fn expression(&self, key: &str) -> Option<Expression> {
        Some(self.fields.get(key)?.value.clone())
    }

    fn definition(&self, key: &'static str) -> Option<Expression> {
        self.child(key)?.expression("expression")
    }

    fn description(&self) -> Option<String> {
        self.description
            .clone()
            .or_else(|| self.string("description"))
    }
}

#[derive(Default)]
struct Loader {
    files: BTreeMap<Arc<str>, Arc<FileIndex>>,
    owners: BTreeMap<usize, Option<positions::Declaration>>,
    diagnostics: Vec<Diagnostic>,
    table_order: BTreeMap<String, usize>,
}

impl Loader {
    fn error(&mut self, code: &'static str, source: Source, message: String) {
        self.diagnostics.push(Diagnostic {
            code,
            severity: Severity::Error,
            source,
            message,
        });
    }

    fn reference(&mut self, file: &Arc<str>, n: &Node<'_>) {
        let key = n.keyword().to_ascii_lowercase();
        if schema::kind("model", &key, true) != Kind::Named
            || n.header.name.is_none_or(|t| split_path(t.text).len() != 1)
            || n.header.operator.is_some()
            || !n.children.is_empty()
        {
            self.error(
                "invalid-ref",
                declaration(file, n),
                "expected a top-level object name after ref".into(),
            );
        } else if n.is("table")
            && let Some(name) = n.name()
        {
            // A missing ref target is ignored by TOM. It never creates a table.
            let next = self.table_order.len();
            self.table_order.entry(name.into_owned()).or_insert(next);
        }
    }

    fn declare(&mut self, file: &Arc<str>, obj: &mut Object, n: &Node<'_>) {
        let at = declaration(file, n);
        if obj.source.is_none() {
            obj.source = Some(at.clone());
            if let Some(name) = n.name() {
                obj.name = name.into_owned();
            }
        } else if matches!(obj.kind.as_str(), "database" | "model")
            && n.name().is_some_and(|name| name != obj.name)
        {
            self.error(
                "duplicate-object",
                at,
                format!("{} is already declared as {}", n.keyword(), obj.name),
            );
            return;
        }
        // Unnamed children (KPI, format string, etc.) belong to their named parent.
        if !obj.name.is_empty() {
            let span = n.span();
            let parent = self
                .owners
                .range(..=span.start)
                .next_back()
                .and_then(|(_, d)| d.clone());
            let table = parent.as_ref().and_then(|p| match p.kind.as_str() {
                "table" => Some(p.name.clone()),
                _ => p.table.clone(),
            });
            let owner = match (&*obj.kind, &parent) {
                ("tablepermission", Some(role)) => positions::Declaration {
                    kind: role.kind.clone(),
                    name: role.name.clone(),
                    table: Some(obj.name.clone()),
                },
                _ => positions::Declaration {
                    kind: obj.kind.clone(),
                    name: obj.name.clone(),
                    table,
                },
            };
            self.owners.insert(span.start, Some(owner));
            self.owners.entry(span.end).or_insert(parent);
        }
        if let Some(description) = n.description() {
            if obj.description.is_some() || obj.fields.contains_key("description") {
                self.error(
                    "duplicate-property",
                    at.clone(),
                    "description is already set".into(),
                );
            } else {
                obj.description = Some(description);
            }
        }
        if n.header.operator.is_some() {
            if let Some(key) = schema::default_property(&obj.kind) {
                self.field(file, obj, n, key, true);
            } else {
                self.error(
                    "unexpected-value",
                    at,
                    format!("{} has no default property", n.keyword()),
                );
            }
        }
        // Translations name objects without declaring them. Connection details and
        // credentials have provider-specific keys, not model properties.
        if !matches!(
            obj.kind.as_str(),
            "translations" | "connectiondetails" | "credential"
        ) {
            for child in &n.children {
                self.member(file, obj, child);
            }
        }
    }

    fn member(&mut self, file: &Arc<str>, parent: &mut Object, n: &Node<'_>) {
        let key = n.keyword().to_ascii_lowercase();
        let at = declaration(file, n);
        if n.is_ref() {
            self.error(
                "invalid-ref",
                at,
                "ref is only allowed at the top level".into(),
            );
            return;
        }
        let kind = schema::kind(&parent.kind, &key, n.header.name.is_some());
        match kind {
            Kind::Unknown => {
                self.error(
                    "unknown-keyword",
                    location(file, n.header.keyword.span),
                    format!(
                        "{} is not a property or object of {}",
                        n.keyword(),
                        parent.kind
                    ),
                );
                return;
            }
            Kind::Property => return self.field(file, parent, n, &key, false),
            Kind::Repeated => {
                let mut item = Object {
                    kind: key,
                    ..Object::default()
                };
                self.declare(file, &mut item, n);
                if matches!(
                    item.kind.as_str(),
                    "calendarcolumngroup" | "associatedcolumn" | "column" | "groupbycolumn"
                ) {
                    parent.children.push(item);
                }
                return;
            }
            Kind::Named if n.header.name.is_none() => {
                if !self
                    .diagnostics
                    .iter()
                    .rev()
                    .any(|d| d.source == at && d.code == "missing-name")
                {
                    self.error("missing-name", at, format!("{} needs a name", n.keyword()));
                }
                return;
            }
            Kind::Single if n.header.name.is_some() => {
                self.error(
                    "unexpected-name",
                    at,
                    format!("{} takes no name", n.keyword()),
                );
                return;
            }
            _ => {}
        }

        let name = n.name().unwrap_or_default();
        // Merge by the declared name, even when TOM will generate a display name
        // for `''`. Two such declarations can still conflict on a property.
        let generated = if kind == Kind::Named && name.is_empty() {
            parent.generated_name(&key)
        } else {
            None
        };
        let declared = (key.clone(), name.to_lowercase());
        if parent.generated.contains_key(&declared) {
            self.error(
                "duplicate-object",
                at,
                format!("{} {name} conflicts with a generated name", n.keyword()),
            );
            return;
        }
        let index = parent.index.entry(declared);
        let i = match index {
            Entry::Vacant(slot) => {
                let i = *slot.insert(parent.children.len());
                if let Some(name) = &generated {
                    parent
                        .generated
                        .insert((key.clone(), name.to_lowercase()), i);
                }
                parent.children.push(Object {
                    kind: key,
                    name: generated.unwrap_or_else(|| name.into_owned()),
                    source: Some(at),
                    ..Object::default()
                });
                i
            }
            Entry::Occupied(slot) => {
                let i = *slot.get();
                if !name.is_empty() && parent.children[i].name != name {
                    self.error(
                        "duplicate-object",
                        at,
                        format!(
                            "{} {name} is already declared with different casing",
                            n.keyword()
                        ),
                    );
                    return;
                }
                i
            }
        };
        self.declare(file, &mut parent.children[i], n);
    }

    fn field(&mut self, file: &Arc<str>, obj: &mut Object, n: &Node<'_>, key: &str, default: bool) {
        let at = declaration(file, n);
        if !default && (n.header.name.is_some() || !n.children.is_empty()) {
            self.error(
                "invalid-property",
                at,
                format!("expected {}: value", n.keyword()),
            );
            return;
        }
        let value = Expression::read(file, n);
        let value = if schema::flag(key)
            && n.header.value.is_none_or(|v| v.text.is_empty())
            && n.block.is_none()
        {
            Expression::from("true")
        } else if let Some(value) = value {
            if !default && n.header.value.is_some_and(|t| t.text.is_empty()) && n.block.is_none() {
                if matches!(n.header.operator, Some((Operator::Equals, _))) {
                    self.error(
                        "missing-value",
                        at,
                        format!("{} needs a value", n.keyword()),
                    );
                }
                return;
            }
            value
        } else {
            self.error(
                "missing-value",
                at,
                format!("{} needs a value", n.keyword()),
            );
            return;
        };
        let source = n
            .header
            .value
            .filter(|t| !t.text.is_empty())
            .map_or(at.clone(), |t| location(file, t.span));
        if !schema::valid(&obj.kind, key, value.text()) {
            self.error(
                "invalid-value",
                source,
                format!("invalid value for {}", n.keyword()),
            );
            return;
        }
        if obj.fields.contains_key(key) || key == "description" && obj.description.is_some() {
            let code = if default {
                "duplicate-object"
            } else {
                "duplicate-property"
            };
            self.error(
                code,
                at,
                format!("{} {} already defines {key}", obj.kind, obj.name),
            );
            return;
        }
        obj.fields.insert(key.into(), Field { at: source, value });
    }
}
