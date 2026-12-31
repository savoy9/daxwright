use crate::{Candidate, Request};
use dax_core::{NodeKind, quote_bracketed_name, quote_table_name};
use dax_live::{Edits, LiveModel};
use dax_model::{CrossFiltering, DataType, Model};
use dax_semantics::{
    FilterEffect, ImplicitContext, Iteration, SourceKind, Target, Volatility, bind,
    bind_expression, bind_query, lookup,
};
use std::collections::{BTreeSet, HashSet};

pub(crate) struct Plan<'a> {
    pub edits: Edits<'a>,
    pub subjects: Vec<(String, String)>,
    pub columns: Vec<String>,
    pub skipped: Vec<String>,
    pub cautions: BTreeSet<String>,
}

pub(crate) fn qualified(table: &str, name: &str) -> String {
    format!("{}{}", quote_table_name(table), quote_bracketed_name(name))
}

pub(crate) fn reference(model: &Model, text: &str) -> Result<Target, String> {
    let b = bind_expression(model, text);
    let target = b.syntax.references(text).find_map(|r| {
        let at = b.syntax.trimmed_span(r.node);
        (text[at.start as usize..at.end() as usize] == *text.trim())
            .then(|| b.target(r.node))
            .flatten()
    });
    target
        .filter(|_| b.syntax.diagnostics.is_empty())
        .cloned()
        .ok_or_else(|| format!("Expected one model reference: {text}"))
}

#[derive(Default)]
struct Dependencies {
    tables: HashSet<String>,
    columns: HashSet<String>,
    cautions: BTreeSet<String>,
}

pub(crate) fn stable_query(model: &Model, text: &str) -> Result<(), String> {
    Dependencies::default().inspect(model, &[(text, SourceKind::Query)], None, |_, _| {})
}

pub(crate) fn visit_expressions(
    model: &Model,
    expressions: [&str; 2],
    visit: impl FnMut(&dax_semantics::Bindings, &str),
) -> Result<(), String> {
    Dependencies::default().inspect(
        model,
        &expressions.map(|s| (s, SourceKind::Expression)),
        None,
        visit,
    )
}

