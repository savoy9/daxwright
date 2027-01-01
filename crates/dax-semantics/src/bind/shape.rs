use super::*;
use crate::Return;
use std::cell::RefCell;

// DEFINE can refer forward, including cycles. Split the remaining work
// between join inputs so branching recursion is bounded too.
pub(super) const SHAPE_BUDGET: usize = 64;

fn kpi_parts(name: &str) -> Option<(&str, &str)> {
    let (base, suffix) = name.strip_prefix('_')?.rsplit_once(' ')?;
    ["Goal", "Status", "Trend"]
        .iter()
        .any(|s| same(suffix, s))
        .then_some((base, suffix))
}

pub(super) fn inferred_columns(t: &dax_model::Table) -> bool {
    t.columns.is_empty()
        && t.partitions
            .iter()
            .any(|p| p.kind == dax_model::PartitionKind::Calculated)
}

#[derive(Clone, Default)]
pub(super) struct Shape {
    columns: Vec<Field>,
    open: bool,
    open_function: bool,
    /// Shape clauses and visual calculations cannot fall back to model measures.
    pub(super) visual_scope: bool,
    model_columns: bool,
    uncertain_headers: bool,
}

#[derive(Clone)]
struct Field {
    name: String,
    table: Option<String>,
    target: Target,
    projected: bool,
}

// Shared by the model walk, never across models. None marks an active
// definition; an unknown shape is itself a cacheable result.
#[derive(Default)]
pub(super) struct FunctionShapes(RefCell<HashMap<String, Option<Shape>>>);

impl FunctionShapes {
    fn get(&self, model: &Model, name: &str, call: NodeId) -> Shape {
        let mut row = if let Some(cached) = self.0.borrow().get(name) {
            cached.clone().unwrap_or_else(Shape::unknown)
        } else {
            // A nested binding starts its own shape budget. Bound stack use
            // independently of both the syntax depth and the cycle guard.
            if self.0.borrow().values().filter(|v| v.is_none()).count() >= 8 {
                return Shape::unknown();
            }
            self.0.borrow_mut().insert(name.into(), None);
            let row = self.infer(model, name).unwrap_or_else(Shape::unknown);
            self.0.borrow_mut().insert(name.into(), Some(row.clone()));
            row
        };
        // A lambda's local node IDs have no meaning in the caller's tree.
        for field in &mut row.columns {
            if matches!(field.target, Target::QueryColumn(_)) {
                field.target = Target::QueryColumn(call);
            }
        }
        row
    }

    fn infer(&self, model: &Model, name: &str) -> Option<Shape> {
        let body = model
            .functions
            .iter()
            .find(|f| f.name == name)?
            .expression
            .as_ref()?;
        let text = body.text();
        let kind = SourceKind::UdfBody;
        let tree = parse(text, parse_options(kind));
        if !tree.diagnostics.is_empty() {
            return None;
        }
        let lambda = tree.children(tree.root()?).first()?.node()?;
        let refs: Vec<_> = tree.references(text).collect();
        let binder = bind_tree(model, text, &tree, &refs, kind, None, self);
        let mut row = binder.lambda_shape(lambda, SHAPE_BUDGET);
        binder.resolve_projections(&mut row)?;
        Some(row)
    }
}

impl Shape {
    fn function_result(mut self) -> Self {
        self.open_function = self.open;
        self
    }

    pub(super) fn unknown() -> Self {
        Self {
            open: true,
            ..Self::default()
        }
    }

    fn named(&self, name: &str, table: Option<&str>) -> Option<Target> {
        unique(
            self.columns
                .iter()
                .filter(|c| {
                    same(&c.name, name)
                        && table.is_none_or(|t| c.table.as_ref().is_some_and(|q| same(q, t)))
                })
                .map(|c| c.target.clone()),
        )
    }

    fn alias_parts(name: String) -> (Option<String>, String) {
        // DAX permits a qualified column name inside a string, e.g. "X[A]".
        if name.ends_with(']') {
            let tree = parse(&name, ParseOptions::default());
            let qualified = tree.references(&name).next().and_then(|r| {
                if tree.diagnostics().len() != 0 {
                    return None;
                }
                Some((Some(r.qualifier?.into_owned()), r.name.into_owned()))
            });
            qualified.unwrap_or((None, name))
        } else {
            (None, name)
        }
    }

    fn alias(&mut self, name: String, id: NodeId) {
        let (table, name) = Self::alias_parts(name);
        self.columns.push(Field {
            name,
            table,
            target: Target::QueryColumn(id),
            projected: false,
        });
    }
}

