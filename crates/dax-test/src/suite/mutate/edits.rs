use dax_contract::{Mutation, MutationVerdict, Source, SourceSpan};
use dax_core::{NodeId, NodeKind, TextSpan};
use dax_model::{Expression, Model};
use dax_semantics::{SourceKind, Target, bind, file_span};

struct Edit {
    start: u32,
    end: u32,
    replacement: String,
    suggestion: String,
}

pub(super) fn generate(
    model: &Model,
    table: &str,
    name: &str,
    body: &Expression,
    limit: usize,
) -> (Vec<Mutation>, usize) {
    let text = body.text();
    let b = bind(model, text, SourceKind::Measure, Some(table));
    let tree = &b.syntax;
    let span = |id: NodeId| tree.trimmed_span(id);
    let source = |id| span(id).text(text);
    let mut edits = vec![];
    let mut add = |at: TextSpan, replacement: &str, suggestion: String| {
        edits.push(Edit {
            start: at.start,
            end: at.end(),
            replacement: replacement.into(),
            suggestion,
        });
    };
    for id in tree.descendant_nodes(tree.root().expect("checked measure"), false) {
        match tree.nodes[id.index()].kind {
            NodeKind::BinaryExpression => {
                let parts = tree.children(id);
                let Some(op) = parts[1].token() else { continue };
                let at = tree.tokens[op.index()].span;
                let replacement = match at.text(text) {
                    "<=" => "<",
                    ">=" => ">",
                    _ => continue,
                };
                add(
                    at,
                    replacement,
                    format!(
                        "Test the boundary where {} equals {}.",
                        source(parts[0].node().unwrap()),
                        source(parts[2].node().unwrap())
                    ),
                );
            }
            NodeKind::CallExpression => {
                let Some(Target::Builtin(function)) = b.target(id) else {
                    continue;
                };
                let Some(args) = tree.argument_slots(id).collect::<Option<Vec<_>>>() else {
                    continue;
                };
                match (*function, args.as_slice()) {
                    ("ALLSELECTED", [arg, ..]) => add(
                        span(tree.callee(id).unwrap()),
                        "ALL",
                        format!(
                            "Select a strict subset of {} with a slicer and assert the selected total.",
                            source(*arg)
                        ),
                    ),
                    ("KEEPFILTERS", [arg]) => add(
                        span(id),
                        source(*arg),
                        format!(
                            "Apply an outer filter excluding rows matching {} and assert the intersection.",
                            source(*arg)
                        ),
                    ),
                    ("CALCULATE" | "CALCULATETABLE", _) => {
                        for pair in args.windows(2) {
                            let start = span(pair[0]).end();
                            let end = span(pair[1]).end();
                            add(
                                TextSpan {
                                    start,
                                    length: end - start,
                                },
                                "",
                                format!(
                                    "Include rows both inside and outside {} and assert the filtered total.",
                                    source(pair[1])
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    edits.sort_by_key(|e| (e.start, e.end));
    let omitted = edits.len().saturating_sub(limit);
    let mutations = edits
        .into_iter()
        .take(limit)
        .map(|edit| {
            let range = edit.start as usize..edit.end as usize;
            let span = body.file_span(range.clone()).map_or_else(
                || SourceSpan {
                    source: Source::Model {
                        table: Some(table.into()),
                        object: name.into(),
                        property: "measure.expression".into(),
                    },
                    start: edit.start,
                    end: edit.end,
                },
                |s| file_span(&s),
            );
            let mut dax = text.to_owned();
            dax.replace_range(range.clone(), &edit.replacement);
            Mutation {
                span,
                original: text[range].to_owned(),
                replacement: edit.replacement,
                dax,
                suggestion: edit.suggestion,
                verdict: MutationVerdict::NotRun {
                    reason: "The unchanged tests did not complete.".into(),
                },
            }
        })
        .collect();
    (mutations, omitted)
}
