//! Probe projected expressions in their original DAX context.
use dax_contract::{Cell, Diagnostic, NodeId, ProbeNode, Severity, Source, SourceSpan};
use dax_core::{NodeId as Id, NodeKind as N, SourceKind};
use dax_model::{Expression, Model};
use dax_semantics::{Bindings, Target, Volatility, bind, bind_query, lookup};
use std::collections::HashSet;

mod context;
mod execute;
mod explain;
mod items;
mod replay;
mod rows;
mod support;
#[cfg(test)]
mod tests;
mod verify;
mod visual;
pub use execute::{DEFAULT_BUDGET, probe};
pub use explain::{EXPLAIN_BUDGET, diverge, explain, why_blank, why_blank_at};

/// The shared invocation budget and the maximum rows shown per row probe.
#[derive(Clone, Copy)]
pub struct Limits {
    pub budget: dax_contract::Budget,
    pub row_limit: u32,
}

impl From<dax_contract::Budget> for Limits {
    fn from(budget: dax_contract::Budget) -> Self {
        Self {
            budget,
            row_limit: 100,
        }
    }
}

type Result<T> = std::result::Result<T, Box<Diagnostic>>;
const UNCLASSIFIED: &str =
    "Replay checks passed, but a function's evaluation behavior is not independently verified.";

fn error(code: &str, message: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code: code.into(),
        severity: Severity::Error,
        span: SourceSpan {
            source: Source::Dax,
            start: 0,
            end: 0,
        },
        message: message.into(),
        location: None,
        fix: None,
    })
}

struct Body<'a> {
    text: &'a str,
    bindings: Bindings,
    source: Source,
    expression: Option<&'a Expression>,
}

impl Body<'_> {
    fn kind(&self, id: Id) -> N {
        self.bindings.syntax.nodes[id.index()].kind
    }
    fn children(&self, id: Id) -> impl DoubleEndedIterator<Item = Id> + '_ {
        self.bindings
            .syntax
            .children(id)
            .iter()
            .filter_map(|c| c.node())
    }
    fn target(&self, id: Id) -> Option<&Target> {
        self.bindings.target(id)
    }
    fn call(&self, id: Id) -> &'static str {
        match self.target(id) {
            Some(Target::Builtin(name)) if self.kind(id) == N::CallExpression => name,
            _ => "",
        }
    }
    fn args(&self, id: Id) -> Vec<Id> {
        self.bindings.syntax.arguments(id).collect()
    }
    fn range(&self, id: Id) -> std::ops::Range<usize> {
        let span = self.bindings.syntax.trimmed_span(id);
        span.start as usize..span.end() as usize
    }
    fn raw(&self, id: Id) -> &str {
        &self.text[self.range(id)]
    }
    fn name(&self, id: Id) -> String {
        if self.kind(id) == N::DottedName {
            return self
                .children(id)
                .map(|n| self.name(n))
                .collect::<Vec<_>>()
                .join(".");
        }
        self.bindings
            .syntax
            .children(id)
            .first()
            .and_then(|c| c.token())
            .map(|t| {
                self.bindings.syntax.tokens[t.index()]
                    .value_text(self.text)
                    .into_owned()
            })
            .unwrap_or_default()
    }
    fn boolean_call(&self, id: Id) -> Option<&'static str> {
        let tree = &self.bindings.syntax;
        tree.children(id)
            .iter()
            .filter_map(|c| c.token())
            .find_map(
                |t| match tree.tokens[t.index()].value_text(self.text).as_ref() {
                    "&&" => Some("AND"),
                    "||" => Some("OR"),
                    _ => None,
                },
            )
    }
    fn span(&self, id: Id) -> SourceSpan {
        self.location(self.range(id))
    }
    fn location(&self, range: std::ops::Range<usize>) -> SourceSpan {
        if let Some(at) = self.expression.and_then(|e| e.file_span(range.clone())) {
            return SourceSpan {
                source: Source::Tmdl {
                    path: at.file.to_string(),
                },
                start: at.bytes.start as u32,
                end: at.bytes.end as u32,
            };
        }
        SourceSpan {
            source: self.source.clone(),
            start: range.start as u32,
            end: range.end as u32,
        }
    }
    fn reject(&self, id: Id, code: &str, message: &str) -> Box<Diagnostic> {
        let mut d = error(code, message);
        d.span = self.span(id);
        d
    }
    fn unknown(&self, id: Id, message: &str) -> Box<Diagnostic> {
        self.reject(id, "probe-untested", message)
    }
    fn preorder(&self, root: Id) -> impl Iterator<Item = Id> + '_ {
        let mut stack = vec![root];
        std::iter::from_fn(move || {
            let id = stack.pop()?;
            stack.extend(self.children(id).rev());
            Some(id)
        })
    }
    fn root(&self) -> Result<Id> {
        let tree = &self.bindings.syntax;
        if let Some(d) = tree.diagnostics().next() {
            let mut problem = error(
                "probe-syntax",
                "Cannot establish context after syntax recovery.",
            );
            problem.span = self.location(d.span.start as usize..d.span.end() as usize);
            return Err(problem);
        }
        tree.root()
            .ok_or_else(|| error("probe-syntax", "Missing syntax tree."))
    }
}

