//! Bind the names in one syntax tree. Node IDs are local to that tree.

use crate::{Function, Iteration, Kind, functions, lookup};
use dax_core::{NodeKind as N, ParseOptions, Reference, ReferenceKind as R, TokenKind, parse};
use dax_model::Model;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

mod diagnostic;
mod model;
mod shape;
use diagnostic::closest;
use shape::{FunctionShapes, SHAPE_BUDGET, Shape};

pub use dax_core::{NodeId, ParseArena, SourceKind};
pub use dax_model::Severity;
pub use model::{BindingCache, BoundExpression, ModelExpression, bind_model, model_expressions};

/// Canonical model spelling. A query override has a separate declaration ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MeasureId {
    pub table: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Table(String),
    External(External),
    Calendar {
        table: String,
        name: String,
    },
    Column {
        table: String,
        name: String,
    },
    Measure(MeasureId),
    /// Engine-generated `[_<measure> Goal]` backed by the KPI target expression.
    KpiGoal(MeasureId),
    KpiStatus(MeasureId),
    KpiTrend(MeasureId),
    Function(String),
    Builtin(&'static str),
    Variable(NodeId),
    Parameter(NodeId),
    /// External scalar supplied with the XMLA statement, not a lambda argument.
    QueryParameter(String),
    QueryTable(NodeId),
    QueryMeasure(NodeId),
    QueryFunction(NodeId),
    /// DEFINE COLUMN, the name literal introducing the column, or its producer
    /// for implicit names and columns introduced by a model function call.
    QueryColumn(NodeId),
    Keyword,
    /// Insufficient evidence, e.g. unknown row shape.
    Unresolved,
    /// No match in the applicable namespace (for functions, only a warning).
    Unknown,
    Ambiguous,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub(crate) query_local: bool,
    pub(crate) outside_schema: Option<&'static str>,
    pub(crate) model_function: bool,
    /// Half-open UTF-8 bytes in the input, suitable for `Expression::file_span`.
    pub span: Range<usize>,
    pub message: String,
    /// A candidate name, not an automatic edit.
    pub suggestion: Option<String>,
}

pub struct Bindings {
    /// Includes dax-core's syntax diagnostics, separate from binding diagnostics.
    pub syntax: ParseArena,
    pub diagnostics: Vec<Diagnostic>,
    /// One entry per use, including DEFINE qualifiers but not inferred projections.
    pub external: Vec<ExternalReference>,
    targets: HashMap<NodeId, Target>,
    /// Calls that may receive a visual scope, with the direct axis argument when known.
    pub(crate) visual_calls: HashMap<NodeId, Option<NodeId>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum External {
    Table(String),
    Measure(String),
}

pub struct ExternalReference {
    pub target: External,
    pub span: dax_core::TextSpan,
}

impl ExternalReference {
    pub fn message(&self, text: &str) -> String {
        format!(
            "{} relies on a deploy-time name. Definition, columns and types not checked.",
            self.span.text(text)
        )
    }

    pub fn diagnostic(
        &self,
        text: &str,
        span: dax_contract::SourceSpan,
    ) -> dax_contract::Diagnostic {
        dax_contract::Diagnostic {
            code: "external-reference".into(),
            severity: dax_contract::Severity::Info,
            span,
            location: None,
            message: self.message(text),
            fix: None,
        }
    }
}

impl Bindings {
    /// Bound endpoints of USERELATIONSHIP or CROSSFILTER, in argument order.
    pub fn relationship_columns(&self, call: NodeId) -> Option<[dax_model::ColumnRef; 2]> {
        let mut args = self.syntax.arguments(call);
        let mut next = || {
            let mut id = args.next()?;
            while self.syntax.nodes[id.index()].kind == N::ParenthesizedExpression {
                id = self.syntax.expression(id)?;
            }
            let Target::Column { table, name } = self.target(id)? else {
                return None;
            };
            Some(dax_model::ColumnRef {
                table: table.clone(),
                column: name.clone(),
            })
        };
        Some([next()?, next()?])
    }

    /// Accepts a reference, either part of a qualified name, or a call.
    pub fn target(&self, node: NodeId) -> Option<&Target> {
        self.targets.get(&node)
    }

    /// Direct references to model measures, once per occurrence, in source order.
    /// Query-defined measures instead bind to `Target::QueryMeasure`.
    pub fn measures(&self) -> impl Iterator<Item = &MeasureId> {
        self.syntax
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, node)| {
                if !matches!(node.kind, N::QualifiedName | N::BracketedName)
                    || node
                        .parent
                        .is_some_and(|p| self.syntax.nodes[p.index()].kind == N::QualifiedName)
                {
                    return None;
                }
                match self.target(NodeId::new(i as u32)?)? {
                    Target::Measure(id) => Some(id),
                    _ => None,
                }
            })
    }
}

