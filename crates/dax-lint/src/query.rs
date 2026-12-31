use crate::{
    Body, Run,
    rules::{fingerprint, unwrap},
};
use dax_core::{NodeId, NodeKind as N, ParseOptions, SourceKind, TokenKind, parse};
use dax_semantics::Target;
use std::collections::HashSet;

impl Body<'_> {
    /// Named output slots, skipping grouping columns and filter arguments.
    pub(super) fn extensions(&self, call: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let tree = &self.bindings.syntax;
        let mut args = tree.argument_slots(call);
        std::iter::from_fn(move || {
            while let Some(arg) = args.next() {
                if let Some(name) = arg
                    && tree.nodes[name.index()].kind == N::LiteralExpression
                    && let Some(token) = tree.children(name).first().and_then(|c| c.token())
                    && tree.tokens[token.index()].kind == TokenKind::StringLiteralToken
                {
                    return args.next().flatten();
                }
            }
            None
        })
    }

    pub(super) fn result(&self, mut id: NodeId) -> Option<NodeId> {
        let tree = &self.bindings.syntax;
        // Query variables can reference each other, including in invalid cycles.
        let mut seen = HashSet::new();
        loop {
            id = unwrap(tree, id);
            if !seen.insert(id) {
                return None;
            }
            id = match (tree.nodes[id.index()].kind, self.bindings.target(id)) {
                (N::VariableExpression, _) => tree.return_expression(id)?,
                (
                    _,
                    Some(Target::Variable(d) | Target::QueryTable(d) | Target::QueryMeasure(d)),
                ) => tree.declaration(*d)?.initializer?,
                (_, Some(Target::QueryColumn(d)))
                    if tree.nodes[d.index()].kind == N::LiteralExpression =>
                {
                    // A bound alias points to the name, immediately before its value.
                    let call = tree.ancestors(*d).nth(2)?;
                    let mut args = tree.argument_slots(call);
                    args.find(|arg| *arg == Some(*d))?;
                    args.next()??
                }
                _ => return Some(id),
            };
        }
    }
}

impl Run<'_> {
    pub(super) fn query(&mut self, body: &Body<'_>) {
        let tree = &body.bindings.syntax;
        let mut evals = 0;
        let mut formatted = HashSet::new();
        for id in tree.descendant_nodes(tree.root().unwrap(), false) {
            match tree.nodes[id.index()].kind {
                N::MeasureDefinition => self.query_measure(body, id),
                N::EvaluateStatement => {
                    evals += 1;
                    if evals == 2 {
                        self.emit(
                            "multiple-evaluate",
                            body.span(tree.trimmed_span(id)),
                            "",
                            None,
                        );
                    }
                    self.output(body, id, &mut formatted);
                }
                _ => (),
            }
        }
    }

    fn output(&mut self, body: &Body<'_>, eval: NodeId, formatted: &mut HashSet<NodeId>) {
        let b = body.bindings;
        let tree = &b.syntax;
        let Some(mut output) = tree.expression(eval).and_then(|n| body.result(n)) else {
            return;
        };
        let at = |n| body.span(tree.trimmed_span(n));
        if matches!(b.target(output), Some(Target::Table(_)))
            || (self.model.tables.is_empty()
                && matches!(
                    tree.nodes[output.index()].kind,
                    N::QuotedName | N::IdentifierName
                )
                && matches!(b.target(output), Some(Target::Unknown)))
        {
            self.emit("unbounded-table", at(output), "", None);
        }
        // Follow the returned rows, never TOPN in a scalar subquery, predicate
        // or sort key. A projection can drop columns, but not the row limit.
        let mut unordered = tree.order_by_items(eval).next().is_none();
        let mut projected = false;
        let mut seen = HashSet::new();
        while seen.insert(output) {
            let mut check_format = |expr| {
                if let Some(value) = body.result(expr)
                    && matches!(b.target(value), Some(Target::Builtin("FORMAT")))
                    && formatted.insert(value)
                {
                    self.emit("format-output", at(value), "", None);
                }
            };
            if !projected && tree.nodes[output.index()].kind == N::TableConstructorExpression {
                for row in tree.elements(output) {
                    if tree.nodes[row.index()].kind == N::RowConstructorExpression {
                        tree.elements(row).for_each(&mut check_format);
                    } else {
                        check_format(row);
                    }
                }
                break;
            }
            let Some(Target::Builtin(name)) = b.target(output) else {
                break;
            };
            if !projected
                && matches!(
                    *name,
                    "ROW"
                        | "SELECTCOLUMNS"
                        | "ADDCOLUMNS"
                        | "SUMMARIZE"
                        | "SUMMARIZECOLUMNS"
                        | "GROUPBY"
                )
            {
                body.extensions(output).for_each(check_format);
            }
            let slot = match *name {
                "TOPN" => {
                    if unordered {
                        self.emit("topn-order-by", at(output), "", None);
                        unordered = false;
                    }
                    1
                }
                "FILTER" | "CALCULATETABLE" | "ADDCOLUMNS" | "DISTINCT" => 0,
                "SELECTCOLUMNS" => {
                    projected = true;
                    0
                }
                _ => break,
            };
            let Some(next) = tree
                .argument_slots(output)
                .nth(slot)
                .flatten()
                .and_then(|n| body.result(n))
            else {
                break;
            };
            output = next;
        }
    }

    fn query_measure(&mut self, body: &Body<'_>, id: NodeId) {
        let tree = &body.bindings.syntax;
        let Some(decl) = tree.declaration(id) else {
            return;
        };
        if self.enabled("measure-length")
            && let Some(expr) = decl.initializer
        {
            self.measure_length(body, tree.trimmed_span(expr));
        }
        let Some(name) = decl.name.node() else { return };
        let member = tree.qualified_name(name).map_or(name, |(_, m)| m);
        let Some(token) = tree.children(member).first().and_then(|c| c.token()) else {
            return;
        };
        let key = tree.tokens[token.index()]
            .value_text(body.text)
            .to_lowercase();
        let at = || body.span(tree.trimmed_span(name));
        if self
            .model
            .tables
            .iter()
            .flat_map(|t| &t.measures)
            .any(|m| m.name.to_lowercase() == key)
        {
            self.emit("shadowed-measure", at(), "", None);
        }
        let (Some(path), Some(expr)) = (body.file, decl.initializer) else {
            return;
        };
        if !self.enabled("repeated-query-measure") {
            return;
        }
        let text = tree.trimmed_span(expr).text(body.text);
        let kind = SourceKind::Measure;
        let tree = parse(
            text,
            ParseOptions {
                source_kind: kind,
                ..Default::default()
            },
        );
        let Some(bytes) = fingerprint(&tree, text, kind) else {
            self.incomplete = true;
            return;
        };
        let first = self
            .query_measures
            .entry((key, bytes))
            .or_insert_with(|| path.into());
        if first != path {
            let detail = format!("First definition: {first}.");
            self.emit("repeated-query-measure", at(), &detail, None);
        }
    }
}