fn check_model(model: &Model) -> Result<()> {
    if model.tables.is_empty() {
        return Err(error("probe-metadata", "Missing model tables."));
    }
    for table in &model.tables {
        if table.calculation_group.is_none() && table.partitions.is_empty() {
            return Err(error("probe-metadata", "Missing table partitions."));
        }
    }
    Ok(())
}

fn transparent(model: &Model, t: &dax_model::Table, expr: Option<&Expression>) -> bool {
    let Some(expr) = expr else { return false };
    let b = Body {
        text: expr.text(),
        bindings: bind(
            model,
            expr.text(),
            SourceKind::CalculationItem,
            Some(&t.name),
        ),
        source: Source::Dax,
        expression: Some(expr),
    };
    let Some(v) = b.root().ok().and_then(|r| b.bindings.syntax.expression(r)) else {
        return false;
    };
    let selected = |id| b.call(id) == "SELECTEDMEASURE" && b.args(id).is_empty();
    // A pure filter frame applies the same context to each fresh
    // measure. Arithmetic around SELECTEDMEASURE would change it.
    if selected(v) {
        return true;
    }
    let args = b.args(v);
    let Some((&first, filters)) = args.split_first() else {
        return false;
    };
    b.call(v) == "CALCULATE"
        && selected(first)
        && filters.iter().all(|&f| {
            let columns = b.args(f);
            b.call(f) == "REMOVEFILTERS"
                && !columns.is_empty()
                && columns.iter().all(|&c| {
                    let Some(Target::Column { table, .. }) = b.target(c) else {
                        return false;
                    };
                    model
                        .tables
                        .iter()
                        .any(|t| t.name == *table && t.calculation_group.is_none())
                })
        })
}

// Check selection in the engine at each measure boundary, not by guessing
// from one TREATAS literal. Other filters and context transition matter too.
fn calculation_guard(model: &Model) -> String {
    let mut guards = vec![];
    for t in &model.tables {
        let Some(group) = &t.calculation_group else {
            continue;
        };
        let transparent = |expr| transparent(model, t, expr);
        let table = dax_core::quote_table_name(&t.name);
        let mut allowed = vec![];
        if group
            .no_selection
            .as_ref()
            .is_none_or(|s| transparent(s.expression.as_ref()))
        {
            allowed.push(format!("NOT ISCROSSFILTERED({table})"));
        }
        let names: Vec<_> = group
            .items
            .iter()
            .filter(|i| transparent(i.expression.as_ref()))
            .map(|i| format!("\"{}\"", i.name.replace('"', "\"\"")))
            .collect();
        if let Some(col) = t.columns.iter().find(|c| {
            c.source_column
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("Name"))
        }) {
            let key = format!("{table}{}", dax_core::quote_bracketed_name(&col.name));
            if !names.is_empty() {
                allowed.push(format!(
                    "ISCROSSFILTERED({table}) && SELECTEDVALUE({key}) IN {{{}}}",
                    names.join(",")
                ));
            }
            if group
                .multiple_or_empty_selection
                .as_ref()
                .is_none_or(|s| transparent(s.expression.as_ref()))
            {
                allowed.push(format!(
                    "ISCROSSFILTERED({table}) && NOT HASONEVALUE({key})"
                ));
            }
        }
        guards.push(if allowed.is_empty() {
            "FALSE()".into()
        } else {
            format!("({})", allowed.join(" || "))
        });
    }
    guards.join(" && ")
}

