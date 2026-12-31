use crate::{Body, Rules, Run, rules::unwrap};
use dax_contract::{Diagnostic, Severity, Source, SourceSpan};
use dax_core::NodeId;
use dax_model::Model;
use dax_semantics::{Iteration, Target, lookup};
use std::collections::{BTreeMap, HashMap};

const TABLE: &str = "large-table-iterator";
const COLUMN: &str = "high-cardinality-iterator";

#[derive(Default)]
pub(super) struct Stats {
    pub enabled: bool,
    pub missing: BTreeMap<&'static str, Option<String>>,
    sizes: HashMap<usize, u64>,
}

impl Stats {
    pub fn new(config: &Rules, model: &Model) -> Self {
        let mut stats = Self::default();
        for rule in [TABLE, COLUMN] {
            if config.rules[rule].severity.is_none() {
                continue;
            }
            stats.enabled = true;
            if !model.vpax.as_ref().is_some_and(|v| {
                v.tables.values().any(|t| {
                    if rule == TABLE {
                        t.rows.is_some()
                    } else {
                        t.columns.values().any(|c| c.distinct.is_some())
                    }
                })
            }) {
                stats.missing.insert(rule, None);
            }
        }
        stats
    }

    pub fn notices(&self) -> impl Iterator<Item = Diagnostic> + '_ {
        self.missing.iter().map(|(rule, input)| Diagnostic {
            code: "missing-statistics".into(),
            severity: Severity::Info,
            span: SourceSpan { source: Source::LintConfig, start: 0, end: 0 },
            location: None,
            message: match input {
                Some(first) => format!("{rule} was not evaluated for inputs without matching VPAX statistics (first: {first})."),
                None => format!("{rule} was not evaluated: no matching VPAX statistics."),
            },
            fix: None,
        })
    }

    pub fn rank(&self, diagnostics: &mut Vec<Diagnostic>) {
        if self.sizes.is_empty() {
            return;
        }
        // Keep ordinary diagnostics in source order. Sort after assigning query
        // owners, which relies on each query's diagnostics being contiguous.
        let mut ranked: Vec<_> = diagnostics.drain(..).enumerate().collect();
        ranked.sort_by_key(|(i, _)| self.sizes.get(i).map(std::cmp::Reverse));
        diagnostics.extend(ranked.into_iter().map(|(_, d)| d));
    }
}

impl Run<'_> {
    pub(super) fn iterator_size(&mut self, body: &Body<'_>, call: NodeId) {
        let b = body.bindings;
        let tree = &b.syntax;
        let Some(Target::Builtin(name)) = b.target(call) else {
            return;
        };
        let Some(Iteration::Rows { table, .. }) = lookup(name).map(|f| f.iteration()) else {
            return;
        };
        let Some(input) = tree.argument_slots(call).nth(table).flatten() else {
            return;
        };
        let input = unwrap(tree, input);
        let stats = |table: &str| self.model.vpax.as_ref()?.tables.get(table);
        let (rule, unit, fact) = match b.target(input) {
            Some(Target::Table(table)) => {
                (TABLE, "rows", stats(table).and_then(|t| t.rows.as_ref()))
            }
            Some(Target::Builtin("VALUES" | "DISTINCT")) => {
                let Some(arg) = tree.arguments(input).next() else {
                    return;
                };
                let Some(Target::Column { table, name }) = b.target(unwrap(tree, arg)) else {
                    return;
                };
                (
                    COLUMN,
                    "distinct values",
                    stats(table)
                        .and_then(|t| t.columns.get(name))
                        .and_then(|c| c.distinct.as_ref()),
                )
            }
            _ => return,
        };
        if !self.enabled(rule) {
            return;
        }
        let at = tree.trimmed_span(input);
        let Some(fact) = fact else {
            self.stats
                .missing
                .entry(rule)
                .or_default()
                .get_or_insert_with(|| at.text(body.text).to_owned());
            return;
        };
        let limit = self.config.rules[rule].limit.unwrap();
        if fact.value > limit {
            let date = fact.exported_at.as_deref().unwrap_or("date unknown");
            let detail = format!("VPAX ({date}): {} {unit} (limit {limit}).", fact.value);
            self.stats.sizes.insert(self.diagnostics.len(), fact.value);
            self.emit(rule, body.span(at), &detail, None);
        }
    }
}
