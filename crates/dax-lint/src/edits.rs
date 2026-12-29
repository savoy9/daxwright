use crate::Body;
use dax_contract::Fix;
use dax_core::{NodeId, NodeKind as N, ParseArena, TextSpan};
use dax_model::Model;
use dax_semantics::{Target, bind};

impl Body<'_> {
    /// Compare *all* surviving references after one proposed edit. Local node
    /// IDs are arena-specific, so compare their declaration positions instead.
    pub fn verified(&self, model: &Model, at: TextSpan, replacement: String) -> Option<Fix> {
        let mut edited = self.text.to_owned();
        edited.replace_range(at.start as usize..at.end() as usize, &replacement);
        let after = bind(model, &edited, self.kind, self.table);
        if !after.syntax.diagnostics.is_empty() || !after.diagnostics.is_empty() {
            return None;
        }
        let before = self.bindings;
        let mut remaining = after.syntax.references(&edited);
        for reference in before.syntax.references(self.text) {
            let span = before.syntax.trimmed_span(reference.node);
            if replacement.is_empty() && span.start >= at.start && span.end() <= at.end() {
                continue;
            }
            let old = before.target(reference.node)?;
            let new = after.target(remaining.next()?.node)?;
            match (old, new) {
                (Target::Variable(a), Target::Variable(b))
                | (Target::Parameter(a), Target::Parameter(b))
                | (Target::QueryMeasure(a), Target::QueryMeasure(b))
                | (Target::QueryColumn(a), Target::QueryColumn(b))
                | (Target::QueryFunction(a), Target::QueryFunction(b))
                | (Target::QueryTable(a), Target::QueryTable(b)) => {
                    let start = before.syntax.trimmed_span(*a).start;
                    let expected = if start >= at.end() {
                        start - at.length + replacement.len() as u32
                    } else {
                        start
                    };
                    if after.syntax.trimmed_span(*b).start != expected {
                        return None;
                    }
                }
                (Target::Unknown | Target::Unresolved | Target::Ambiguous, _) => return None,
                _ if old != new => return None,
                _ => (),
            }
        }
        if remaining.next().is_some() {
            return None;
        }
        let replacement = match self.expression {
            Some(expr) => expr.source_replacement(replacement),
            None => replacement,
        };
        Some(Fix { replacement })
    }
}

pub(crate) fn unused_span(tree: &ParseArena, id: NodeId) -> Option<TextSpan> {
    let mut span = tree.trimmed_span(id);
    let scope = tree.nodes[id.index()].parent?;
    if tree.declarations(scope).count() == 1 {
        // Removing the only VAR also removes RETURN. In an operand that
        // could change precedence; don't offer a deletion there.
        if tree.nodes[scope.index()].parent != tree.root()
            || tree.nodes[scope.index()].kind != N::VariableExpression
        {
            return None;
        }
        span.length = tree.trimmed_span(tree.return_expression(scope)?).start - span.start;
    }
    Some(span)
}