/// A standalone expression without an enclosing table or row.
pub fn bind_expression(model: &Model, text: &str) -> Bindings {
    bind(model, text, SourceKind::Expression, None)
}

pub fn bind_query(model: &Model, text: &str) -> Bindings {
    bind(model, text, SourceKind::Query, None)
}

pub(crate) fn parse_options(kind: SourceKind) -> ParseOptions {
    ParseOptions {
        source_kind: kind,
        ..Default::default()
    }
}

/// Bind edited text in its original context. `table` is the home table, if any.
pub fn bind(model: &Model, text: &str, kind: SourceKind, table: Option<&str>) -> Bindings {
    bind_with_outputs(model, text, kind, table, None)
}

pub(crate) fn bind_with_outputs(
    model: &Model,
    text: &str,
    kind: SourceKind,
    table: Option<&str>,
    outputs: Option<&mut Vec<Option<Vec<String>>>>,
) -> Bindings {
    bind_cached(
        model,
        text,
        kind,
        table,
        outputs,
        &FunctionShapes::default(),
    )
}

fn bind_cached(
    model: &Model,
    text: &str,
    kind: SourceKind,
    table: Option<&str>,
    outputs: Option<&mut Vec<Option<Vec<String>>>>,
    functions: &FunctionShapes,
) -> Bindings {
    let syntax = parse(text, parse_options(kind));
    let references: Vec<_> = syntax.references(text).collect();
    let binder = bind_tree(model, text, &syntax, &references, kind, table, functions);
    if let Some(outputs) = outputs
        && syntax.diagnostics.is_empty()
        && let Some(root) = syntax.root()
    {
        for id in syntax.descendant_nodes(root, false) {
            if binder.kind(id) == N::EvaluateStatement {
                outputs.push(syntax.expression(id).and_then(|expr| binder.headers(expr)));
            }
        }
    }
    let Binder {
        targets,
        mut diagnostics,
        mut external,
        visual_calls,
        ..
    } = binder;
    diagnostics.sort_by_key(|d| d.span.start);
    external.sort_by_key(|r| r.span.start);
    Bindings {
        syntax,
        diagnostics,
        external,
        targets,
        visual_calls,
    }
}

fn bind_tree<'a>(
    model: &'a Model,
    text: &'a str,
    tree: &'a ParseArena,
    references: &'a [Reference<'a>],
    kind: SourceKind,
    table: Option<&str>,
    functions: &'a FunctionShapes,
) -> Binder<'a> {
    let mut binder = Binder {
        model,
        text,
        tree,
        functions,
        refs: references.iter().map(|r| (r.node, r)).collect(),
        definitions: Vec::new(),
        visuals: HashMap::new(),
        visual_calls: HashMap::new(),
        rows: HashMap::new(),
        homes: HashMap::new(),
        roles: HashMap::new(),
        lookup_results: HashMap::new(),
        targets: HashMap::new(),
        external: Vec::new(),
        diagnostics: Vec::new(),
    };
    binder.collect(kind, table);
    let mut forward = Vec::new();
    for reference in references {
        let mut target = binder.resolve(reference);
        if let Target::QueryColumn(source) = target
            && binder.roles.contains_key(&source)
            && binder.refs.contains_key(&source)
        {
            if let Some(column) = binder.projection(source) {
                target = column;
            } else {
                forward.push((reference.node, source));
            }
        }
        binder.record(reference.node, target);
    }
    for (id, source) in forward {
        if let Some(column) = binder.projection(source) {
            binder.record(id, column);
        }
    }
    binder
}

struct Definition {
    id: NodeId,
    name: String,
    table: Option<String>,
    target: Target,
}

struct Visual {
    clause: NodeId,
    densify: Option<NodeId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisualScope {
    Plain,
    Visual,
    Deferred,
}

struct Binder<'a> {
    model: &'a Model,
    functions: &'a FunctionShapes,
    text: &'a str,
    tree: &'a ParseArena,
    refs: HashMap<NodeId, &'a Reference<'a>>,
    definitions: Vec<Definition>,
    visuals: HashMap<NodeId, Visual>,
    visual_calls: HashMap<NodeId, Option<NodeId>>,
    rows: HashMap<NodeId, Shape>,
    homes: HashMap<NodeId, String>,
    roles: HashMap<NodeId, Kind>,
    lookup_results: HashMap<NodeId, NodeId>,
    targets: HashMap<NodeId, Target>,
    external: Vec<ExternalReference>,
    diagnostics: Vec<Diagnostic>,
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || (!a.is_ascii() || !b.is_ascii()) && a.to_lowercase() == b.to_lowercase()
}