impl Dependencies {
    fn inspect(
        &mut self,
        model: &Model,
        roots: &[(&str, SourceKind)],
        excluded: Option<&Edits<'_>>,
        mut visit: impl FnMut(&dax_semantics::Bindings, &str),
    ) -> Result<(), String> {
        let mut pending: Vec<_> = roots
            .iter()
            .map(|&(text, kind)| (text, kind, None))
            .collect();
        let mut seen = HashSet::new();
        while let Some((text, kind, home)) = pending.pop() {
            let b = bind(model, text, kind, home);
            if !b.syntax.diagnostics.is_empty() {
                return Err("Cannot establish dependencies after DAX syntax recovery.".into());
            }
            visit(&b, text);
            for r in b.syntax.references(text) {
                match b.target(r.node) {
                    Some(target) if excluded.is_some_and(|edits| edits.overrides(target)) => {
                        return Err(format!(
                            "Comparison filters and custom queries must not depend on edited definitions such as '{}'.",
                            r.name
                        ));
                    }
                    Some(Target::Table(t)) => {
                        self.tables.insert(t.clone());
                    }
                    Some(Target::Column { table, name }) => {
                        self.tables.insert(table.clone());
                        self.columns.insert(qualified(table, name));
                    }
                    Some(Target::Measure(id)) => {
                        if !seen.insert((Some(id.table.clone()), id.name.clone())) {
                            continue;
                        }
                        let table = model
                            .tables
                            .iter()
                            .find(|t| t.name == id.table)
                            .ok_or("Missing measure table.")?;
                        let body = table
                            .measures
                            .iter()
                            .find(|m| m.name == id.name)
                            .and_then(|m| m.expression.as_ref())
                            .ok_or("Missing measure expression.")?;
                        pending.push((body.text(), SourceKind::Measure, Some(table.name.as_str())));
                    }
                    Some(Target::Function(name)) => {
                        if !seen.insert((None, name.clone())) {
                            continue;
                        }
                        let body = model
                            .functions
                            .iter()
                            .find(|f| f.name == *name)
                            .and_then(|f| f.expression.as_ref())
                            .ok_or("Missing function expression.")?;
                        pending.push((body.text(), SourceKind::UdfBody, None));
                    }
                    Some(Target::Builtin(name)) => {
                        let f = lookup(name).expect("bound built-in must be in the catalog");
                        if f.implicit_context() == ImplicitContext::SelectedMeasure
                            || f.volatility() == Volatility::Volatile
                        {
                            return Err(format!(
                                "Cannot compare volatile or selection-sensitive function {name}."
                            ));
                        }
                        if f.filter_effect() == FilterEffect::RestoreSelection
                            || matches!(f.iteration(), Iteration::Window { .. })
                        {
                            self.cautions.insert(format!("{name} depends on the query shape. Only the exact replays were compared."));
                        } else if f.implicit_context() == ImplicitContext::Session {
                            self.cautions
                                .insert(format!("{name} depends on the session."));
                        } else if f.volatility() == Volatility::Unknown {
                            self.cautions
                                .insert(format!("Unverified volatility of {name}."));
                        }
                    }
                    None
                    | Some(
                        Target::Unresolved
                        | Target::Unknown
                        | Target::Ambiguous
                        | Target::KpiGoal(_)
                        | Target::KpiStatus(_)
                        | Target::KpiTrend(_),
                    ) => {
                        self.cautions
                            .insert("Incomplete binding could hide volatile dependencies.".into());
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn choose(&self, model: &Model) -> Vec<String> {
        let mut reachable = self.tables.clone();
        loop {
            let before = reachable.len();
            for rel in model.relationships.iter().filter(|r| r.is_active) {
                if let (Some(from), Some(to)) = (&rel.from, &rel.to) {
                    if reachable.contains(&from.table) {
                        reachable.insert(to.table.clone());
                    }
                    if rel.cross_filtering == CrossFiltering::BothDirections
                        && reachable.contains(&to.table)
                    {
                        reachable.insert(from.table.clone());
                    }
                }
            }
            if before == reachable.len() {
                break;
            }
        }
        let mut ranked = Vec::new();
        for t in &model.tables {
            if t.is_private
                || t.is_hidden
                || (!reachable.is_empty() && !reachable.contains(&t.name))
            {
                continue;
            }
            for c in &t.columns {
                if c.is_hidden || matches!(c.data_type, Some(DataType::Binary | DataType::Variant))
                {
                    continue;
                }
                let name = qualified(&t.name, &c.name);
                let categorical = matches!(
                    c.data_type,
                    Some(DataType::String | DataType::Boolean | DataType::DateTime)
                );
                ranked.push((
                    c.is_key,
                    !categorical,
                    !self.columns.contains(&name),
                    self.tables.contains(&t.name),
                    name,
                ));
            }
        }
        ranked.sort();
        ranked.into_iter().map(|(_, _, _, _, name)| name).collect()
    }
}

pub(crate) fn plan<'a>(live: &LiveModel, request: &Request<'a>) -> Result<Plan<'a>, String> {
    checked_contexts(live, request, false)
}

pub(crate) fn checked_contexts<'a>(
    live: &LiveModel,
    request: &Request<'a>,
    subject_only: bool,
) -> Result<Plan<'a>, String> {
    if live
        .model
        .tables
        .iter()
        .any(|t| t.calculation_group.is_some())
    {
        return Err("Cannot exclude calculation items that change the selected measure.".into());
    }
    contexts(live, request, subject_only)
}

/// The debugger checks active items during replay and traces only the requested
/// subject. Edits still include the full closure of dependent definitions.
pub fn debug_pair(live: &LiveModel, request: &Request<'_>) -> Result<[String; 2], String> {
    if request.columns.len() > 4 {
        return Err("Supply at most four columns per comparison.".into());
    }
    let plan = contexts(live, request, true)?;
    let (left, right) = &plan.subjects[0];
    Ok([left, right].map(|s| generate(&plan.columns, &request.filters, s, false).0))
}

fn contexts<'a>(
    live: &LiveModel,
    request: &Request<'a>,
    subject_only: bool,
) -> Result<Plan<'a>, String> {
    if live.visible_only() {
        return Err("Choosing comparison contexts requires measure expressions and relationship definitions. Check Write permission.".into());
    }
    let model = &live.model;
    let mut deps = Dependencies::default();
    if let Some(note) = dax_live::availability_note(&live.unavailable) {
        deps.cautions.insert(note);
    }
    let mut skipped = vec!["No blank combinations or groups wider than two columns.".into()];
    let (edits, subjects, other) = match request.candidate {
        Candidate::Expression(right) => (
            Edits::default(),
            vec![(request.left.to_owned(), right.to_owned())],
            model,
        ),
        Candidate::Edits(folder) => {
            let edits = Edits::between(live, folder)?;
            let Ok(Target::Measure(id)) = reference(model, request.left) else {
                return Err("With edits, left must be one deployed measure reference such as [Measure], not an expression. To compare expressions, supply right instead of edits.".into());
            };
            let first = qualified(&id.table, &id.name);
            let mut subjects = Vec::new();
            for (table, name) in edits.measures() {
                let measure = qualified(table, name);
                if model
                    .tables
                    .iter()
                    .any(|t| t.name == table && t.measures.iter().any(|m| m.name == name))
                {
                    subjects.push((measure.clone(), measure));
                } else {
                    skipped.push(format!("{measure}: no deployed counterpart."));
                }
            }
            if !subjects.iter().any(|(s, _)| s == &first) {
                return Err("The requested measure is not affected by these edits.".into());
            }
            subjects.sort_by_key(|(s, _)| (s != &first, s.clone()));
            if subject_only {
                subjects.truncate(1);
            }
            (edits, subjects, &folder.model)
        }
    };
    for (side, right) in [(model, false), (other, true)] {
        let roots: Vec<_> = subjects
            .iter()
            .map(|(a, b)| {
                (
                    if right { b.as_str() } else { a.as_str() },
                    SourceKind::Expression,
                )
            })
            .collect();
        deps.inspect(side, &roots, None, |_, _| {})?;
        let mut context: Vec<_> = request
            .filters
            .iter()
            .map(|&s| (s, SourceKind::Expression))
            .collect();
        let custom;
        if let Some(template) = request.query {
            custom = substitute(template, "1")?;
            context.push((&custom, SourceKind::Query));
        }
        deps.inspect(side, &context, Some(&edits), |_, _| {})?;
    }
    let columns = if request.columns.is_empty() {
        let mut found = deps.choose(model);
        if found.len() > 3 {
            skipped.push(format!("{} lower-ranked columns omitted.", found.len() - 3));
            let omitted: Vec<_> = found[3..]
                .iter()
                .filter(|c| deps.columns.contains(*c))
                .take(3)
                .map(String::as_str)
                .collect();
            if !omitted.is_empty() {
                skipped.push(format!(
                    "Not grouped: {}. Use --column to override.",
                    omitted.join(", ")
                ));
            }
            found.truncate(3);
        }
        found
    } else {
        let mut columns = Vec::new();
        for input in &request.columns {
            let Ok(Target::Column { table, name }) = reference(model, input) else {
                return Err("Supply model columns as Table[Column] references.".into());
            };
            let name = qualified(&table, &name);
            if columns.contains(&name) {
                return Err("Remove duplicate references from columns.".into());
            }
            columns.push(name);
        }
        columns
    };
    if columns.is_empty() {
        deps.cautions
            .insert("No eligible columns for blanks or single values. Supply --column.".into());
    }
    if columns.len() < 2 {
        skipped.push("No column pairs available.".into());
    }
    Ok(Plan {
        edits,
        subjects,
        columns,
        skipped,
        cautions: deps.cautions,
    })
}

