use crate::{Body, Run, rules::unwrap};
use dax_core::{NodeId, NodeKind as N, SourceKind};
use dax_model::{Cardinality, ColumnRef, CrossFiltering, Mode, Model, PartitionKind};
use dax_semantics::{FilterEffect, Iteration, Target, lookup};

fn mode(model: &Model, name: &str) -> Option<Mode> {
    let table = model.tables.iter().find(|t| t.name == name)?;
    let mut modes = table.partitions.iter().map(|p| match (p.kind, p.mode) {
        (PartitionKind::Calculated, _) => Mode::Import,
        (_, Mode::Default) => model.default_mode,
        (_, mode) => mode,
    });
    let first = modes.next()?;
    modes.all(|m| m == first).then_some(first)
}

impl Body<'_> {
    fn row_owner(&self) -> Option<&str> {
        match self.kind {
            SourceKind::CalculatedColumn | SourceKind::RowLevelSecurity => self.table,
            _ => None,
        }
    }

    // Only a direct row over a model table proves that RELATED can follow
    // its key. Don't carry the outer row through a grouping or transition.
    fn current_row(&self, id: NodeId) -> Option<&str> {
        let b = self.bindings;
        let tree = &b.syntax;
        for arg in tree
            .ancestors(id)
            .filter(|n| tree.nodes[n.index()].kind == N::Argument)
        {
            let call = tree.ancestors(arg).nth(1)?;
            let Target::Builtin(name) = b.target(call)? else {
                return None;
            };
            let f = lookup(name)?;
            match f.iteration() {
                Iteration::None if f.filter_effect() == FilterEffect::Unchanged => continue,
                Iteration::Rows { table, expressions } => {
                    let args: Vec<_> = tree.argument_slots(call).collect();
                    // Without Value, RANKX also evaluates Expression outside the row.
                    if *name == "RANKX" && args.get(2).is_none_or(Option::is_none) {
                        return None;
                    }
                    let index = args.iter().position(|a| *a == tree.expression(arg))?;
                    let slot = f.argument(index, args.len())?;
                    if !expressions
                        .iter()
                        .any(|&i| f.arguments[i].name == slot.name)
                    {
                        return None;
                    }
                    let input = unwrap(tree, (*args.get(table)?)?);
                    return match b.target(input)? {
                        Target::Table(t) => Some(t),
                        _ => None,
                    };
                }
                _ => return None,
            }
        }
        self.row_owner()
    }

    fn matches_column(&self, node: NodeId, column: &ColumnRef) -> bool {
        matches!(self.bindings.target(node), Some(Target::Column { table, name })
            if *table == column.table && *name == column.column)
    }

    fn modifiers(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let b = self.bindings;
        let tree = &b.syntax;
        tree.ancestors(id)
            .filter(|&call| {
                matches!(
                    b.target(call),
                    Some(Target::Builtin("CALCULATE" | "CALCULATETABLE"))
                )
            })
            .flat_map(|call| tree.arguments(call).skip(1))
            .map(|arg| unwrap(tree, arg))
    }

    fn clears_filters(&self, id: NodeId, source: &str, result: &str) -> bool {
        let b = self.bindings;
        let tree = &b.syntax;
        self.modifiers(id).any(|arg| {
            let Some(Target::Builtin(name @ ("REMOVEFILTERS" | "ALL" | "ALLCROSSFILTERED"))) =
                b.target(arg)
            else {
                return false;
            };
            tree.arguments(arg).next().is_none_or(|n| {
                matches!(b.target(unwrap(tree, n)), Some(Target::Table(t))
                    if t == source || (*name == "ALLCROSSFILTERED" && t == result))
            })
        })
    }
}

impl Run<'_> {
    pub(super) fn lookupvalue(&mut self, body: &Body<'_>, id: NodeId) {
        let b = body.bindings;
        let tree = &b.syntax;
        let at = || body.span(tree.trimmed_span(id));
        if body.row_owner().and_then(|t| mode(self.model, t)) == Some(Mode::DirectQuery) {
            self.emit("lookupvalue-directquery", at(), "", None);
        }
        let Some(args) = tree
            .argument_slots(id)
            .map(|n| n.map(|v| unwrap(tree, v)))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let [result, pairs @ ..] = args.as_slice() else {
            return;
        };
        if pairs.len() < 2 {
            return;
        }
        let Some(Target::Column { table, .. }) = b.target(*result) else {
            return;
        };
        if body.modifiers(id).any(|arg| {
            matches!(
                b.target(arg),
                Some(Target::Builtin("CROSSFILTER" | "USERELATIONSHIP"))
            )
        }) {
            return;
        }
        let row = body.current_row(id);
        let matches_row = |key: &ColumnRef, foreign: &ColumnRef| {
            row == Some(&foreign.table)
                && pairs.as_chunks::<2>().0.iter().any(|&[search, value]| {
                    body.matches_column(search, key) && body.matches_column(value, foreign)
                })
        };
        let mut warned = false;
        for r in self.model.relationships.iter().filter(|r| r.is_active) {
            let (Some(from), Some(to)) = (&r.from, &r.to) else {
                continue;
            };
            let both = r.cross_filtering == CrossFiltering::BothDirections;
            let many =
                r.from_cardinality == Cardinality::Many && r.to_cardinality == Cardinality::Many;
            if to.table == *table && matches_row(to, from) {
                if pairs.len() == 2
                    && r.from_cardinality == Cardinality::Many
                    && r.to_cardinality == Cardinality::One
                    && !r.date_only
                    && from.table != to.table
                    && mode(self.model, &from.table) == Some(Mode::Import)
                    && mode(self.model, table) == Some(Mode::Import)
                {
                    self.emit("lookupvalue-related", at(), "", None);
                }
                continue;
            }
            // ALL(result table) clears regular one-side filters, but not
            // reverse propagation from the many side or a limited M:M link.
            let source = if both && to.table == *table && r.from_cardinality == Cardinality::Many {
                &from.table
            } else if many
                && from.table == *table
                && r.cross_filtering != CrossFiltering::Automatic
                && !matches_row(from, to)
            {
                &to.table
            } else {
                continue;
            };
            // At refresh, an unrelated calculated column doesn't have a
            // report filter on the source side. Require that side's row.
            if body.kind == SourceKind::CalculatedColumn && row != Some(source) {
                continue;
            }
            if !warned && !body.clears_filters(id, source, table) {
                self.emit(
                    "lookupvalue-filter",
                    at(),
                    &format!("From {source} to {table}."),
                    None,
                );
                warned = true;
            }
        }
    }
}
