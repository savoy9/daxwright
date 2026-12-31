use crate::{Body, Run, rules::unwrap};
use dax_core::{NodeId, NodeKind as N, SourceKind, TextSpan, TokenKind as K};
use dax_semantics::Target;

impl Body<'_> {
    pub(super) fn in_measure(&self, id: NodeId) -> bool {
        let tree = &self.bindings.syntax;
        self.kind == SourceKind::Measure
            || (self.kind == SourceKind::Query
                && tree
                    .ancestors(id)
                    .any(|n| tree.nodes[n.index()].kind == N::MeasureDefinition))
    }

    fn result_variable(&self, block: NodeId) -> Option<NodeId> {
        let tree = &self.bindings.syntax;
        let expr = unwrap(tree, tree.return_expression(block)?);
        let Target::Variable(decl) = self.bindings.target(expr)? else {
            return None;
        };
        let name = tree.declaration(*decl)?.name.token()?;
        (tree.nodes[decl.index()].parent == Some(block)
            && tree.tokens[name.index()]
                .value_text(self.text)
                .eq_ignore_ascii_case("Result"))
        .then_some(*decl)
    }
}

impl Run<'_> {
    pub(super) fn variable_prefix(&mut self, body: &Body<'_>, id: NodeId) {
        let tree = &body.bindings.syntax;
        let Some(token) = tree.declaration(id).and_then(|d| d.name.token()) else {
            return;
        };
        let token = &tree.tokens[token.index()];
        let prefix = self.config.rules["variable-prefix"]
            .prefix
            .as_deref()
            .unwrap();
        if !token.value_text(body.text).starts_with(prefix)
            && !(self.enabled("return-result")
                && tree.nodes[id.index()]
                    .parent
                    .and_then(|p| body.result_variable(p))
                    == Some(id))
        {
            self.emit(
                "variable-prefix",
                body.span(token.span),
                &format!("Expected {prefix:?}."),
                None,
            );
        }
    }

    pub(super) fn return_result(&mut self, body: &Body<'_>, id: NodeId) {
        let tree = &body.bindings.syntax;
        if let Some(expr) = tree.return_expression(id)
            && body.result_variable(id).is_none()
        {
            self.emit(
                "return-result",
                body.span(tree.trimmed_span(expr)),
                "",
                None,
            );
        }
    }

    pub(super) fn measure_length(&mut self, body: &Body<'_>, span: TextSpan) {
        let lines = span.text(body.text).lines().count() as u64;
        let limit = self.config.rules["measure-length"].limit.unwrap();
        if lines > limit {
            self.emit(
                "measure-length",
                body.span(span),
                &format!("{lines} lines (limit {limit})."),
                None,
            );
        }
    }

    pub(super) fn calculate_depth(&mut self, body: &Body<'_>, id: NodeId) {
        let tree = &body.bindings.syntax;
        let limit = self.config.rules["calculate-depth"].limit.unwrap();
        let parents = tree
            .ancestors(id)
            .filter(|&n| {
                matches!(
                    body.bindings.target(n),
                    Some(Target::Builtin("CALCULATE" | "CALCULATETABLE"))
                )
            })
            .count() as u64;
        // Report only the first call beyond the limit on each path.
        if parents == limit {
            self.emit(
                "calculate-depth",
                body.span(tree.trimmed_span(id)),
                &format!("Depth {} (limit {limit}).", parents + 1),
                None,
            );
        }
    }

    pub(super) fn keepfilters(&mut self, body: &Body<'_>, filter: NodeId) {
        let b = body.bindings;
        let tree = &b.syntax;
        let id = unwrap(tree, filter);
        // Restrict this convention to column predicates, not table arguments or
        // modifiers such as REMOVEFILTERS and USERELATIONSHIP.
        let always = self.config.rules["keepfilters"].option.as_deref() == Some("always");
        let column = |n| matches!(b.target(n), Some(Target::Column { .. }));
        let kind = tree.nodes[id.index()].kind;
        if column(id) {
            if !always {
                return;
            }
        } else if !(matches!(
            kind,
            N::BinaryExpression | N::MembershipExpression | N::PrefixUnaryExpression
        ) || matches!(
            b.target(id),
            Some(Target::Builtin("NOT" | "ISBLANK" | "AND" | "OR"))
        )) || !tree.descendant_nodes(id, false).any(column)
        {
            return;
        }
        if !always && kind == N::BinaryExpression {
            let parts = tree.children(id);
            if matches!(
                tree.tokens[parts[1].token().unwrap().index()].kind,
                K::EqualsToken | K::StrictEqualsToken
            ) {
                let left = unwrap(tree, parts[0].node().unwrap());
                let right = unwrap(tree, parts[2].node().unwrap());
                let scalar = |n| !column(n) && !tree.descendant_nodes(n, false).any(column);
                if (column(left) && scalar(right)) || (column(right) && scalar(left)) {
                    return;
                }
            }
        }
        self.emit("keepfilters", body.span(tree.trimmed_span(id)), "", None);
    }
}
