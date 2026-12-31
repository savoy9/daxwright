//! Check bound DAX before compilation loses the origin of expressions.
use super::time;
use crate::suite::Fixtures;
use dax_contract::Semantics;
use dax_core::{NodeId, NodeKind, TokenKind};
use dax_model::Model;
use dax_semantics::{Bindings, MeasureId, SourceKind, Target, bind_model, bind_query};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Serialize)]
pub(in crate::suite) struct Check {
    refusal: Option<String>,
    pub(in crate::suite) errors: BTreeSet<String>,
}

// Follow bindings, not names. DEFINE and VAR initializers are only reachable
// through their uses; shared declarations and even invalid cycles are visited once.
pub(super) fn reachable(b: &Bindings, root: NodeId) -> impl Iterator<Item = NodeId> {
    let tree = &b.syntax;
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    std::iter::from_fn(move || {
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            match tree.nodes[id.index()].kind {
                NodeKind::DefineSection => {}
                NodeKind::VariableExpression => stack.extend(tree.return_expression(id)),
                _ => stack.extend(tree.children(id).iter().filter_map(|c| c.node())),
            }
            if let Some(
                Target::Variable(d)
                | Target::QueryTable(d)
                | Target::QueryMeasure(d)
                | Target::QueryFunction(d)
                | Target::QueryColumn(d),
            ) = b.target(id)
            {
                stack.extend(tree.declaration(*d).and_then(|d| d.initializer));
            }
            return Some(id);
        }
        None
    })
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Definition {
    Measure(MeasureId),
    Function(String),
    Table(String),
    Column(String, String),
}

#[derive(Default)]
struct Errors {
    messages: BTreeSet<String>,
    references: Vec<Definition>,
}

fn explicit_errors(b: &Bindings, text: &str) -> Errors {
    let tree = &b.syntax;
    let mut errors = Errors::default();
    let Some(root) = tree.root() else {
        return errors;
    };
    for id in reachable(b, root) {
        match b.target(id) {
            Some(Target::Builtin("ERROR"))
                if tree.nodes[id.index()].kind == NodeKind::CallExpression =>
            {
                let mut args = tree.argument_slots(id);
                if let Some(Some(arg)) = args.next()
                    && args.next().is_none()
                    && tree.nodes[arg.index()].kind == NodeKind::LiteralExpression
                    && let Some(t) = tree.children(arg).first().and_then(|c| c.token())
                    && tree.tokens[t.index()].kind == TokenKind::StringLiteralToken
                {
                    errors
                        .messages
                        .insert(tree.tokens[t.index()].value_text(text).into_owned());
                }
            }
            Some(Target::Measure(m)) => errors.references.push(Definition::Measure(m.clone())),
            Some(Target::Function(f)) => errors.references.push(Definition::Function(f.clone())),
            Some(Target::Table(t)) => errors.references.push(Definition::Table(t.clone())),
            Some(Target::Column { table, name }) => {
                errors.references.push(Definition::Table(table.clone()));
                errors
                    .references
                    .push(Definition::Column(table.clone(), name.clone()));
            }
            _ => {}
        }
    }
    errors
}

fn resolve_errors(
    b: &Bindings,
    text: &str,
    definitions: &HashMap<Definition, Errors>,
) -> BTreeSet<String> {
    let mut errors = explicit_errors(b, text);
    let mut seen = HashSet::new();
    while let Some(key) = errors.references.pop() {
        if let Some(child) = definitions.get(&key)
            && seen.insert(key)
        {
            errors.messages.extend(child.messages.iter().cloned());
            errors.references.extend_from_slice(&child.references);
        }
    }
    errors.messages
}

pub(in crate::suite) fn reachable_errors(model: &Model, text: &str) -> BTreeSet<String> {
    inspector(model, None, Semantics::Import, HashMap::new())(text).errors
}

#[test]
fn implicit_item_cannot_prove_the_selection_of_a_referenced_shift() {
    let load = dax_model::load_tmdl([(
        "model.tmdl",
        "table Dates
	column Day
		dataType: dateTime
		isKey
	measure Prior = CALCULATE(COUNTROWS(Dates), SAMEPERIODLASTYEAR(Dates[Day]))
table Choice
	calculationGroup
		calculationItem Copy = [Prior]
",
    )]);
    let data = Fixtures::parse(
        r#"{
        "tables":[{"name":"Dates","columns":[{"name":"Day","type":"dateTime"}],"rows":[]}],
        "calendars":{"Dates":{"firstYear":2023,"lastYear":2024,"columns":["day"]}}
    }"#,
        &load,
    )
    .unwrap();
    let mut check = inspector(&load.model, Some(&data), Semantics::Import, HashMap::new());
    let query = r#"EVALUATE CALCULATETABLE(ROW("v", 1), Dates[Day] <> dt"2024-03-02")"#;
    assert_eq!(check(query).refusal.as_deref(), Some(time::DISCONTIGUOUS));
}