pub fn substitute(template: &str, expression: &str) -> Result<String, String> {
    let b = bind_query(&Model::default(), template);
    let tree = &b.syntax;
    let markers: Vec<_> = tree
        .references(template)
        .map(|r| tree.trimmed_span(r.node))
        .filter(|s| &template[s.start as usize..s.end() as usize] == "[__equiv]")
        .collect();
    if markers.len() != 1
        || !tree.diagnostics.is_empty()
        || tree.root().is_some_and(|root| {
            tree.children(root)
                .iter()
                .filter_map(|c| c.node())
                .filter(|id| tree.nodes[id.index()].kind == NodeKind::DefineSection)
                .flat_map(|section| tree.declarations(section))
                .any(|id| tree.nodes[id.index()].kind != NodeKind::QueryVariableDefinition)
        })
        || tree
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::EvaluateStatement)
            .count()
            != 1
    {
        return Err(r#"Supply a query like EVALUATE ROW("value", [__equiv]): one EVALUATE, one [__equiv] reference and a [value] output. Only DEFINE VAR declarations are supported."#.into());
    }
    let mut query = template.to_owned();
    query.replace_range(
        markers[0].start as usize..markers[0].end() as usize,
        &format!("(\n{expression}\n)"),
    );
    Ok(query)
}

