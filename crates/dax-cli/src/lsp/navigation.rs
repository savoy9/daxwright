use dax_contract::{
    Source, SourceSpan,
    impact::{Evidence, Object},
};
use dax_core::{NodeKind, TextSpan, quote_bracketed_name};
use dax_model::{Expression, Model};
use dax_semantics::{Bindings, Target, file_span, impact::ReferenceIndex};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Symbol {
    pub definition: Option<SourceSpan>,
    pub hover: Option<String>,
    pub references: Vec<SourceSpan>,
}

#[derive(Default)]
pub struct Navigation {
    symbols: BTreeMap<Object, Symbol>,
    pub partial: bool,
}

fn key(kind: &str, table: Option<&str>, name: &str) -> Object {
    Object {
        kind: kind.into(),
        table: table.map(str::to_owned),
        name: name.into(),
    }
}

fn parameters(tree: &dax_core::ParseArena, lambda: dax_core::NodeId, text: &str) -> Option<String> {
    let list = tree.children(lambda).first()?.node()?;
    (tree.nodes[list.index()].kind == NodeKind::ParameterList)
        .then(|| tree.trimmed_span(list).text(text).to_owned())
}

fn builtin(name: &str) -> Option<String> {
    let function = dax_semantics::lookup(name)?;
    let args = function
        .arguments
        .iter()
        .map(|arg| {
            let mut s = if arg.optional {
                format!("[{}]", arg.name)
            } else {
                arg.name.into()
            };
            if arg.repeat_group.is_some() {
                s.push_str("...");
            }
            s
        })
        .collect::<Vec<_>>();
    Some(format!("{name}({})", args.join(", ")))
}

impl Navigation {
    pub fn declarations(&mut self, model: &Model) {
        let mut add = |object, at: &Option<dax_model::Source>, hover| {
            self.symbols.insert(
                object,
                Symbol {
                    definition: at.as_ref().map(file_span),
                    hover,
                    references: vec![],
                },
            );
        };
        for t in &model.tables {
            let home = Some(t.name.as_str());
            add(key("table", None, &t.name), &t.source, None);
            for c in &t.columns {
                add(key("column", home, &c.name), &c.source, None);
            }
            for m in &t.measures {
                let hover = m
                    .expression
                    .as_ref()
                    .map(|e| format!("{} = {}", quote_bracketed_name(&m.name), e.text()));
                add(key("measure", home, &m.name), &m.source, hover);
            }
            for c in &t.calendars {
                add(key("calendar", home, &c.name), &c.source, None);
            }
        }
        for f in &model.functions {
            add(key("function", None, &f.name), &f.source, None);
        }
        for r in &model.relationships {
            add(key("relationship", None, &r.name), &r.source, None);
        }
    }

    pub fn model_body(&mut self, body: &dax_semantics::BoundExpression<'_, &Bindings>) {
        let tree = &body.bindings.syntax;
        if body.kind == dax_core::SourceKind::UdfBody
            && tree.diagnostics.is_empty()
            && let Some(root) = tree.root()
            && let Some(lambda) = tree.children(root).first().and_then(|c| c.node())
            && let Some(args) = parameters(tree, lambda, body.expression.text())
        {
            self.symbols
                .entry(key("function", None, body.object))
                .or_default()
                .hover = Some(format!("{}{args}", body.object));
        }
        self.locals(body.bindings, body.expression.text(), |span| {
            mapped(body.expression, span)
        });
    }

    pub fn query(&mut self, index: &mut ReferenceIndex<'_>, path: &str, text: &str) {
        let bindings = index.add_query(path, text);
        self.locals(&bindings, text, |s| {
            Some(SourceSpan {
                source: Source::DaxFile { path: path.into() },
                start: s.start,
                end: s.end(),
            })
        });
    }