// A reference inside a model body was bound before the query existed, so
// it still names the model measure even when DEFINE replaces that measure.
fn measure_overrides(b: &Bindings, text: &str) -> HashMap<time::Call, NodeId> {
    let tree = &b.syntax;
    tree.root()
        .into_iter()
        .flat_map(|root| tree.children(root))
        .filter_map(|c| c.node())
        .filter(|id| tree.nodes[id.index()].kind == NodeKind::DefineSection)
        .flat_map(|section| tree.declarations(section))
        .filter(|id| tree.nodes[id.index()].kind == NodeKind::MeasureDefinition)
        .filter_map(|id| {
            let decl = tree.declaration(id)?;
            let (_, member) = tree.qualified_name(decl.name.node()?)?;
            let token = tree.children(member).first()?.token()?;
            let name = tree.tokens[token.index()].value_text(text).to_lowercase();
            Some((time::Call::Measure(name), decl.initializer?))
        })
        .collect()
}

pub(super) fn inspector<'a>(
    model: &'a Model,
    fixtures: Option<&'a Fixtures>,
    semantics: Semantics,
    calendars: time::Calendars<'a>,
) -> impl FnMut(&str) -> Check + 'a {
    let filters = fixtures.map(Fixtures::calendar_filters).unwrap_or_default();
    let check_shifts = !filters.is_empty();
    let mut inspect_time = time::inspector(model, fixtures, semantics, calendars, filters);
    let mut definitions = HashMap::new();
    let mut calls = HashMap::new();
    let mut roots = time::Dependencies::default();
    for body in bind_model(model) {
        let text = body.expression.text();
        let definition = match body.kind {
            SourceKind::Measure => body.measure.clone().map(Definition::Measure),
            SourceKind::UdfBody => Some(Definition::Function(body.object.into())),
            SourceKind::CalculatedTable => body.table.map(|t| Definition::Table(t.into())),
            SourceKind::CalculatedColumn => body
                .table
                .map(|t| Definition::Column(t.into(), body.object.into())),
            _ => None,
        };
        if let Some(key) = definition {
            definitions.insert(key, explicit_errors(&body.bindings, text));
        }
        // Implicit calculations can require a refusal, but cannot authorize
        // an error in an unrelated query.
        if let Some(id) = body.measure {
            calls.insert(
                time::Call::Measure(id.name.to_lowercase()),
                inspect_time(&body.bindings, text, None),
            );
        } else if body.kind == SourceKind::UdfBody && check_shifts {
            calls.insert(
                time::Call::Function(body.object.into()),
                inspect_time(&body.bindings, text, None),
            );
        } else if matches!(
            body.kind,
            SourceKind::CalculatedTable
                | SourceKind::CalculatedColumn
                | SourceKind::CalculationItem
        ) {
            let deps = inspect_time(&body.bindings, text, None);
            roots.reason = roots
                .reason
                .or(deps.reason)
                .or_else(|| deps.shift.then(|| time::DISCONTIGUOUS.into()));
            roots
                .calls
                .extend(deps.calls.into_iter().map(|(name, _)| (name, false)));
        }
    }
    move |text| {
        let b = bind_query(model, text);
        let mut deps = inspect_time(&b, text, None);
        let overrides = check_shifts.then(|| measure_overrides(&b, text));
        let mut seen = HashSet::new();
        deps.calls.extend_from_slice(&roots.calls);
        deps.reason = deps.reason.or_else(|| roots.reason.clone());
        while let Some((name, contiguous)) = deps.calls.pop() {
            if !seen.insert((name.clone(), contiguous)) {
                continue;
            }
            let replacement = overrides
                .as_ref()
                .and_then(|m| m.get(&name))
                .map(|&root| inspect_time(&b, text, Some(root)));
            if let Some(child) = replacement.as_ref().or_else(|| calls.get(&name)) {
                deps.reason = deps.reason.or_else(|| child.reason.clone());
                if child.shift && !contiguous {
                    deps.reason = Some(time::DISCONTIGUOUS.into());
                }
                deps.calls.extend(
                    child
                        .calls
                        .iter()
                        .map(|(name, safe)| (name.clone(), contiguous && *safe)),
                );
            }
        }
        Check {
            refusal: deps.reason,
            errors: resolve_errors(&b, text, &definitions),
        }
    }
}