/// One projected occurrence. Analysis never opens a connection or executes DAX.
pub struct Analysis {
    visual: visual::Visual,
    projection: std::ops::Range<usize>,
    nodes: Vec<ProbeNode>,
    // Identical source handles can bind differently in different home tables.
    operations: Vec<context::Operation>,
    unclassified: HashSet<usize>,
    frames: Vec<Vec<context::Frame>>,
    prefix: String,
    query: String,
    define: usize,
    home: String,
    guard: String,
    inactive: String,
    calls: Vec<items::Call>,
    overrides: HashSet<String>,
    original: String,
}

impl Analysis {
    pub fn nodes(&self) -> &[ProbeNode] {
        &self.nodes
    }
}

/// Requires a complete binding model (the edited model when previewing changes).
pub fn analyze(model: &Model, query: &str, cell: &Cell) -> Result<Analysis> {
    check_model(model)?;
    let mut analysis = analyze_query(model, query, cell)?;
    analysis.list_items(model)?;
    Ok(analysis)
}

fn analyze_query(model: &Model, query: &str, cell: &Cell) -> Result<Analysis> {
    let q = Body {
        text: query,
        bindings: bind_query(model, query),
        source: Source::Dax,
        expression: None,
    };
    let root = q.root()?;
    if let Some(id) = q
        .preorder(root)
        .find(|&id| q.kind(id) == N::VisualShapeClause)
    {
        return Err(q.unknown(id, "Visual calculations can change the returned cell."));
    }
    let visual = visual::recognize(model, &q, root, cell)?;
    let mut names = query.to_lowercase();
    for function in &model.functions {
        names.push_str(&function.name.to_lowercase());
        if let Some(e) = &function.expression {
            names.push_str(&e.text().to_lowercase());
        }
    }
    for table in &model.tables {
        names.push_str(&table.name.to_lowercase());
        for c in &table.columns {
            names.push_str(&c.name.to_lowercase())
        }
        for m in &table.measures {
            names.push_str(&m.name.to_lowercase());
            if let Some(e) = &m.expression {
                names.push_str(&e.text().to_lowercase())
            }
        }
    }
    let mut prefix = "__dw".to_string();
    while names.contains(&prefix) {
        prefix.push('_')
    }
    let define = q
        .bindings
        .syntax
        .tokens
        .first()
        .filter(|t| t.kind == dax_core::TokenKind::DefineKeyword)
        .map_or(0, |t| t.span.end() as usize);
    let mut analysis = Analysis {
        projection: q.range(visual.target),
        visual,
        nodes: vec![],
        operations: Default::default(),
        unclassified: HashSet::new(),
        frames: vec![],
        prefix,
        query: query.into(),
        define,
        guard: calculation_guard(model),
        inactive: items::inactive_guard(model),
        calls: vec![],
        overrides: HashSet::new(),
        original: String::new(),
        home: model
            .tables
            .iter()
            .find(|t| t.calculation_group.is_none())
            .ok_or_else(|| error("probe-metadata", "Missing home table for the sentinel."))?
            .name
            .clone(),
    };
    context::collect(model, &q, &mut analysis)?;
    // Inline expansion rebinds model expressions. A query-local object
    // could shadow a column, table or builtin in the emitted projection.
    if q.preorder(root).any(|id| {
        matches!(
            q.kind(id),
            N::TableDefinition | N::ColumnDefinition | N::FunctionDefinition
        )
    }) {
        analysis.calls.clear();
    }
    analysis.calls.sort_by_key(|c| c.start);
    analysis.original = analysis.nodes[0].expression.clone();
    Ok(analysis)
}