fn unique(mut matches: impl Iterator<Item = Target>) -> Option<Target> {
    let first = matches.next()?;
    Some(if matches.next().is_some() {
        Target::Ambiguous
    } else {
        first
    })
}

pub(crate) fn node_value(tree: &ParseArena, text: &str, node: NodeId) -> String {
    if tree.nodes[node.index()].kind == N::DottedName {
        return tree
            .children(node)
            .iter()
            .filter_map(|c| c.node())
            .map(|n| node_value(tree, text, n))
            .collect::<Vec<_>>()
            .join(".");
    }
    tree.children(node)
        .first()
        .and_then(|c| c.token())
        .map(|t| tree.tokens[t.index()].value_text(text).into_owned())
        .unwrap_or_default()
}

impl Binder<'_> {
    fn kind(&self, id: NodeId) -> N {
        self.tree.nodes[id.index()].kind
    }

    fn value(&self, node: NodeId) -> String {
        node_value(self.tree, self.text, node)
    }

    fn record(&mut self, id: NodeId, target: Target) {
        if let Some((_, member)) = self.tree.qualified_name(id) {
            self.targets.insert(member, target.clone());
        }
        if let Some(parent) = self.tree.nodes[id.index()].parent
            && self.tree.callee(parent) == Some(id)
        {
            self.targets.insert(parent, target.clone());
        }
        self.targets.insert(id, target);
    }

    fn collect(&mut self, kind: SourceKind, table: Option<&str>) {
        let Some(root) = self.tree.root() else { return };
        let tree = self.tree;
        let children = |id| tree.children(id).iter().filter_map(|c| c.node());
        for section in children(root).filter(|&id| tree.nodes[id.index()].kind == N::DefineSection)
        {
            let last = tree.declarations(section).last();
            for id in tree.declarations(section) {
                let decl = tree.declaration(id).unwrap();
                let target = match self.kind(id) {
                    N::TableDefinition => {
                        // Only a final shape belongs to the query rather than the table.
                        let owner = if Some(id) == last { root } else { id };
                        if let Some(clause) =
                            children(owner).find(|&n| self.kind(n) == N::VisualShapeClause)
                        {
                            let densify = children(clause)
                                .find(|&n| self.kind(n) == N::VisualDensifyClause)
                                .and_then(|n| children(n).next());
                            self.visuals.insert(id, Visual { clause, densify });
                        }
                        Target::QueryTable(id)
                    }
                    N::ColumnDefinition => Target::QueryColumn(id),
                    N::MeasureDefinition => Target::QueryMeasure(id),
                    N::FunctionDefinition => Target::QueryFunction(id),
                    N::QueryVariableDefinition => Target::Variable(id),
                    _ => continue,
                };
                let (table, name) = if let Some(node) = decl.name.node() {
                    let (table, name) = match tree.qualified_name(node) {
                        Some((q, m)) => (Some(self.value(q)), self.value(m)),
                        None => (None, self.value(node)),
                    };
                    self.record(node, target.clone());
                    (table, name)
                } else if let Some(token) = decl.name.token() {
                    (
                        None,
                        tree.tokens[token.index()]
                            .value_text(self.text)
                            .into_owned(),
                    )
                } else {
                    continue;
                };
                self.definitions.push(Definition {
                    id,
                    name,
                    table,
                    target,
                });
            }
        }
        self.check_definitions();
        for (&table, visual) in &self.visuals {
            let mut input = self.initializer(table, SHAPE_BUDGET);
            input.visual_scope = true;
            self.rows.insert(visual.clause, input);
        }
        if let Some(table) = table {
            self.homes.insert(root, table.into());
            if matches!(
                kind,
                SourceKind::CalculatedColumn
                    | SourceKind::RowLevelSecurity
                    | SourceKind::DataCoverage
            ) {
                self.rows
                    .insert(root, self.table_shape(table, SHAPE_BUDGET));
            }
        }
        for i in 0..self.definitions.len() {
            let def = &self.definitions[i];
            if let Some(table) = def.table.clone() {
                let id = def.id;
                self.homes.insert(id, table.clone());
                let name = tree.declaration(id).unwrap().name.node().unwrap();
                let (q, _) = tree.qualified_name(name).unwrap();
                let target = self.resolve_table(q, &table);
                if self.kind(id) == N::ColumnDefinition {
                    let mut row = self.table_shape(&table, SHAPE_BUDGET);
                    row.visual_scope =
                        matches!(target, Target::QueryTable(t) if self.visuals.contains_key(&t));
                    self.rows.insert(id, row);
                }
                self.record(q, target);
            }
        }
        for (i, node) in tree.nodes.iter().enumerate() {
            let id = NodeId::new(i as u32).unwrap();
            match node.kind {
                N::CallExpression => self.call_scopes(id, kind),
                N::Parameter if matches!(kind, SourceKind::UdfBody | SourceKind::Query) => {
                    if let Some(default) = tree.declaration(id).and_then(|d| d.initializer)
                        && self.kind(default) == N::IdentifierName
                        && tree.descendant_nodes(id, false).any(|n| {
                            self.kind(n) == N::TypeHint
                                && same(tree.trimmed_span(n).text(self.text), "ANYREF")
                        })
                    {
                        let name = self.value(default);
                        if visual_axis(&name) || visual_reset(&name) {
                            self.roles.insert(default, Kind::Keyword);
                        }
                    }
                }
                N::EvaluateStatement => {
                    if let Some(expr) = tree.expression(id) {
                        for clause in
                            children(id).filter(|&n| tree.nodes[n.index()].kind == N::OrderByClause)
                        {
                            self.rows.insert(clause, self.shape(expr, SHAPE_BUDGET));
                        }
                    }
                }
                N::VariableExpression | N::DefineSection | N::ParameterList => {
                    let mut names = HashMap::new();
                    for decl in tree.declarations(id) {
                        let Some(token) = tree.declaration(decl).unwrap().name.token() else {
                            continue;
                        };
                        let span = tree.tokens[token.index()].span;
                        let name = span.text(self.text);
                        if !name.is_empty() && names.insert(name.to_lowercase(), decl).is_some() {
                            self.diagnostics.push(Diagnostic::local_error(
                                "duplicate-variable",
                                span,
                                format!("'{name}' is already declared in this scope."),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn check_definitions(&mut self) {
        let mut tables = HashSet::new();
        let mut measures = HashSet::new();
        let mut columns = HashSet::new();
        for def in &self.definitions {
            let name = &def.name;
            let code = match def.target {
                Target::QueryTable(_)
                    if !tables.insert(name.to_lowercase())
                        || self.model.tables.iter().any(|t| same(&t.name, name))
                        || self.definition(name, N::QueryVariableDefinition).is_some() =>
                {
                    "duplicate-table"
                }
                Target::QueryMeasure(_) if !measures.insert(name.to_lowercase()) => {
                    "duplicate-measure"
                }
                Target::QueryColumn(_)
                    if let Some(table) = &def.table
                        && (!columns.insert((table.to_lowercase(), name.to_lowercase()))
                            || self.base_column_exists(table, name)) =>
                {
                    "duplicate-column"
                }
                _ => continue,
            };
            let Some(node) = self.tree.declaration(def.id).and_then(|d| d.name.node()) else {
                continue;
            };
            let member = self.tree.qualified_name(node).map_or(node, |(_, m)| m);
            let span = self.tree.trimmed_span(member);
            self.diagnostics.push(Diagnostic::local_error(
                code,
                span,
                format!("'{name}' is already declared in this scope."),
            ));
        }
    }

    fn unwrapped(&self, mut id: NodeId) -> NodeId {
        while self.kind(id) == N::ParenthesizedExpression {
            let Some(inner) = self.tree.expression(id) else {
                break;
            };
            id = inner;
        }
        id
    }

    // WINDOW accepts omitted FromType and ToType both with and without an
    // empty slot. The relation and every clause after it move together.
    fn call_arguments(&self, call: NodeId, f: Option<&Function>) -> Vec<Option<NodeId>> {
        let mut args: Vec<_> = self.tree.argument_slots(call).collect();
        if f.is_some_and(|f| f.name == "WINDOW") {
            for i in [1, 3] {
                let Some(&Some(id)) = args.get(i) else {
                    continue;
                };
                if self.kind(id) == N::IdentifierName {
                    let word = self.value(id);
                    if same(&word, "REL") || same(&word, "ABS") {
                        continue;
                    }
                }
                args.insert(i, None);
            }
        }
        args
    }

    fn eager_argument(&self, call: NodeId, node: NodeId) -> bool {
        let Some(callee) = self.tree.callee(call) else {
            return false;
        };
        if callee == node || self.builtin(callee).is_some() {
            return true;
        }
        let Some(index) = self.tree.argument_slots(call).position(|arg| {
            arg.is_some_and(|arg| self.tree.ancestors_and_self(node).any(|n| n == arg))
        }) else {
            return false;
        };
        let Some(r) = self.refs.get(&callee) else {
            return false;
        };
        let parsed;
        let (tree, lambda, text) = match self.function(&r.name) {
            Some(Target::QueryFunction(id)) => (
                self.tree,
                self.tree.declaration(id).and_then(|d| d.initializer),
                self.text,
            ),
            Some(Target::Function(name)) => {
                let Some(body) = self
                    .model
                    .functions
                    .iter()
                    .find(|f| f.name == name)
                    .and_then(|f| f.expression.as_ref())
                else {
                    return false;
                };
                parsed = parse(body.text(), parse_options(SourceKind::UdfBody));
                if !parsed.diagnostics.is_empty() {
                    return false;
                }
                let lambda = parsed
                    .root()
                    .and_then(|root| parsed.children(root).first()?.node());
                (&parsed, lambda, body.text())
            }
            _ => return false,
        };
        // An EXPR argument can be ignored entirely. Don't infer a passing
        // mode when the declaration has no explicit hint.
        lambda
            .and_then(|l| tree.children(l).first()?.node())
            .and_then(|list| tree.declarations(list).nth(index))
            .is_some_and(|p| {
                tree.descendant_nodes(p, false).any(|n| {
                    tree.nodes[n.index()].kind == N::PassingModeHint
                        && same(tree.trimmed_span(n).text(text), "VAL")
                })
            })
    }

    fn projected(&self, column: NodeId) -> bool {
        self.refs.values().any(|r| {
            r.kind == R::Table
                && self.homes.get(&column).is_some_and(|t| same(t, &r.name))
                && self
                    .tree
                    .ancestors(r.node)
                    .find(|&p| self.kind(p) != N::ParenthesizedExpression)
                    .is_some_and(|p| self.kind(p) == N::EvaluateStatement)
        })
    }

    // Only count direct uses. Following references through other variables
    // or functions would require proving those declarations are used too.
    fn direct_use(&self, node: NodeId) -> bool {
        for n in self.tree.ancestors(node) {
            match self.kind(n) {
                N::CallExpression if !self.eager_argument(n, node) => return false,
                N::EvaluateStatement | N::TableDefinition | N::MeasureDefinition => return true,
                N::ColumnDefinition => return self.projected(n),
                N::QueryVariableDefinition | N::FunctionDefinition => return false,
                _ => {}
            }
        }
        false
    }

    fn visual_scope(&self, call: NodeId, kind: SourceKind) -> VisualScope {
        for n in self.tree.ancestors(call) {
            match self.kind(n) {
                N::CallExpression if !self.eager_argument(n, call) => return VisualScope::Deferred,
                N::FunctionDefinition => {
                    // A DEFINE function can inherit its caller's shape, or
                    // never be called. Model bodies are checked separately.
                    let called = self
                        .definitions
                        .iter()
                        .find(|d| d.id == n)
                        .is_some_and(|d| {
                            self.refs.values().any(|r| {
                                r.kind == R::Function
                                    && same(&r.name, &d.name)
                                    && self.direct_use(r.node)
                            })
                        });
                    return if called {
                        VisualScope::Visual
                    } else {
                        VisualScope::Deferred
                    };
                }
                // A query variable need not be bound until EVALUATE uses it.
                N::QueryVariableDefinition
                    if !self
                        .refs
                        .values()
                        .any(|r| r.declaration == Some(n) && self.direct_use(r.node)) =>
                {
                    return VisualScope::Deferred;
                }
                // An iterator can skip unused query columns. Only the direct
                // output of the whole table establishes their use here.
                N::ColumnDefinition => {
                    return if !self.projected(n) {
                        VisualScope::Deferred
                    } else if self.rows.get(&n).is_some_and(|row| row.visual_scope) {
                        VisualScope::Visual
                    } else {
                        VisualScope::Plain
                    };
                }
                _ => {}
            }
        }
        if matches!(kind, SourceKind::UdfBody | SourceKind::VisualCalculation) {
            VisualScope::Visual
        } else {
            VisualScope::Plain
        }
    }

    fn call_scopes(&mut self, call: NodeId, kind: SourceKind) {
        let Some(callee) = self.tree.callee(call) else {
            return;
        };
        let f = self.builtin(callee);
        let visual_function = f.filter(|f| {
            f.arguments
                .iter()
                .any(|a| matches!(a.kind, Kind::Axis | Kind::TableOrAxis))
        });
        let scope = if f.is_none() || visual_function.is_some() {
            self.visual_scope(call, kind)
        } else {
            VisualScope::Plain
        };
        let visual = scope != VisualScope::Plain;
        if visual && f.is_none() {
            self.visual_calls.insert(call, None);
        }
        let args = self.call_arguments(call, f);
        let iteration = f.map(Function::iteration);
        let mut extensions = None;
        let mut grouping = matches!(iteration, Some(Iteration::Groups { table: Some(_), .. }))
            || f.is_some_and(|f| f.name == "GROUPBY");
        let mut possible_input = false;
        for (index, &arg) in args.iter().enumerate() {
            let Some(arg) = arg else { continue };
            if grouping && index > 0 && self.string_literal(arg) {
                grouping = false;
                if f.is_some_and(|f| f.name == "SUMMARIZE") {
                    extensions = Some(index);
                }
            }
            let slot = f.and_then(|f| match f.name {
                "DATATABLE" if index + 1 < args.len() => Some(index % 2),
                "SELECTCOLUMNS" if index > 0 && self.kind(arg) != N::LiteralExpression => Some(2),
                _ => formal(f, index, args.len()),
            });
            let mut role = slot
                .zip(f)
                .map_or(Kind::Unknown, |(i, f)| f.arguments[i].kind);
            if args.len() == 1 && f.is_some_and(|f| matches!(f.name, "MIN" | "MAX")) {
                role = Kind::Column;
            }
            let keyword = visual_function.and_then(|f| match self.kind(arg) {
                N::IdentifierName => visual_keyword(f, index, Some(&self.value(arg)), visual),
                N::AxisPair => visual_keyword(f, index, None, visual),
                _ => None,
            });
            if index == 0 && f.is_some_and(|f| f.name == "RANK") {
                // The optional Ties slot can be skipped without a comma.
                role = Kind::TableOrAxis;
            }
            if visual
                && (keyword == Some(Kind::Axis)
                    || keyword.is_none() && matches!(role, Kind::Axis | Kind::TableOrAxis))
            {
                self.visual_calls.entry(call).or_insert(Some(arg));
            }
            if scope == VisualScope::Plain
                && keyword == Some(Kind::Axis)
                && self.kind(arg) == N::AxisPair
            {
                self.diagnostics.push(Diagnostic::local_error(
                    "unavailable-axis",
                    self.tree.trimmed_span(arg),
                    "A visual axis is not available in this scope.".into(),
                ));
            }
            let visual_word = keyword.is_some() && (visual || keyword != Some(Kind::Axis));
            if visual_word {
                role = Kind::Keyword;
            } else if scope == VisualScope::Deferred
                && matches!(role, Kind::Axis | Kind::TableOrAxis)
            {
                role = Kind::Unknown;
            }
            self.roles.insert(self.unwrapped(arg), role);
            if slot == Some(1)
                && f.is_some_and(|f| f.name == "LOOKUPVALUE")
                && let Some(result) = args[0]
            {
                self.lookup_results
                    .insert(self.unwrapped(arg), self.unwrapped(result));
            }
            if let Some(start) = extensions
                && index > start
                && (index - start) % 2 == 1
            {
                self.roles.insert(self.unwrapped(arg), Kind::Scalar);
                self.rows.insert(arg, self.grouping_row(&args[1..start]));
                continue;
            }
            if index > 0 && (grouping || f.is_some_and(|f| f.name == "CONTAINS") && index % 2 == 1)
            {
                if let Some(input) = args[0] {
                    self.rows.insert(arg, self.shape(input, SHAPE_BUDGET));
                }
                continue;
            }
            match iteration {
                Some(Iteration::Rows { table, expressions })
                    if slot.is_some_and(|i| expressions.contains(&i)) =>
                {
                    if let Some(&Some(input)) = args.get(table) {
                        self.rows.insert(arg, self.shape(input, SHAPE_BUDGET));
                    }
                }
                Some(Iteration::Window { relation, .. }) if index > relation => {
                    // Clauses can slide left over omitted optional slots.
                    // A missing relation is implicit, never the ORDERBY call.
                    if self
                        .tree
                        .callee(arg)
                        .and_then(|c| self.builtin(c))
                        .is_some_and(|f| f.returns == crate::Return::Clause)
                    {
                        let row = args[relation]
                            .map_or_else(Shape::unknown, |n| self.shape(n, SHAPE_BUDGET));
                        self.rows.insert(arg, row);
                    }
                }
                Some(Iteration::Unknown) | None => {
                    // A missing iteration fact cannot prove a name invalid. In
                    // particular an earlier table argument may introduce columns.
                    if possible_input && !f.is_some_and(|f| f.name == "GROUPBY") {
                        self.rows.insert(arg, Shape::unknown());
                    }
                    // Axis and ordering keywords do not introduce an implicit relation.
                    possible_input |= !visual_word && self.may_be_table(arg);
                }
                _ => {}
            }
        }
    }

    fn definition(&self, name: &str, kind: N) -> Option<Target> {
        unique(
            self.definitions
                .iter()
                .filter(|d| self.kind(d.id) == kind && same(name, &d.name))
                .map(|d| d.target.clone()),
        )
    }

    fn function(&self, name: &str) -> Option<Target> {
        self.definition(name, N::FunctionDefinition)
            .or_else(|| {
                unique(
                    self.model
                        .functions
                        .iter()
                        .filter(|f| same(&f.name, name))
                        .map(|f| Target::Function(f.name.clone())),
                )
            })
            .or_else(|| lookup(name).map(|f| Target::Builtin(f.name)))
    }

    fn builtin(&self, callee: NodeId) -> Option<&'static Function> {
        match self.function(&self.refs.get(&callee)?.name)? {
            Target::Builtin(name) => lookup(name),
            _ => None,
        }
    }

    fn variable(&self, r: &Reference<'_>) -> Option<Target> {
        let local = |id| {
            if self.kind(id) == N::Parameter {
                Target::Parameter(id)
            } else {
                Target::Variable(id)
            }
        };
        if r.kind == R::Variable {
            // Duplicate DEFINE VARs have no unique declaration. Never fall back to a table.
            return Some(r.declaration.map_or(Target::Ambiguous, local));
        }
        // dax-core folds ASCII only. A quoted use can also match by Unicode lowercase.
        if r.name.is_ascii() {
            return None;
        }
        for scope in self.tree.ancestors(r.node) {
            let list = match self.kind(scope) {
                N::VariableExpression => scope,
                N::LambdaExpression => self.tree.children(scope).iter().find_map(|c| c.node())?,
                _ => continue,
            };
            for id in self.tree.declarations(list) {
                let token = self.tree.declaration(id)?.name.token()?;
                if self.tree.trimmed_span(id).end() <= self.tree.trimmed_span(r.node).start
                    && same(
                        self.tree.tokens[token.index()].span.text(self.text),
                        &r.name,
                    )
                {
                    return Some(local(id));
                }
            }
        }
        self.definition(&r.name, N::QueryVariableDefinition)
    }

    fn table(&self, name: &str) -> Option<Target> {
        self.definition(name, N::TableDefinition).or_else(|| {
            unique(
                self.model
                    .tables
                    .iter()
                    .filter(|t| same(&t.name, name))
                    .map(|t| Target::Table(t.name.clone())),
            )
        })
    }

    fn resolve_table(&mut self, id: NodeId, name: &str) -> Target {
        if let Some(target) = self.table(name) {
            return self.diagnose(id, name, target, "unknown-table", None);
        }
        if crate::external::matches(&self.model.external.tables, name) {
            return self.external(id, External::Table(name.into()));
        }
        let suggestion = closest(name, self.table_names());
        self.diagnose(id, name, Target::Unknown, "unknown-table", suggestion)
    }

    fn external(&mut self, id: NodeId, target: External) -> Target {
        self.external.push(ExternalReference {
            target: target.clone(),
            span: self.tree.trimmed_span(id),
        });
        Target::External(target)
    }

    fn table_names(&self) -> Vec<&str> {
        self.model
            .tables
            .iter()
            .map(|t| t.name.as_str())
            .chain(
                self.definitions
                    .iter()
                    .filter(|d| self.kind(d.id) == N::TableDefinition)
                    .map(|d| d.name.as_str()),
            )
            .collect()
    }

    fn resolve(&mut self, r: &Reference<'_>) -> Target {
        let name = r.name.as_ref();
        let id = r.node;
        match r.kind {
            R::Parameter => Target::QueryParameter(name.to_lowercase()),
            R::Function => {
                let target = self.function(name).unwrap_or(Target::Unknown);
                if target != Target::Unknown && target != Target::Ambiguous {
                    return target;
                }
                let candidates = functions()
                    .iter()
                    .map(|f| f.name)
                    .chain(self.model.functions.iter().map(|f| f.name.as_str()))
                    .chain(
                        self.definitions
                            .iter()
                            .filter(|d| self.kind(d.id) == N::FunctionDefinition)
                            .map(|d| d.name.as_str()),
                    );
                self.diagnose(
                    id,
                    name,
                    target,
                    "unknown-function",
                    closest(name, candidates),
                )
            }
            R::Variable | R::Table => {
                if let Some(var) = self.variable(r) {
                    return var;
                }
                let role = self.roles.get(&id);
                if self.kind(id) == N::IdentifierName
                    && (matches!(role, Some(Kind::Keyword))
                        || matches!(role, Some(Kind::ScalarOrKeyword))
                            && matches!(
                                name.to_ascii_uppercase().as_str(),
                                "ASC"
                                    | "DESC"
                                    | "INTEGER"
                                    | "TEXT"
                                    | "BOTH"
                                    | "NONE"
                                    | "ONEWAY"
                                    | "ONEWAY_LEFTFILTERSRIGHT"
                                    | "ONEWAY_RIGHTFILTERSLEFT"
                            )
                        || matches!(name.to_ascii_uppercase().as_str(), "TRUE" | "FALSE"))
                {
                    return Target::Keyword;
                }
                if let Some(target) = self.table(name) {
                    return self.diagnose(id, name, target, "unknown-table", None);
                }
                if self.kind(id) == N::IdentifierName
                    && visual_axis(name)
                    && matches!(role, Some(Kind::Axis | Kind::TableOrAxis))
                {
                    self.diagnostics.push(Diagnostic::local_error(
                        "unavailable-axis",
                        self.tree.trimmed_span(id),
                        format!("Visual axis '{name}' is not available in this scope."),
                    ));
                    return Target::Unknown;
                }
                let calendar = self.allows_calendar(id);
                if calendar
                    && let Some(target) = unique(self.model.tables.iter().flat_map(|t| {
                        t.calendars.iter().filter(|c| same(name, &c.name)).map(|c| {
                            Target::Calendar {
                                table: t.name.clone(),
                                name: c.name.clone(),
                            }
                        })
                    }))
                {
                    return self.diagnose(id, name, target, "unknown-table", None);
                }
                if crate::external::matches(&self.model.external.tables, name) {
                    return self.external(id, External::Table(name.into()));
                }
                if self.kind(id) == N::IdentifierName
                    && matches!(role, Some(Kind::ScalarOrKeyword | Kind::Unknown))
                {
                    return Target::Unresolved;
                }
                let table = self.kind(id) == N::QuotedName
                    || matches!(role, Some(Kind::Table | Kind::TableRef));
                let mut candidates = self.table_names();
                if calendar {
                    candidates.extend(
                        self.model
                            .tables
                            .iter()
                            .flat_map(|t| t.calendars.iter().map(|c| c.name.as_str())),
                    );
                }
                if !table {
                    for scope in self.tree.ancestors(id) {
                        for d in self.tree.declarations(scope) {
                            if let Some(t) = self.tree.declaration(d).unwrap().name.token() {
                                candidates.push(self.tree.tokens[t.index()].span.text(self.text));
                            }
                        }
                    }
                }
                self.diagnose(
                    id,
                    name,
                    Target::Unknown,
                    if table {
                        "unknown-table"
                    } else {
                        "unknown-name"
                    },
                    closest(name, candidates),
                )
            }
            R::Column | R::Measure => self.member(r),
        }
    }
}

pub(crate) fn visual_axis(name: &str) -> bool {
    same(name, "ROWS") || same(name, "COLUMNS")
}

fn visual_reset(name: &str) -> bool {
    same(name, "HIGHESTPARENT") || same(name, "LOWESTPARENT") || same(name, "NONE")
}

// Visual calls can omit optional slots without writing empty arguments.
fn visual_keyword(f: &Function, index: usize, word: Option<&str>, visual: bool) -> Option<Kind> {
    let rest = f.arguments.get(index..)?;
    let name = word.unwrap_or_default();
    for a in rest {
        let matches = match a.name {
            "Ties" => same(name, "DENSE") || same(name, "SKIP"),
            "Axis" | "Relation" if word.is_none() || visual_axis(name) => return Some(Kind::Axis),
            "Blanks" => {
                same(name, "KEEP")
                    || same(name, "DEFAULT")
                    || same(name, "FIRST")
                    || same(name, "LAST")
            }
            "Reset" => visual && visual_reset(name),
            _ => false,
        };
        if matches || !a.skippable {
            return matches.then_some(Kind::Keyword);
        }
    }
    None
}

// Fold repeated slots only for a single trailing group. A signature with
// several groups (e.g. SUMMARIZECOLUMNS) needs its own shape rule.
pub(crate) fn formal(f: &Function, index: usize, count: usize) -> Option<usize> {
    // The optional fallback follows *all* search or test/result pairs.
    if matches!(f.name, "LOOKUPVALUE" | "SWITCH") && index > 0 {
        return Some(if index + 1 == count && count.is_multiple_of(2) {
            3
        } else {
            1 + (index - 1) % 2
        });
    }
    let args = f.arguments;
    if index < args.len() {
        return Some(index);
    }
    let group = args.last()?.repeat_group?;
    let first = args.iter().position(|a| a.repeat_group == Some(group))?;
    Some(first + (index - first) % (args.len() - first))
}
