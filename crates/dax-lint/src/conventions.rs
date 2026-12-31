use crate::{
    Body, Run,
    rules::{row_input, unwrap},
};
use dax_core::{NodeId, NodeKind as N, SourceKind, TextSpan, TokenKind as K};
use dax_semantics::{Kind, Return, Target, lookup};

impl Body<'_> {
    // A column passed by reference (SUM, SELECTEDVALUE, one-argument MAX)
    // isn't a value read from the predicate's current row.
    fn reads_row_column(&self, id: NodeId) -> bool {
        let b = self.bindings;
        let tree = &b.syntax;
        let mut pending = vec![(id, Vec::new())];
        while let Some((n, rows)) = pending.pop() {
            if let Some(column @ Target::Column { .. }) = b.target(n) {
                if rows.iter().any(|&input| self.row_may_supply(input, column)) {
                    continue;
                }
                return true;
            }
            if let Some(Target::Builtin(name)) = b.target(n)
                && let Some(function) = lookup(name)
            {
                let args: Vec<_> = tree.argument_slots(n).collect();
                for (i, &arg) in args.iter().enumerate() {
                    let Some(arg) = arg else { continue };
                    if i == 0 && !rows.is_empty() && matches!(*name, "EARLIER" | "EARLIEST") {
                        let reaches = if *name == "EARLIEST" {
                            self.predicate_is_outermost(id)
                        } else {
                            let depth = args.get(1).copied().flatten().map_or(Some(1), |level| {
                                tree.trimmed_span(unwrap(tree, level))
                                    .text(self.text)
                                    .parse()
                                    .ok()
                            });
                            depth == Some(rows.len())
                        };
                        if reaches
                            && matches!(b.target(unwrap(tree, arg)), Some(Target::Column { .. }))
                        {
                            return true;
                        }
                        continue;
                    }
                    match function.argument(i, args.len()).map(|a| a.kind) {
                        Some(Kind::Column | Kind::TableOrColumnRef) => continue,
                        Some(Kind::ColumnOrScalar) if args.len() == 1 => continue,
                        Some(Kind::ColumnOrTable)
                            if matches!(
                                b.target(unwrap(tree, arg)),
                                Some(Target::Column { .. })
                            ) =>
                        {
                            continue;
                        }
                        _ => (),
                    }
                    let mut inner = rows.clone();
                    inner.extend(row_input(function, &args, i));
                    pending.push((arg, inner));
                }
            } else {
                pending.extend(
                    tree.children(n)
                        .iter()
                        .filter_map(|child| child.node())
                        .map(|n| (n, rows.clone())),
                );
            }
        }
        false
    }

    fn predicate_is_outermost(&self, id: NodeId) -> bool {
        if matches!(
            self.kind,
            SourceKind::CalculatedColumn | SourceKind::RowLevelSecurity
        ) {
            return false;
        }
        let tree = &self.bindings.syntax;
        for arg in tree
            .ancestors(id)
            .filter(|n| tree.nodes[n.index()].kind == N::Argument)
        {
            let Some(call) = tree.ancestors(arg).nth(1) else {
                continue;
            };
            let Some(Target::Builtin(name)) = self.bindings.target(call) else {
                continue;
            };
            let args: Vec<_> = tree.argument_slots(call).collect();
            if let Some(f) = lookup(name)
                && let Some(i) = args.iter().position(|a| *a == tree.expression(arg))
                && row_input(f, &args, i).is_some()
            {
                return false;
            }
        }
        true
    }

    fn row_may_supply(&self, mut input: NodeId, column: &Target) -> bool {
        let b = self.bindings;
        let tree = &b.syntax;
        let supplies = |id| match (b.target(unwrap(tree, id)), column) {
            (Some(Target::Table(t)), Target::Column { table, .. }) => t == table,
            (target, _) => target == Some(column),
        };
        loop {
            input = unwrap(tree, input);
            let index = match b.target(input) {
                Some(Target::Builtin("FILTER" | "CALCULATETABLE" | "DISTINCT")) => 0,
                Some(Target::Builtin("TOPN")) => 1,
                Some(Target::Builtin("VALUES" | "ALL" | "ALLSELECTED" | "ALLNOBLANKROW")) => {
                    return tree.arguments(input).any(supplies);
                }
                Some(Target::Table(_) | Target::Column { .. }) => return supplies(input),
                // Unknown lineage isn't evidence of an outer-row read.
                _ => return true,
            };
            let Some(inner) = tree.argument_slots(input).nth(index).flatten() else {
                return false;
            };
            input = inner;
        }
    }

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
        ) || matches!(b.target(id), Some(Target::Builtin(name)) if lookup(name).is_some_and(|f| f.returns == Return::Scalar)))
            || !body.reads_row_column(id)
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
                if (column(left) && !body.reads_row_column(right))
                    || (column(right) && !body.reads_row_column(left))
                {
                    return;
                }
            }
        }
        self.emit("keepfilters", body.span(tree.trimmed_span(id)), "", None);
    }
}
