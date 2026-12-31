use crate::bind::node_value;
use dax_contract::{Diagnostic, Location, Owner, Source};
use dax_core::{NodeKind as N, ParseArena};
use dax_model::{Model, Positions};

pub fn locate_model(model: &Model, diagnostics: &mut [Diagnostic]) {
    for d in diagnostics {
        if let Source::Model {
            table: Some(table),
            object,
            property,
        } = &d.span.source
            && property == "measure.expression"
            && let Some(measure) = model
                .tables
                .iter()
                .find(|t| &t.name == table)
                .and_then(|t| t.measures.iter().find(|m| &m.name == object))
            && let (Some(origin), Some(at)) = (&measure.generated, &measure.source)
        {
            let position = model.files[&at.file].positions.at(at.bytes.start);
            d.message = format!(
                "{} / {} for base {}: {}",
                origin.family,
                dax_core::quote_bracketed_name(object),
                dax_core::quote_bracketed_name(&origin.base),
                d.message
            );
            d.location = Some(Box::new(Location {
                line: position.line,
                column: position.column,
                object: Owner {
                    kind: "measure".into(),
                    table: Some(table.clone()),
                    name: object.clone(),
                },
            }));
            d.span = crate::file_span(at);
            d.fix = None;
            continue;
        }
        let Source::Tmdl { path } = &d.span.source else {
            continue;
        };
        let Some(file) = model.files.get(path.as_str()) else {
            continue;
        };
        let byte = d.span.start as usize;
        let position = file.positions.at(byte);
        let owner = if d.span.start == d.span.end && position.column > 1 {
            file.owner(byte - 1).or_else(|| file.owner(byte))
        } else {
            file.owner(byte)
        };
        let object = match owner {
            Some(o) => Owner {
                kind: o.kind.clone(),
                name: o.name.clone(),
                table: o.table.clone(),
            },
            None => Owner {
                kind: "file".into(),
                name: path.clone(),
                table: None,
            },
        };
        d.location = Some(Box::new(Location {
            line: position.line,
            column: position.column,
            object,
        }));
    }
}

pub fn query_start() -> Box<Location> {
    Box::new(Location {
        line: 1,
        column: 1,
        object: Owner {
            kind: "query".into(),
            name: "query".into(),
            table: None,
        },
    })
}

/// Use the original syntax, including DEFINE declarations and query-local cycles.
pub fn locate_query(tree: &ParseArena, text: &str, diagnostics: &mut [Diagnostic]) -> Vec<Owner> {
    let mut objects = Vec::new();
    if let Some(root) = tree.root() {
        for section in tree
            .children(root)
            .iter()
            .filter_map(|c| c.node())
            .filter(|id| tree.nodes[id.index()].kind == N::DefineSection)
        {
            for id in tree.declarations(section) {
                let kind = match tree.nodes[id.index()].kind {
                    N::MeasureDefinition => "measure",
                    N::ColumnDefinition => "column",
                    N::TableDefinition => "table",
                    N::FunctionDefinition => "function",
                    N::QueryVariableDefinition => "variable",
                    _ => continue,
                };
                let Some(decl) = tree.declaration(id) else {
                    continue;
                };
                let (table, name) = if let Some(n) = decl.name.node() {
                    match tree.qualified_name(n) {
                        Some((q, m)) => {
                            (Some(node_value(tree, text, q)), node_value(tree, text, m))
                        }
                        None => (None, node_value(tree, text, n)),
                    }
                } else if let Some(t) = decl.name.token() {
                    (None, tree.tokens[t.index()].value_text(text).into_owned())
                } else {
                    continue;
                };
                objects.push((
                    tree.trimmed_span(id),
                    Owner {
                        kind: kind.into(),
                        table,
                        name,
                    },
                ));
            }
        }
    }
    let positions = std::cell::LazyCell::new(|| Positions::new(text));
    for d in diagnostics {
        if !matches!(d.span.source, Source::Dax | Source::DaxFile { .. }) {
            continue;
        }
        let pos = positions.at(d.span.start as usize);
        let mut location = query_start();
        location.line = pos.line;
        location.column = pos.column;
        let i = objects.partition_point(|(span, _)| span.start <= d.span.start);
        if i > 0 && d.span.start <= objects[i - 1].0.end() {
            location.object = objects[i - 1].1.clone();
        }
        d.location = Some(location);
    }
    objects.into_iter().map(|(_, owner)| owner).collect()
}
