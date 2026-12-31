use crate::Body;
use dax_contract::Fix;
use dax_core::{NodeId, NodeKind as N, ParseArena, TextSpan};
use dax_model::Model;
use dax_semantics::{Bindings, Target, bind};

impl Body<'_> {
    pub fn verified(&self, model: &Model, at: TextSpan, replacement: String) -> Option<Fix> {
        if self.bindings.syntax.trivia.iter().any(|t| {
            t.kind.is_comment_trivia()
                && t.span
                    .text(self.text)
                    .to_ascii_lowercase()
                    .contains("lint-ignore")
        }) {
            return None;
        }
        let mut edited = self.text.to_owned();
        edited.replace_range(at.start as usize..at.end() as usize, &replacement);
        let after = bind(model, &edited, self.kind, self.table);
        same_bindings(
            self.bindings,
            self.text,
            &after,
            &edited,
            |span| replacement.is_empty() && span.start >= at.start && span.end() <= at.end(),
            |start, new| {
                let expected = if start >= at.end() {
                    start - at.length + replacement.len() as u32
                } else {
                    start
                };
                new == expected
            },
        )
        .ok()?;
        let replacement = match self.expression {
            Some(expr) => expr.source_replacement(replacement),
            None => replacement,
        };
        Some(Fix { replacement })
    }
}

/// Local node IDs are arena-specific. Compare declaration positions, not just
/// the spelling or number of references that survived a deletion.
pub(super) fn same_bindings(
    before: &Bindings,
    original: &str,
    after: &Bindings,
    edited: &str,
    deleted: impl Fn(TextSpan) -> bool,
    same_position: impl Fn(u32, u32) -> bool,
) -> Result<(), String> {
    for b in [before, after] {
        if let Some(d) = b.syntax.diagnostics.first() {
            return Err(d.code.default_message().into());
        }
        if let Some(d) = b.diagnostics.first() {
            return Err(d.message.clone());
        }
    }
    let mut remaining = after.syntax.references(edited);
    for reference in before.syntax.references(original) {
        let span = before.syntax.trimmed_span(reference.node);
        if deleted(span) {
            continue;
        }
        let old = before.target(reference.node);
        let new = remaining.next().and_then(|r| after.target(r.node));
        let same = match (old, new) {
            (Some(Target::Variable(a)), Some(Target::Variable(b)))
            | (Some(Target::Parameter(a)), Some(Target::Parameter(b)))
            | (Some(Target::QueryMeasure(a)), Some(Target::QueryMeasure(b)))
            | (Some(Target::QueryColumn(a)), Some(Target::QueryColumn(b)))
            | (Some(Target::QueryFunction(a)), Some(Target::QueryFunction(b)))
            | (Some(Target::QueryTable(a)), Some(Target::QueryTable(b))) => same_position(
                before.syntax.trimmed_span(*a).start,
                after.syntax.trimmed_span(*b).start,
            ),
            (None | Some(Target::Unknown | Target::Unresolved | Target::Ambiguous), _) => false,
            _ => old == new,
        };
        if !same {
            return Err(format!(
                "Cannot confirm the binding of {}.",
                span.text(original)
            ));
        }
    }
    if remaining.next().is_some() {
        return Err("The edits introduced a new reference.".into());
    }
    Ok(())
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