impl Binder<'_> {
    /// Row scopes can be useful for binding even when they aren't sufficient
    /// to predict the exact column names returned over XMLA.
    pub(super) fn headers(&self, expr: NodeId) -> Option<Vec<String>> {
        let mut row = self.shape(expr, SHAPE_BUDGET);
        self.resolve_projections(&mut row)?;
        if row.open || row.uncertain_headers || row.columns.is_empty() || !self.visuals.is_empty() {
            return None;
        }
        Some(
            row.columns
                .into_iter()
                .map(|field| {
                    format!(
                        "{}[{}]",
                        field.table.as_deref().unwrap_or_default(),
                        field.name
                    )
                })
                .collect(),
        )
    }

    // Resolve unnamed projections in their defining tree before exporting
    // either model column identities or the original casing of headers.
    fn resolve_projections(&self, row: &mut Shape) -> Option<()> {
        for field in &mut row.columns {
            if field.projected
                && let Target::QueryColumn(source) = field.target
            {
                field.target = self.projection(source)?;
                match &field.target {
                    Target::Column { table, name } => {
                        field.table = Some(table.clone());
                        field.name = name.clone();
                    }
                    Target::QueryColumn(id) if self.string_literal(*id) => {
                        (field.table, field.name) = Shape::alias_parts(self.value(*id));
                    }
                    Target::QueryColumn(_) => row.uncertain_headers = true,
                    _ => return None,
                }
                field.projected = false;
            }
        }
        Some(())
    }

    // Shapes are collected before references are bound (including forward
    // DEFINE references). An unnamed projection points to its source argument
    // until that argument has been resolved in its original scope.
    pub(super) fn projection(&self, mut source: NodeId) -> Option<Target> {
        for _ in 0..SHAPE_BUDGET {
            match self.targets.get(&source) {
                Some(Target::QueryColumn(next))
                    if self.refs.contains_key(next) && self.roles.contains_key(next) =>
                {
                    source = *next;
                }
                Some(t @ (Target::Column { .. } | Target::QueryColumn(_) | Target::Unresolved)) => {
                    return Some(t.clone());
                }
                _ => return None,
            }
        }
        Some(Target::Unresolved)
    }

    fn measure(&self, name: &str, table: Option<&str>) -> Option<Target> {
        if let Some(target) = self.definition(name, N::MeasureDefinition) {
            return table
                .is_none_or(|t| {
                    self.definitions
                        .iter()
                        .any(|d| d.target == target && d.table.as_ref().is_some_and(|q| same(q, t)))
                })
                .then_some(target);
        }
        if table.is_some_and(|t| self.definition(t, N::TableDefinition).is_some()) {
            return None;
        }
        let matched = unique(
            self.model
                .tables
                .iter()
                .filter(|t| table.is_none_or(|q| same(q, &t.name)))
                .flat_map(|t| {
                    t.measures.iter().filter(|m| same(&m.name, name)).map(|m| {
                        Target::Measure(MeasureId {
                            table: t.name.clone(),
                            name: m.name.clone(),
                        })
                    })
                }),
        );
        if matched.is_some() {
            return matched;
        }
        let (base, suffix) = kpi_parts(name)?;
        unique(
            self.model
                .tables
                .iter()
                .filter(|t| table.is_none_or(|q| same(q, &t.name)))
                .flat_map(|t| {
                    t.measures
                        .iter()
                        .filter(|m| same(base, &m.name))
                        .filter_map(|m| {
                            let id = MeasureId {
                                table: t.name.clone(),
                                name: m.name.clone(),
                            };
                            if m.kpi_target.is_some() && same(suffix, "Goal") {
                                Some(Target::KpiGoal(id))
                            } else if m.kpi_status.is_some() && same(suffix, "Status") {
                                Some(Target::KpiStatus(id))
                            } else if m.kpi_trend.is_some() && same(suffix, "Trend") {
                                Some(Target::KpiTrend(id))
                            } else {
                                None
                            }
                        })
                }),
        )
    }

    pub(super) fn column_name_taken(&self, table: &str, name: &str) -> bool {
        match self.table(table) {
            Some(Target::QueryTable(id)) => {
                self.initializer(id, SHAPE_BUDGET)
                    .named(name, None)
                    .is_some()
                    || self.definitions.iter().any(|d| {
                        matches!(d.target, Target::QueryMeasure(_))
                            && same(&d.name, name)
                            && d.table.as_ref().is_some_and(|t| same(t, table))
                    })
            }
            Some(Target::Table(t)) => self.model.tables.iter().any(|table| {
                table.name == t
                    && (table.columns.iter().any(|c| same(&c.name, name))
                        || table.measures.iter().any(|m| same(&m.name, name)))
            }),
            _ => false,
        }
    }

    fn column(&self, table: &str, name: &str) -> Option<Target> {
        if let Some(target) = unique(
            self.definitions
                .iter()
                .filter(|d| {
                    self.kind(d.id) == N::ColumnDefinition
                        && same(name, &d.name)
                        && d.table.as_ref().is_some_and(|t| same(t, table))
                })
                .map(|d| d.target.clone()),
        ) {
            return Some(target);
        }
        if self.definition(table, N::TableDefinition).is_some() {
            let shape = self.table_shape(table, SHAPE_BUDGET);
            return shape
                .named(name, None)
                .or(shape.open.then_some(Target::Unresolved));
        }
        self.model
            .tables
            .iter()
            .find(|t| same(&t.name, table))
            .and_then(|t| {
                if inferred_columns(t) {
                    return Some(Target::Unresolved);
                }
                unique(
                    t.columns
                        .iter()
                        .filter(|c| same(&c.name, name))
                        .map(|c| Target::Column {
                            table: t.name.clone(),
                            name: c.name.clone(),
                        }),
                )
            })
    }

    pub(super) fn possible_kpi(&self, member: NodeId, name: &str) -> bool {
        let Some((base, _)) = kpi_parts(name) else {
            return false;
        };
        let table = self.tree.nodes[member.index()]
            .parent
            .and_then(|p| self.tree.qualified_name(p))
            .map(|(q, _)| self.value(q));
        self.model.tables.iter().any(|t| {
            table.as_ref().is_none_or(|q| same(q, &t.name))
                && t.measures.iter().any(|m| same(base, &m.name))
        })
    }

    pub(super) fn query_local_member(&self, member: NodeId) -> bool {
        for scope in self.tree.ancestors_and_self(member) {
            if let Some(row) = self.rows.get(&scope)
                && row.visual_scope
            {
                return !row.open && !row.model_columns;
            }
        }
        // Bare names can fall back to model measures, even in a query table's row.
        let Some((q, _)) = self.tree.nodes[member.index()]
            .parent
            .and_then(|p| self.tree.qualified_name(p))
        else {
            return false;
        };
        if !matches!(self.targets.get(&q), Some(Target::QueryTable(_))) {
            return false;
        }
        let row = self.table_shape(&self.value(q), SHAPE_BUDGET);
        !row.open && !row.model_columns
    }

    fn unresolved_member(&mut self, id: NodeId, name: &str, open_function: bool) -> Target {
        if open_function {
            self.diagnose(id, name, Target::Unresolved, "unchecked-column", None)
        } else {
            Target::Unresolved
        }
    }

    pub(super) fn member(&mut self, r: &Reference<'_>) -> Target {
        let name = r.name.as_ref();
        let table = r.qualifier.as_deref().filter(|q| !q.is_empty());
        let id = r.node;
        let qualified = self.tree.qualified_name(id);
        let member = qualified.map_or(id, |(_, m)| m);
        // LOOKUPVALUE binds a bare search column only in the result column's
        // table, even when an outer row has a column with the same name.
        if table.is_none()
            && let Some(result) = self.lookup_results.get(&id)
            && let Some(Target::Column { table, .. }) = self.targets.get(result)
        {
            let target = self.column(table, name).unwrap_or(Target::Unknown);
            return self.diagnose(member, name, target, "unknown-member", None);
        }
        // Only the base is a reference, and it must be a column, not a measure.
        let variation = self.tree.nodes[id.index()]
            .parent
            .is_some_and(|p| self.kind(p) == N::VariationExpression);
        let mut open = false;
        let mut open_function = false;
        let mut candidates = Vec::new();
        let mut home = None;
        for scope in self.tree.ancestors_and_self(id) {
            if let Some(row) = self.rows.get(&scope) {
                if let Some(target) = row.named(name, table) {
                    if let Some((q, _)) = qualified {
                        self.record(
                            q,
                            table
                                .and_then(|t| self.table(t))
                                .unwrap_or(Target::Unresolved),
                        );
                    }
                    return self.diagnose(member, name, target, "unknown-member", None);
                }
                candidates.extend(row.columns.iter().map(|c| c.name.as_str()));
                open |= row.open;
                open_function |= row.open_function;
                if open && (table.is_none() || row.visual_scope) {
                    return self.unresolved_member(member, name, open_function);
                }
                if row.visual_scope {
                    return self.diagnose(
                        member,
                        name,
                        Target::Unknown,
                        "unknown-member",
                        closest(name, candidates),
                    );
                }
            }
            if let Some(t) = self.homes.get(&scope) {
                home = Some(t.as_str());
            }
        }
        let target = if let (Some((q, _)), Some(table)) = (qualified, table) {
            let qualifier = self.table(table);
            if qualifier.is_none() && crate::external::matches(&self.model.external.tables, table) {
                let target = self.external(id, External::Table(table.into()));
                self.record(q, target.clone());
                return self
                    .column(table, name)
                    .or_else(|| self.measure(name, Some(table)))
                    .unwrap_or(target);
            }
            let qualifier = qualifier.unwrap_or(if open {
                Target::Unresolved
            } else {
                Target::Unknown
            });
            let bad = matches!(
                qualifier,
                Target::Unknown | Target::Ambiguous | Target::Unresolved
            );
            if bad {
                let suggestion = closest(table, self.table_names());
                let target = self.diagnose(q, table, qualifier, "unknown-table", suggestion);
                self.record(q, target.clone());
                if target == Target::Unresolved {
                    return self.unresolved_member(member, name, open_function);
                }
                return target;
            }
            self.targets.insert(q, qualifier);
            let column = self.column(table, name);
            match column {
                None | Some(Target::Unresolved) if !variation => {
                    self.measure(name, Some(table)).or(column)
                }
                _ => column,
            }
        } else if variation {
            home.and_then(|t| self.column(t, name))
        } else {
            let column = || home.and_then(|t| self.column(t, name));
            let measure = || self.measure(name, None);
            if matches!(
                self.roles.get(&id),
                Some(
                    Kind::Column
                        | Kind::GroupBy
                        | Kind::TableOrColumnRef
                        | Kind::ColumnOrTable
                        | Kind::DateSet
                )
            ) {
                column().or_else(measure)
            } else {
                measure().or_else(column)
            }
        };
        if target == Some(Target::Unresolved) {
            let from_function = table.or(home).is_some_and(|t| {
                self.definition(t, N::TableDefinition).is_some()
                    && self.table_shape(t, SHAPE_BUDGET).open_function
            });
            return self.unresolved_member(member, name, open_function || from_function);
        }
        if let Some(target) = target {
            return self.diagnose(member, name, target, "unknown-member", None);
        }
        let query_table = table.is_some_and(|t| self.definition(t, N::TableDefinition).is_some());
        if !query_table
            && !variation
            && crate::external::matches(&self.model.external.measures, name)
            && self.measure(name, None).is_none()
        {
            return self.external(id, External::Measure(name.into()));
        }
        if open {
            return self.unresolved_member(member, name, open_function);
        }
        for t in &self.model.tables {
            if !query_table && table.is_none_or(|q| same(q, &t.name)) {
                if !variation {
                    candidates.extend(t.measures.iter().map(|m| m.name.as_str()));
                }
                if table.or(home).is_some_and(|q| same(q, &t.name)) {
                    candidates.extend(t.columns.iter().map(|c| c.name.as_str()));
                }
            }
        }
        candidates.extend(
            self.definitions
                .iter()
                .filter(|d| {
                    matches!(d.target, Target::QueryColumn(_))
                        || !variation && matches!(d.target, Target::QueryMeasure(_))
                })
                .map(|d| d.name.as_str()),
        );
        self.diagnose(
            member,
            name,
            Target::Unknown,
            "unknown-member",
            closest(name, candidates),
        )
    }

    pub(super) fn may_be_table(&self, id: NodeId) -> bool {
        match self.kind(id) {
            N::CallExpression => self
                .tree
                .callee(id)
                .and_then(|c| self.builtin(c))
                .is_none_or(|f| {
                    !matches!(
                        f.returns,
                        Return::Scalar | Return::Never | Return::Modifier | Return::Clause
                    )
                }),
            N::IdentifierName
            | N::QuotedName
            | N::TableConstructorExpression
            | N::VariableExpression
            | N::VariationExpression
            | N::ParenthesizedExpression => true,
            _ => false,
        }
    }

    pub(super) fn table_shape(&self, table: &str, budget: usize) -> Shape {
        let mut row = match self.table(table) {
            Some(Target::QueryTable(id)) => {
                let mut row = self.initializer(id, budget);
                row.uncertain_headers = true;
                if let Some(label) = self.visuals.get(&id).and_then(|v| v.densify) {
                    if self.kind(label) == N::LiteralExpression {
                        row.alias(self.value(label), label);
                    } else {
                        row.open = true;
                    }
                }
                for c in &mut row.columns {
                    c.table = Some(table.into());
                }
                row
            }
            Some(Target::Table(name)) => {
                let t = self.model.tables.iter().find(|t| t.name == name).unwrap();
                Shape {
                    columns: t
                        .columns
                        .iter()
                        .map(|c| Field {
                            name: c.name.clone(),
                            table: Some(name.clone()),
                            target: Target::Column {
                                table: name.clone(),
                                name: c.name.clone(),
                            },
                            projected: false,
                        })
                        .collect(),
                    open: inferred_columns(t),
                    model_columns: true,
                    ..Shape::default()
                }
            }
            _ => Shape::unknown(),
        };
        for d in &self.definitions {
            if self.kind(d.id) == N::ColumnDefinition
                && d.table.as_ref().is_some_and(|t| same(table, t))
            {
                row.columns.retain(|c| !same(&c.name, &d.name));
                row.columns.push(Field {
                    name: d.name.clone(),
                    table: d.table.clone(),
                    target: d.target.clone(),
                    projected: false,
                });
            }
        }
        row
    }

    pub(super) fn initializer(&self, id: NodeId, budget: usize) -> Shape {
        self.tree
            .declaration(id)
            .and_then(|d| d.initializer)
            .map_or_else(Shape::unknown, |expr| self.shape(expr, budget))
    }

    pub(super) fn shape(&self, id: NodeId, budget: usize) -> Shape {
        let Some(budget) = budget.checked_sub(1) else {
            return Shape::unknown();
        };
        let next = |node| self.shape(node, budget);
        match self.kind(id) {
            N::IdentifierName | N::QuotedName => {
                let Some(r) = self.refs.get(&id) else {
                    return Shape::unknown();
                };
                match self.variable(r) {
                    Some(Target::Variable(d)) => self.initializer(d, budget),
                    Some(_) => Shape::unknown(),
                    None => self.table_shape(&r.name, budget),
                }
            }
            N::ParenthesizedExpression => {
                self.tree.expression(id).map_or_else(Shape::unknown, next)
            }
            N::VariableExpression => self
                .tree
                .return_expression(id)
                .map_or_else(Shape::unknown, next),
            N::TableConstructorExpression => {
                let mut row = Shape::default();
                let fields: Vec<_> = self
                    .tree
                    .elements(id)
                    .next()
                    .into_iter()
                    .flat_map(|n| self.tree.elements(n))
                    .collect();
                if fields.len() <= 1 {
                    row.alias("Value".into(), id)
                } else {
                    for (i, field) in fields.into_iter().enumerate() {
                        row.alias(format!("Value{}", i + 1), field)
                    }
                }
                row
            }
            N::CallExpression => self.call_shape(id, budget),
            _ => Shape::unknown(),
        }
    }

    pub(super) fn string_literal(&self, n: NodeId) -> bool {
        self.kind(n) == N::LiteralExpression
            && self
                .tree
                .children(n)
                .first()
                .and_then(|c| c.token())
                .is_some_and(|t| self.tree.tokens[t.index()].kind == TokenKind::StringLiteralToken)
    }

    pub(super) fn grouping_row(&self, args: &[Option<NodeId>]) -> Shape {
        let mut row = Shape::default();
        for &n in args.iter().flatten() {
            self.project(&mut row, n);
        }
        row
    }

    fn project(&self, row: &mut Shape, n: NodeId) {
        let n = self.unwrapped(n);
        if let Some(r) = self.refs.get(&n)
            && matches!(r.kind, R::Column | R::Measure)
        {
            row.columns.push(Field {
                name: r.name.to_string(),
                table: r.qualifier.as_deref().map(str::to_owned),
                target: Target::QueryColumn(n),
                projected: true,
            });
        } else {
            row.open = true;
        }
    }

    fn summary_filter(&self, n: NodeId) -> bool {
        match self.kind(n) {
            // A parameter here could supply a grouping column, not a filter.
            N::IdentifierName | N::QuotedName => !self
                .refs
                .get(&n)
                .is_some_and(|r| matches!(self.variable(r), Some(Target::Parameter(_)))),
            N::TableConstructorExpression | N::VariableExpression => true,
            N::CallExpression => self
                .tree
                .callee(n)
                .and_then(|c| self.builtin(c))
                .is_some_and(|f| {
                    matches!(f.returns, Return::Table | Return::TableRef) || f.name == "NONVISUAL"
                }),
            _ => false,
        }
    }

    fn lambda_shape(&self, lambda: NodeId, budget: usize) -> Shape {
        if self.kind(lambda) != N::LambdaExpression {
            return Shape::unknown();
        }
        self.tree
            .children(lambda)
            .iter()
            .filter_map(|c| c.node())
            .nth(1)
            .map_or_else(Shape::unknown, |body| self.shape(body, budget))
    }

    fn call_shape(&self, id: NodeId, budget: usize) -> Shape {
        let target = self
            .tree
            .callee(id)
            .and_then(|c| self.refs.get(&c))
            .and_then(|r| self.function(&r.name));
        let f = match target {
            Some(Target::Builtin(name)) => lookup(name).unwrap(),
            Some(Target::Function(name)) => {
                return self.functions.get(self.model, &name, id).function_result();
            }
            Some(Target::QueryFunction(decl)) => {
                return self
                    .tree
                    .declaration(decl)
                    .and_then(|d| d.initializer)
                    .map_or_else(Shape::unknown, |n| self.lambda_shape(n, budget))
                    .function_result();
            }
            _ => return Shape::unknown(),
        };
        let args = self.call_arguments(id, Some(f));
        let input = |i: usize| {
            args.get(i)
                .copied()
                .flatten()
                .map_or_else(Shape::unknown, |n| self.shape(n, budget))
        };
        let mut row = Shape::default();
        let mut i = 0;
        if let Iteration::Window { relation, .. } = f.iteration() {
            return input(relation);
        }
        match f.name {
            "FILTER" | "CALCULATETABLE" | "KEEPFILTERS" | "RELATEDTABLE" | "UNION" | "EXCEPT"
            | "INTERSECT" | "EVALUATEANDLOG" => return input(0),
            "TOPN" | "SAMPLE" => return input(1),
            "GENERATESERIES" | "CALENDAR" | "CALENDARAUTO" => {
                let name = if f.name == "GENERATESERIES" {
                    "Value"
                } else {
                    "Date"
                };
                row.alias(name.into(), id);
                return row;
            }
            "CROSSJOIN"
            | "GENERATE"
            | "GENERATEALL"
            | "NATURALINNERJOIN"
            | "NATURALLEFTOUTERJOIN" => {
                let per_input = budget / args.len().max(1);
                for arg in args.into_iter().flatten() {
                    let other = self.shape(arg, per_input);
                    row.open |= other.open;
                    row.open_function |= other.open_function;
                    row.model_columns |= other.model_columns;
                    row.uncertain_headers |= other.uncertain_headers;
                    if matches!(f.name, "NATURALINNERJOIN" | "NATURALLEFTOUTERJOIN") {
                        row.uncertain_headers = true;
                        for field in other.columns {
                            if row.named(&field.name, field.table.as_deref()).is_none() {
                                row.columns.push(field);
                            }
                        }
                    } else {
                        row.columns.extend(other.columns);
                    }
                }
                return row;
            }
            "VALUES" | "DISTINCT" | "ALL" | "ALLSELECTED" | "ALLNOBLANKROW" | "FILTERS" => {
                if !args.first().copied().flatten().is_some_and(|n| {
                    matches!(
                        self.kind(self.unwrapped(n)),
                        N::QualifiedName | N::BracketedName
                    )
                }) {
                    return input(0);
                }
            }
            "ADDCOLUMNS" => {
                row = input(0);
                i = 1
            }
            "SELECTCOLUMNS" | "SUMMARIZE" | "GROUPBY" | "TREATAS" => i = 1,
            "ROW" | "SUMMARIZECOLUMNS" | "DATATABLE" => {}
            _ => return Shape::unknown(),
        }
        while i < args.len() {
            let Some(n) = args[i] else {
                i += 1;
                continue;
            };
            if self.string_literal(n) {
                row.alias(self.value(n), n);
                i += 2;
                continue;
            }
            if f.name != "DATATABLE" && !(f.name == "SUMMARIZECOLUMNS" && self.summary_filter(n)) {
                self.project(&mut row, n);
            }
            i += 1;
        }
        row
    }
}