    // Built-ins and locals have binder targets but no model impact edges.
    fn locals(
        &mut self,
        bindings: &Bindings,
        text: &str,
        span: impl Fn(TextSpan) -> Option<SourceSpan>,
    ) {
        let tree = &bindings.syntax;
        if !tree.diagnostics.is_empty() {
            return;
        }
        let Some(root) = tree.root() else { return };
        let mut locals = HashMap::new();
        for id in tree.descendant_nodes(root, false) {
            let Some(decl) = tree.declaration(id) else {
                continue;
            };
            let name = if let Some(n) = decl.name.node() {
                tree.trimmed_span(tree.qualified_name(n).map_or(n, |(_, member)| member))
            } else if let Some(t) = decl.name.token() {
                tree.tokens[t.index()].span
            } else {
                continue;
            };
            let Some(definition) = span(name) else {
                continue;
            };
            let local = key("local", file(&definition), &definition.start.to_string());
            let hover = decl
                .initializer
                .and_then(|init| match tree.nodes[id.index()].kind {
                    NodeKind::FunctionDefinition => parameters(tree, init, text)
                        .map(|args| format!("{}{args}", name.text(text))),
                    NodeKind::MeasureDefinition => Some(format!(
                        "{} = {}",
                        name.text(text),
                        tree.trimmed_span(init).text(text)
                    )),
                    _ => None,
                });
            locals.insert(id, local.clone());
            self.symbols.insert(
                local,
                Symbol {
                    definition: Some(definition),
                    hover,
                    references: vec![],
                },
            );
        }
        for r in tree.references(text) {
            let Some(at) = span(tree.trimmed_span(r.node)) else {
                continue;
            };
            let symbol = match bindings.target(r.node) {
                Some(Target::Builtin(name)) => self
                    .symbols
                    .entry(key("builtin", None, name))
                    .or_insert_with(|| Symbol {
                        hover: builtin(name),
                        ..Default::default()
                    }),
                Some(
                    Target::Variable(id)
                    | Target::Parameter(id)
                    | Target::QueryMeasure(id)
                    | Target::QueryTable(id)
                    | Target::QueryColumn(id)
                    | Target::QueryFunction(id),
                ) => {
                    let Some(symbol) = locals.get(id).and_then(|k| self.symbols.get_mut(k)) else {
                        continue;
                    };
                    symbol
                }
                _ => continue,
            };
            symbol.references.push(at);
        }
    }

    pub fn collect(&mut self, index: &ReferenceIndex<'_>, files: &BTreeMap<PathBuf, super::Text>) {
        self.partial |= index.has_gaps();
        for (object, span, via) in index.occurrences() {
            let at = match &span.source {
                Source::Tmdl { path } if via == Evidence::Endpoint => {
                    let raw = &files[Path::new(path)].value[span.start as usize..span.end as usize];
                    let parts = dax_tmdl::path_parts(raw);
                    let [table, column] = parts.as_slice() else {
                        self.partial = true;
                        continue;
                    };
                    let part = if object.kind == "table" {
                        table
                    } else {
                        column
                    };
                    Some(SourceSpan {
                        start: span.start + part.start as u32,
                        end: span.start + part.end as u32,
                        source: span.source.clone(),
                    })
                }
                Source::Model {
                    table,
                    object,
                    property,
                } if property == "measure.expression" => {
                    self.partial = true;
                    self.symbols
                        .get(&key("measure", table.as_deref(), object))
                        .and_then(|s| s.definition.clone())
                }
                _ => Some(span.clone()),
            };
            if let Some(at) = at {
                self.symbols
                    .entry(object.clone())
                    .or_default()
                    .references
                    .push(at);
            }
        }
    }

    pub fn at(&self, path: &Path, byte: usize) -> Option<&Symbol> {
        // In T[C] the table's qualifier is narrower than the full column
        // reference. A bare [C] can also imply a table read at the same span.
        let mut best = None;
        let mut hit = None;
        for (priority, symbol) in self.symbols.iter().filter_map(|(key, symbol)| {
            let width = symbol
                .definition
                .iter()
                .chain(&symbol.references)
                .filter(|s| {
                    file(s).is_some_and(|p| Path::new(p) == path)
                        && (s.start as usize..s.end as usize).contains(&byte)
                })
                .map(|s| s.end - s.start)
                .min()?;
            Some(((width, key.kind == "table"), symbol))
        }) {
            if best.is_none_or(|old| priority < old) {
                best = Some(priority);
                hit = Some(symbol);
            } else if best == Some(priority) {
                // A recipe template can stand for several generated measures.
                hit = None;
            }
        }
        hit
    }
}

pub fn file(span: &SourceSpan) -> Option<&str> {
    match &span.source {
        Source::DaxFile { path } | Source::Tmdl { path } => Some(path),
        _ => None,
    }
}

fn mapped(expr: &Expression, span: TextSpan) -> Option<SourceSpan> {
    expr.file_span(span.start as usize..span.end() as usize)
        .as_ref()
        .map(file_span)
}