pub(crate) fn generate(
    columns: &[String],
    filters: &[&str],
    expression: &str,
    count_values: bool,
) -> (String, Vec<String>) {
    let (contexts, dax): (Vec<_>, String) = statements(columns, filters, expression, count_values)
        .into_iter()
        .unzip();
    (dax, contexts)
}

/// Fixture runners accept one EVALUATE at a time. Keep the exact same contexts.
pub(crate) fn statements(
    columns: &[String],
    filters: &[&str],
    expression: &str,
    count_values: bool,
) -> Vec<(String, String)> {
    let mut statements = Vec::new();
    let mut emit = |label: String, mut table: String, order: &str| {
        if !filters.is_empty() {
            let args = filters
                .iter()
                .map(|f| format!("KEEPFILTERS(\n{f}\n)"))
                .collect::<Vec<_>>()
                .join(", ");
            table = format!("CALCULATETABLE({table}, {args})");
        }
        statements.push((label, format!("EVALUATE {table}{order}\n")));
    };
    let row = format!("ROW(\"value\",\n{expression}\n");
    // Count in the filtered total, before TOPN or the explicit blank filters.
    let mut total = row.clone();
    if count_values {
        for (i, column) in columns.iter().enumerate() {
            total.push_str(&format!(", \"__n{i}\", DISTINCTCOUNTNOBLANK({column})"));
        }
    }
    emit("total".into(), format!("{total})"), "");
    let row = format!("{row})");
    for c in columns {
        emit(
            format!("blank {c}"),
            format!("CALCULATETABLE({row}, KEEPFILTERS(TREATAS({{BLANK()}}, {c})))"),
            "",
        );
    }
    let mut group = |keys: &[&str]| {
        let top = keys
            .iter()
            .map(|c| format!("TOPN(3, FILTER(VALUES({c}), NOT ISBLANK({c})), {c}, ASC)"))
            .collect::<Vec<_>>()
            .join(", ");
        let names = keys.join(", ");
        // Keep the row even if this side is blank. Do not rebuild a cell from its key.
        emit(
            names.clone(),
            format!("SUMMARIZECOLUMNS({names}, {top}, \"__keep\", 1, \"value\",\n{expression}\n)"),
            &format!(" ORDER BY {names}"),
        );
    };
    for c in columns {
        group(&[c]);
    }
    for (i, c) in columns.iter().enumerate() {
        for d in &columns[i + 1..] {
            group(&[c, d]);
        }
    }
    statements
}
