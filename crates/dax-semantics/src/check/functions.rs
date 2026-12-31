use crate::{Bindings, NodeId, ParseArena, SourceKind, Target, bind};
use dax_contract::{Diagnostic, Severity, SourceSpan};
use dax_core::{NodeKind as N, parse};
use dax_model::Model;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Signatures {
    model: HashMap<String, Option<Signature>>,
    query: HashMap<NodeId, Option<Signature>>,
}

impl Signatures {
    pub(super) fn check(
        &mut self,
        model: &Model,
        b: &Bindings,
        call: NodeId,
        text: &str,
        skip_edges: &mut HashSet<NodeId>,
        span: impl FnOnce() -> SourceSpan,
    ) -> Option<Diagnostic> {
        let tree = &b.syntax;
        let signature = match b.target(call)? {
            Target::Function(name) => self.model.entry(name.clone()).or_insert_with(|| {
                let body = model
                    .functions
                    .iter()
                    .find(|f| f.name == *name)?
                    .expression
                    .as_ref()?;
                let syntax = parse(body.text(), bind::parse_options(SourceKind::UdfBody));
                if !syntax.diagnostics.is_empty() {
                    return None;
                }
                let lambda = syntax.children(syntax.root()?).first()?.node()?;
                Signature::read(name.clone(), &syntax, lambda, body.text())
            }),
            Target::QueryFunction(id) => self.query.entry(*id).or_insert_with(|| {
                let decl = tree.declaration(*id)?;
                let name = bind::node_value(tree, text, decl.name.node()?);
                Signature::read(name, tree, decl.initializer?, text)
            }),
            _ => {
                skip_edges.insert(call);
                return None;
            }
        };
        let (code, severity, message) = match signature {
            Some(s) => {
                // A reference parameter can inspect a name without evaluating it.
                for (arg, reference) in tree.argument_slots(call).zip(&s.references) {
                    if *reference && let Some(id) = arg {
                        skip_edges.insert(id);
                    }
                }
                ("argument-count", Severity::Error, s.bad_count(tree, call)?)
            }
            None => {
                skip_edges.insert(call);
                let name = bind::node_value(tree, text, tree.callee(call)?);
                (
                    "unchecked-function",
                    Severity::Warning,
                    format!(
                        "Not checked: the parameter list for '{name}' is unavailable or could not be parsed."
                    ),
                )
            }
        };
        Some(Diagnostic {
            code: code.into(),
            severity,
            span: span(),
            message,
            location: None,
            fix: None,
        })
    }
}

struct Signature {
    name: String,
    required: Vec<bool>,
    references: Vec<bool>,
    min: usize,
}

impl Signature {
    fn read(name: String, tree: &ParseArena, lambda: NodeId, text: &str) -> Option<Self> {
        let list = tree.children(lambda).first()?.node()?;
        if tree.nodes[list.index()].kind != N::ParameterList {
            return None;
        }
        let required: Vec<_> = tree
            .declarations(list)
            .map(|p| tree.declaration(p).unwrap().initializer.is_none())
            .collect();
        let references = tree
            .declarations(list)
            .map(|p| {
                tree.descendant_nodes(p, false)
                    .find(|id| tree.nodes[id.index()].kind == N::TypeHint)
                    .is_some_and(|id| {
                        tree.trimmed_span(id)
                            .text(text)
                            .to_ascii_uppercase()
                            .ends_with("REF")
                    })
            })
            .collect();
        // Defaults may precede required slots: (a = 1, b) accepts (,2), not (2).
        let min = required.iter().rposition(|&r| r).map_or(0, |i| i + 1);
        Some(Self {
            name,
            required,
            references,
            min,
        })
    }

    fn bad_count(&self, tree: &ParseArena, call: NodeId) -> Option<String> {
        let name = &self.name;
        let min = self.min;
        let max = self.required.len();
        let count = tree.argument_slots(call).count();
        if !(min..=max).contains(&count) {
            let expected = if max == 1 && min == 1 {
                "1 argument".into()
            } else if min == max {
                format!("{max} arguments")
            } else {
                format!("{min} to {max} arguments")
            };
            return Some(format!("{name} expects {expected}; got {count}."));
        }
        let missing = tree
            .argument_slots(call)
            .zip(&self.required)
            .position(|(arg, required)| arg.is_none() && *required)?;
        Some(format!(
            "{name} requires argument {}; got an empty slot.",
            missing + 1
        ))
    }
}
