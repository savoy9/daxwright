use super::*;
use crate::Return;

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

fn inferred_columns(t: &dax_model::Table) -> bool {
    t.columns.is_empty()
        && t.partitions
            .iter()
            .any(|p| p.kind == dax_model::PartitionKind::Calculated)
}

#[derive(Default)]
pub(super) struct Shape {
    columns: Vec<Field>,
    open: bool,
    /// Shape clauses and visual calculations cannot fall back to model measures.
    pub(super) visual_scope: bool,
    model_columns: bool,
    uncertain_headers: bool,
}

struct Field {
    name: String,
    table: Option<String>,
    target: Target,
    projected: bool,
}

impl Shape {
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
        let row = self.shape(expr, SHAPE_BUDGET);
        if row.open || row.uncertain_headers || row.columns.is_empty() || !self.visuals.is_empty() {
            return None;
        }
        row.columns
            .into_iter()
            .map(|field| {
                if field.projected
                    && let Target::QueryColumn(source) = field.target
                {
                    // Unnamed projections inherit the original spelling, not
                    // necessarily the casing used at this reference.
                    return match self.projection(source)? {
                        Target::Column { table, name } => Some(format!("{table}[{name}]")),
                        Target::QueryColumn(id) if self.string_literal(id) => {
                            let (table, name) = Shape::alias_parts(self.value(id));
                            Some(format!("{}[{name}]", table.as_deref().unwrap_or_default()))
                        }
                        _ => None,
                    };
                }
                Some(format!(
                    "{}[{}]",
                    field.table.as_deref().unwrap_or_default(),
                    field.name
                ))
            })
            .collect()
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
                if open && (table.is_none() || row.visual_scope) {
                    return Target::Unresolved;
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
            let qualifier = self.table(table).unwrap_or(if open {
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
        if let Some(target) = target {
            return self.diagnose(member, name, target, "unknown-member", None);
        }
        if open {
            return Target::Unresolved;
        }
        for t in &self.model.tables {
            if table.is_none_or(|q| same(q, &t.name)) {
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
                    visual_scope: false,
                    model_columns: true,
                    uncertain_headers: false,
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
            N::IdentifierName
            | N::QuotedName
            | N::TableConstructorExpression
            | N::VariableExpression => true,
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

    fn call_shape(&self, id: NodeId, budget: usize) -> Shape {
        let Some(f) = self.tree.callee(id).and_then(|c| self.builtin(c)) else {
            return Shape::unknown();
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
