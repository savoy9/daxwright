//! Debugger policy, not DAX semantics. These roles permit an attempt; the
//! caller still has to establish lineage, reachability and independent evidence.
use dax_semantics::{FilterEffect, Function, Iteration, Return};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Capture {
    Aggregate(&'static str),
    Filter,
}

#[derive(Clone, Copy)]
pub(super) enum Grouped {
    Direct,
    CheckBody,
}

#[derive(Default)]
pub(super) struct Rows {
    iterator_path: bool,
    pub table_input: bool,
    pub check_nested: bool,
    pub capture: Option<Capture>,
    pub prove_input: bool,
    pub prove_body: bool,
    pub grouped: Option<Grouped>,
    pub blank: bool,
    pub item: bool,
}

pub(super) fn rows(name: &'static str, arity: usize) -> Rows {
    // MINX and MAXX can replay the table with the variant flag intact.
    // Body capture rebuilds a two-argument call and would lose that flag.
    let pair = arity == 2;
    let aggregate = Rows {
        iterator_path: true,
        table_input: true,
        check_nested: true,
        capture: pair.then_some(Capture::Aggregate(name)),
        prove_input: true,
        prove_body: pair,
        grouped: pair.then_some(Grouped::CheckBody),
        blank: pair,
        item: pair,
    };
    match name {
        "SUMX" | "AVERAGEX" | "MAXX" => aggregate,
        "MINX" => Rows {
            iterator_path: pair || arity == 3,
            ..aggregate
        },
        // MEDIANX keeps blanks and duplicates. Reconstruct with MEDIANX
        // over the full bag; a blank median alone does not imply all blank.
        "MEDIANX" => Rows {
            iterator_path: pair,
            ..aggregate
        },
        "FILTER" => Rows {
            iterator_path: true,
            table_input: true,
            capture: pair.then_some(Capture::Filter),
            prove_input: true,
            prove_body: pair,
            ..Rows::default()
        },
        "COUNTROWS" => Rows {
            table_input: true,
            prove_input: true,
            grouped: Some(Grouped::Direct),
            ..Rows::default()
        },
        "CALCULATETABLE" => Rows {
            table_input: true,
            ..Rows::default()
        },
        _ => Rows::default(),
    }
}

pub(super) fn supports_arguments(f: &Function, count: usize) -> bool {
    use FilterEffect::*;
    match f.iteration() {
        Iteration::None => match f.filter_effect() {
            Unchanged => match f.name {
                "NAMEOF" => false,
                // Later tuple comparisons may not run if earlier columns miss.
                "CONTAINSROW" => count == 2,
                "VALUES" => true,
                _ => f.returns == Return::Scalar,
            },
            Calculate | Intersect | Remove | RemoveExcept | RemoveCrossFilters
            | ActivateRelationship | ChangeDirection | RestoreSelection | Rebind | Lookup
            | DateSet | Period => true,
            _ => false,
        },
        Iteration::Rows { .. } => rows(f.name, count).iterator_path,
        _ => false,
    }
}

pub(super) fn unchanged_scalar(f: &Function) -> bool {
    f.returns == Return::Scalar
        && f.iteration() == Iteration::None
        && f.filter_effect() == FilterEffect::Unchanged
}

#[derive(PartialEq)]
pub(super) enum BlankCheck {
    EmptyTable,
    VisibleValues,
}

#[derive(Default)]
pub(super) struct Column {
    pub track: bool,
    pub item: bool,
    pub blank: Option<BlankCheck>,
    grouped: bool,
}

pub(super) fn column(name: &str) -> Column {
    match name {
        "SUM" | "MIN" | "MAX" | "AVERAGE" => Column {
            track: true,
            item: true,
            blank: Some(BlankCheck::EmptyTable),
            grouped: true,
        },
        "SELECTEDVALUE" => Column {
            track: true,
            item: true,
            blank: Some(BlankCheck::VisibleValues),
            grouped: false,
        },
        "RELATED" => Column {
            track: true,
            ..Column::default()
        },
        "COUNT" | "COUNTBLANK" | "DISTINCTCOUNT" => Column {
            item: true,
            ..Column::default()
        },
        _ => Column::default(),
    }
}

pub(super) fn grouped_scalar(name: &str) -> bool {
    column(name).grouped || matches!(name, "COUNTROWS" | "IF" | "ISBLANK" | "BLANK" | "COALESCE")
}

pub(super) fn filter_table(name: &str, kept: bool) -> bool {
    matches!(
        name,
        "FILTER" | "VALUES" | "DISTINCT" | "SUMMARIZE" | "CALCULATETABLE"
    ) || (kept && name == "ALL")
}

// The replay can guard more branches than the independent proof can
// follow. In particular only IF has a proof for its later arguments.
pub(super) enum Guard {
    If,
    And,
    Or,
    IfError,
    Divide,
    SelectedValue,
    ContainsRow,
    Coalesce,
    Switch,
}

pub(super) fn guard(name: &str) -> Option<Guard> {
    Some(match name {
        "IF" => Guard::If,
        "AND" => Guard::And,
        "OR" => Guard::Or,
        "IFERROR" => Guard::IfError,
        "DIVIDE" => Guard::Divide,
        "SELECTEDVALUE" => Guard::SelectedValue,
        "CONTAINSROW" => Guard::ContainsRow,
        "COALESCE" => Guard::Coalesce,
        "SWITCH" => Guard::Switch,
        _ => return None,
    })
}
