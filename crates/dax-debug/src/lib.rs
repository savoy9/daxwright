//! A closed set of visual queries, and scalar probes in their original context.
use dax_contract::{Cell, Diagnostic, NodeId, ProbeNode, Severity, Source, SourceSpan};
use dax_core::{NodeId as Id, NodeKind as N, SourceKind};
use dax_model::{Expression, Mode, Model};
use dax_semantics::{Bindings, Target, Volatility, bind, bind_query, lookup};
use std::collections::HashSet;

mod context;
mod execute;
mod replay;
#[cfg(test)]
mod tests;
mod visual;
pub use execute::{DEFAULT_BUDGET, probe};

type Result<T> = std::result::Result<T, Box<Diagnostic>>;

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
    fn lazy_boolean(&self, id: Id) -> bool {
        self.kind(id) == N::BinaryExpression
            && self
                .bindings
                .syntax
                .children(id)
                .iter()
                .filter_map(|c| c.token())
                .any(|t| {
                    matches!(
                        self.bindings.syntax.tokens[t.index()]
                            .value_text(self.text)
                            .as_ref(),
                        "&&" | "||"
                    )
                })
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
    fn check_calls(&self, root: Id) -> Result<()> {
        for id in self.preorder(root) {
            if self.kind(id) == N::CallExpression
                && lookup(self.call(id)).is_some_and(|f| f.volatility() == Volatility::Volatile)
            {
                return Err(self.reject(
                    id,
                    "probe-volatile",
                    &format!("{} can change between executions.", self.call(id)),
                ));
            }
            if matches!(
                self.kind(id),
                N::OmittedArgument
                    | N::VariationExpression
                    | N::LambdaExpression
                    | N::StartAtClause
                    | N::VisualShapeClause
                    | N::DefinitionAnnotation
            ) {
                return Err(self.unknown(
                    id,
                    "Untested expression, argument omission or query clause.",
                ));
            }
        }
        Ok(())
    }
}

fn check_model(model: &Model, query: &str) -> Result<()> {
    if !model.roles.is_empty() {
        return Err(error(
            "probe-rls-untested",
            "Roles and row-level security are untested.",
        ));
    }
    let mut modes = Vec::new();
    for table in &model.tables {
        if let Some(group) = &table.calculation_group {
            // Prefer the selected item's diagnostic to an unrelated sibling's.
            // Even a literal selection cannot certify the rest of this context.
            let q = Body {
                text: query,
                bindings: bind_query(model, query),
                source: Source::Dax,
                expression: None,
            };
            let selected = q
                .preorder(q.root()?)
                .filter(|&id| q.call(id) == "TREATAS")
                .find_map(|id| {
                    let [rows, key] = q.args(id)[..] else {
                        return None;
                    };
                    if !matches!(q.target(key),Some(Target::Column{table:t,..}) if t==&table.name) {
                        return None;
                    }
                    let mut values = q.bindings.syntax.elements(rows);
                    let first = values.next()?;
                    (values.next().is_none() && q.kind(first) == N::LiteralExpression)
                        .then(|| q.name(first))
                });
            for item in group.items.iter().filter(|item| {
                selected
                    .as_ref()
                    .is_none_or(|s| item.name.eq_ignore_ascii_case(s))
            }) {
                let expr = item.expression.as_ref().ok_or_else(|| {
                    error(
                        "probe-calculation-context",
                        "Missing calculation item expression.",
                    )
                })?;
                let body = Body {
                    text: expr.text(),
                    bindings: bind(
                        model,
                        expr.text(),
                        SourceKind::CalculationItem,
                        Some(&table.name),
                    ),
                    source: Source::Model {
                        table: Some(table.name.clone()),
                        object: item.name.clone(),
                        property: "calculationItem.expression".into(),
                    },
                    expression: Some(expr),
                };
                let root = body.root()?;
                for id in body.preorder(root) {
                    if matches!(body.call(id), "ISSELECTEDMEASURE" | "SELECTEDMEASURENAME") {
                        return Err(body.reject(
                            id,
                            "probe-measure-identity",
                            "A potentially active calculation item tests measure identity.",
                        ));
                    }
                }
                let value = body
                    .bindings
                    .syntax
                    .expression(root)
                    .ok_or_else(|| body.unknown(root, "Missing calculation item body."))?;
                if body.call(value) != "SELECTEDMEASURE" || !body.args(value).is_empty() {
                    return Err(body.reject(
                        value,
                        "probe-calculation-value",
                        "A potentially active calculation item can change the probe value.",
                    ));
                }
            }
            return Err(error(
                "probe-calculation-context",
                "Cannot establish active calculation items for this visual.",
            ));
        }
        if table.partitions.is_empty() {
            return Err(error(
                "probe-metadata",
                "Cannot establish table storage mode without partitions.",
            ));
        }
        for p in &table.partitions {
            modes.push(if p.mode == Mode::Default {
                model.default_mode
            } else {
                p.mode
            });
        }
    }
    if modes.contains(&Mode::DirectLake) || model.default_mode == Mode::DirectLake {
        return Err(error(
            "probe-direct-lake-untested",
            "Direct Lake child values are untested.",
        ));
    }
    if modes.contains(&Mode::Dual) || modes.iter().any(|mode| Some(mode) != modes.first()) {
        return Err(error(
            "probe-composite-untested",
            "Composite and Dual models are untested.",
        ));
    }
    if modes.contains(&Mode::DirectQuery) || model.default_mode == Mode::DirectQuery {
        return Err(error(
            "probe-direct-query-untested",
            "DirectQuery child values are untested.",
        ));
    }
    if model.default_mode != Mode::Import
        || modes.is_empty()
        || modes.iter().any(|&m| m != Mode::Import)
    {
        return Err(error(
            "probe-metadata",
            "Cannot prove this is an Import model.",
        ));
    }
    Ok(())
}

/// One projected occurrence. Analysis never opens a connection or executes DAX.
pub struct Analysis {
    visual: visual::Visual,
    nodes: Vec<ProbeNode>,
    frames: Vec<Vec<context::Frame>>,
    prefix: String,
    query: String,
    define: usize,
}

impl Analysis {
    pub fn nodes(&self) -> &[ProbeNode] {
        &self.nodes
    }
}

/// Requires a complete binding model (the edited model when previewing changes).
pub fn analyze(model: &Model, query: &str, cell: &Cell) -> Result<Analysis> {
    check_model(model, query)?;
    analyze_query(model, query, cell)
}

fn analyze_query(model: &Model, query: &str, cell: &Cell) -> Result<Analysis> {
    let q = Body {
        text: query,
        bindings: bind_query(model, query),
        source: Source::Dax,
        expression: None,
    };
    let root = q.root()?;
    q.check_calls(root)?;
    let visual = visual::recognize(model, &q, root, cell)?;
    let mut names = query.to_lowercase();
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
        visual,
        nodes: vec![],
        frames: vec![],
        prefix,
        query: query.into(),
        define,
    };
    context::collect(model, &q, &mut analysis)?;
    Ok(analysis)
}
