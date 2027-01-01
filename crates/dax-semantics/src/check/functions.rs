use super::relations::Requirement;
use crate::bind::VisualUse;
use crate::{Bindings, NodeId, ParseArena, SourceKind, Target, bind};
use dax_contract::{Diagnostic, Severity, SourceSpan};
use dax_core::NodeKind as N;
use dax_model::Model;
use std::collections::{HashMap, HashSet};

const SIGNATURE_DEPTH: usize = 32;

#[derive(Default)]
pub(super) struct Signatures {
    model: HashMap<String, Option<Signature>>,
    query: HashMap<NodeId, Option<Signature>>,
}

impl Signatures {
    pub(super) fn relations(
        &mut self,
        model: &Model,
        b: &Bindings,
        call: NodeId,
        text: &str,
    ) -> &[Requirement] {
        self.signature(model, b, call, text, 0)
            .map_or(&[], |s| &s.relations)
    }

    // A placeholder breaks cycles. Only retry a truncated summary when a
    // shorter path leaves more budget, not on every branch of a shared graph.
    fn signature(
        &mut self,
        model: &Model,
        b: &Bindings,
        call: NodeId,
        text: &str,
        depth: usize,
    ) -> Option<&Signature> {
        let needs_read = |cached: Option<&Option<Signature>>| {
            cached.is_none_or(|s| {
                s.as_ref()
                    .and_then(|s| s.truncated_at)
                    .is_some_and(|d| depth < d)
            })
        };
        match b.target(call)? {
            Target::Function(name) => {
                if needs_read(self.model.get(name)) {
                    self.model.insert(name.clone(), None);
                    let body = model
                        .functions
                        .iter()
                        .find(|f| f.name == *name)?
                        .expression
                        .as_ref()?;
                    let bindings = bind(model, body.text(), SourceKind::UdfBody, None);
                    let syntax = &bindings.syntax;
                    if !syntax.diagnostics.is_empty() {
                        return None;
                    }
                    let lambda = syntax.children(syntax.root()?).first()?.node()?;
                    let s = self.read(model, name.clone(), &bindings, lambda, body.text(), depth);
                    self.model.insert(name.clone(), s);
                }
                self.model.get(name)?.as_ref()
            }
            Target::QueryFunction(id) => {
                if needs_read(self.query.get(id)) {
                    self.query.insert(*id, None);
                    let decl = b.syntax.declaration(*id)?;
                    let name = bind::node_value(&b.syntax, text, decl.name.node()?);
                    let s = self.read(model, name, b, decl.initializer?, text, depth);
                    self.query.insert(*id, s);
                }
                self.query.get(id)?.as_ref()
            }
            _ => None,
        }
    }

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
        if !matches!(
            b.target(call)?,
            Target::Function(_) | Target::QueryFunction(_)
        ) {
            skip_edges.insert(call);
            return None;
        }
        let (code, severity, message) = match self.signature(model, b, call, text, 0) {
            Some(s) => {
                // A reference parameter can inspect a name without evaluating it.
                for (arg, reference) in tree.argument_slots(call).zip(&s.references) {
                    if *reference && let Some(id) = arg {
                        skip_edges.insert(id);
                    }
                }
                if let Some(message) = s.bad_count(tree, call) {
                    ("argument-count", Severity::Error, message)
                } else if matches!(b.visual_calls.get(&call), Some(VisualUse::Plain))
                    && (s.visual
                        || s.axis_arguments(tree, call)
                            .any(|arg| arg.is_none_or(|id| is_axis(b, id, text))))
                {
                    (
                        "unavailable-axis",
                        Severity::Error,
                        format!(
                            "'{}' needs a visual axis that is not available in this scope.",
                            s.name
                        ),
                    )
                } else {
                    return None;
                }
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
    visual: bool,
    axes: Vec<AxisSlot>,
    relations: Vec<Requirement>,
    truncated_at: Option<usize>,
}

enum AxisSlot {
    Unused,
    Argument,
    AxisDefault,
}

pub(super) fn unwrapped(tree: &ParseArena, mut arg: NodeId) -> NodeId {
    while tree.nodes[arg.index()].kind == N::ParenthesizedExpression {
        let Some(inner) = tree.expression(arg) else {
            break;
        };
        arg = inner;
    }
    arg
}

fn is_axis(b: &Bindings, arg: NodeId, text: &str) -> bool {
    let tree = &b.syntax;
    let arg = unwrapped(tree, arg);
    tree.nodes[arg.index()].kind == N::AxisPair
        || matches!(b.target(arg), Some(Target::Keyword | Target::Unresolved))
            && bind::visual_axis(tree.trimmed_span(arg).text(text))
}

impl Signatures {
    fn read(
        &mut self,
        model: &Model,
        name: String,
        b: &Bindings,
        lambda: NodeId,
        text: &str,
        depth: usize,
    ) -> Option<Signature> {
        let tree = &b.syntax;
        let list = tree.children(lambda).first()?.node()?;
        if tree.nodes[list.index()].kind != N::ParameterList {
            return None;
        }
        let required: Vec<_> = tree
            .declarations(list)
            .map(|p| tree.declaration(p).unwrap().initializer.is_none())
            .collect();
        let modes: Vec<_> = tree
            .declarations(list)
            .map(|p| bind::passing(tree, p, text))
            .collect();
        // Defaults may precede required slots: (a = 1, b) accepts (,2), not (2).
        let min = required.iter().rposition(|&r| r).map_or(0, |i| i + 1);
        let mut signature = Signature {
            name,
            required,
            references: modes
                .iter()
                .map(|&mode| mode == bind::Passing::Reference)
                .collect(),
            min,
            visual: false,
            relations: Vec::new(),
            truncated_at: None,
            // A VAL consumes its argument even if the body never reads it.
            axes: modes
                .into_iter()
                .map(|mode| {
                    if mode == bind::Passing::Value {
                        AxisSlot::Argument
                    } else {
                        AxisSlot::Unused
                    }
                })
                .collect(),
        };
        let body = tree
            .children(lambda)
            .iter()
            .filter_map(|c| c.node())
            .nth(1)?;
        signature.relations = Requirement::returned(b, body, list, text);
        let defaults = tree
            .declarations(list)
            .enumerate()
            .filter_map(|(i, p)| Some((Some(i), tree.declaration(p)?.initializer?)));
        for (slot, expr) in std::iter::once((None, body)).chain(defaults) {
            let mut visual = false;
            for call in std::iter::once(expr).chain(tree.descendant_nodes(expr, false)) {
                let mut uses_axis = |arg| {
                    if slot.is_none() {
                        signature.forward_axis(b, list, arg, text);
                    }
                    is_axis(b, arg, text)
                };
                match b.visual_calls.get(&call) {
                    Some(VisualUse::Required) => visual = true,
                    Some(VisualUse::Axis(arg)) => visual = uses_axis(*arg),
                    Some(VisualUse::Inherit) => {
                        if depth + 1 >= SIGNATURE_DEPTH {
                            signature.truncated_at = Some(depth);
                        } else if let Some(inner) = self.signature(model, b, call, text, depth + 1)
                        {
                            visual = inner.visual
                                || inner
                                    .axis_arguments(tree, call)
                                    .any(|arg| arg.is_none_or(&mut uses_axis));
                            if inner.truncated_at.is_some() {
                                signature.truncated_at = Some(depth);
                            }
                        }
                    }
                    _ => {}
                }
                if visual {
                    if let Some(i) = slot {
                        signature.axes[i] = AxisSlot::AxisDefault;
                    } else {
                        signature.visual = true;
                    }
                    break;
                }
            }
            if signature.visual {
                break;
            }
        }
        Some(signature)
    }
}

impl Signature {
    fn forward_axis(&mut self, b: &Bindings, list: NodeId, arg: NodeId, text: &str) {
        let tree = &b.syntax;
        if let Some(Target::Parameter(id)) = b.target(unwrapped(tree, arg))
            && let Some(index) = tree.declarations(list).position(|p| p == *id)
            && let Some(decl) = tree.declaration(*id)
        {
            let axis_default = decl.initializer.is_some_and(|default| {
                matches!(b.target(default), Some(Target::Keyword))
                    && bind::visual_axis(tree.trimmed_span(default).text(text))
            });
            self.axes[index] = if axis_default {
                AxisSlot::AxisDefault
            } else {
                AxisSlot::Argument
            };
        }
    }

    // None denotes an omitted argument whose default names an axis.
    fn axis_arguments(
        &self,
        tree: &ParseArena,
        call: NodeId,
    ) -> impl Iterator<Item = Option<NodeId>> {
        self.axes
            .iter()
            .zip(tree.argument_slots(call).chain(std::iter::repeat(None)))
            .filter_map(|(slot, arg)| match slot {
                AxisSlot::Unused => None,
                AxisSlot::Argument => arg.map(Some),
                AxisSlot::AxisDefault => Some(arg),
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
