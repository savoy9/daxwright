//! Arity is checked by `check`. A changed parameter type needs additional
//! evidence at each supplied argument; do not assume engine conversions.
use dax_contract::{Diagnostic, Severity, Source, SourceSpan, library::LibraryReport};
use dax_core::{NodeKind as N, ParseOptions, SourceKind, parse};
use dax_model::Load;
use dax_semantics::{Bindings, Target, bind, bind_model, file_span};
use std::collections::HashMap;

fn hints(load: &Load, name: &str) -> Option<Vec<String>> {
    let body = load
        .model
        .functions
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(name))?
        .expression
        .as_ref()?
        .text();
    let tree = parse(
        body,
        ParseOptions {
            source_kind: SourceKind::UdfBody,
            ..Default::default()
        },
    );
    let lambda = tree.children(tree.root()?).first()?.node()?;
    let params = tree.children(lambda).first()?.node()?;
    Some(
        tree.declarations(params)
            .map(|p| {
                tree.descendant_nodes(p, false)
                    .filter(|n| matches!(tree.nodes[n.index()].kind, N::TypeHint | N::SubtypeHint))
                    .map(|n| tree.trimmed_span(n).text(body).to_ascii_uppercase())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect(),
    )
}

pub(super) fn check(
    report: &mut LibraryReport,
    original: &Load,
    candidate: &Load,
    queries: &[(String, String)],
) {
    let mut changed = HashMap::new();
    for change in &report.changes {
        let (Some(old), Some(new)) = (
            hints(original, &change.name),
            hints(candidate, &change.name),
        ) else {
            continue;
        };
        for (i, (before, after)) in old.iter().zip(new).enumerate() {
            if before != &after && !after.is_empty() && after != "ANYVAL" {
                changed.insert((change.name.to_lowercase(), i), after);
            }
        }
    }
    if changed.is_empty() {
        return;
    }
    let first = report.diagnostics.len();
    let mut inspect = |bindings: &Bindings,
                       text: &str,
                       expression: Option<&dax_model::Expression>,
                       source: Source| {
        let tree = &bindings.syntax;
        let Some(root) = tree.root() else { return };
        for call in tree.descendant_nodes(root, false) {
            if tree.nodes[call.index()].kind != N::CallExpression {
                continue;
            }
            let Some(Target::Function(name)) = bindings.target(call) else {
                continue;
            };
            for (i, arg) in tree.argument_slots(call).enumerate() {
                let (Some(arg), Some(hint)) = (arg, changed.get(&(name.to_lowercase(), i))) else {
                    continue;
                };
                let at = tree.trimmed_span(arg);
                if tree.nodes[arg.index()].kind == N::LiteralExpression
                    && (hint == "SCALAR"
                        || hint == "NUMERIC" && at.text(text).parse::<f64>().is_ok())
                {
                    continue;
                }
                if hint == "TABLE" && matches!(bindings.target(arg), Some(Target::Table(_))) {
                    continue;
                }
                let span = expression
                    .and_then(|e| e.file_span(at.start as usize..at.end() as usize))
                    .map_or_else(
                        || SourceSpan {
                            source: source.clone(),
                            start: at.start,
                            end: at.end(),
                        },
                        |at| file_span(&at),
                    );
                report.diagnostics.push(Diagnostic {
                    code: "unchecked-argument-type".into(),
                    severity: Severity::Warning,
                    span,
                    location: None,
                    fix: None,
                    message: format!(
                        "{name} argument {}: cannot prove compatibility with changed type {hint}.",
                        i + 1
                    ),
                });
            }
        }
    };
    for body in bind_model(&candidate.model) {
        inspect(
            &body.bindings,
            body.expression.text(),
            Some(body.expression),
            Source::Model {
                table: body.table.map(Into::into),
                object: body.object.into(),
                property: body.property.into(),
            },
        );
    }
    for (path, text) in queries {
        inspect(
            &bind(&candidate.model, text, SourceKind::Query, None),
            text,
            None,
            Source::DaxFile { path: path.clone() },
        );
    }
    dax_semantics::locate_model(&candidate.model, &mut report.diagnostics[first..]);
}
