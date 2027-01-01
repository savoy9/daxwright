use crate::{
    Bindings, BoundExpression, External, Function, ImplicitContext, Iteration, Kind, MeasureId,
    NodeId, SourceKind, Target, bind, bind_model, lookup,
};
use dax_contract::{
    CheckCoverage, CommandResult, Diagnostic, Fix, Outcome, Severity, Source, SourceSpan,
};
use dax_core::{DiagCode, Document, NodeKind as N, TextSpan};
use dax_editor::{Decision, Editor};
use dax_model::{Load, Model};
use std::collections::{HashMap, HashSet};

mod functions;
mod relations;

pub(crate) fn parser_limit(d: &dax_core::Diagnostic) -> bool {
    matches!(
        d.code,
        DiagCode::MaximumNestingDepthExceeded
            | DiagCode::ElementCountExceeded
            | DiagCode::CandidateLengthExceeded
    )
}

pub enum Input<'a> {
    Model,
    Query(&'a str),
    Expression(&'a str),
}

fn severity(level: dax_model::Severity) -> Severity {
    match level {
        dax_model::Severity::Warning => Severity::Warning,
        dax_model::Severity::Error => Severity::Error,
    }
}

pub fn file_span(at: &dax_model::Source) -> SourceSpan {
    SourceSpan {
        source: Source::Tmdl {
            path: at.file.to_string(),
        },
        start: at.bytes.start.try_into().expect("file must fit in u32"),
        end: at.bytes.end.try_into().expect("file must fit in u32"),
    }
}

pub fn load_diagnostics(load: &Load) -> Vec<Diagnostic> {
    load.diagnostics
        .iter()
        .map(|d| Diagnostic {
            code: d.code.into(),
            severity: severity(d.severity),
            span: file_span(&d.source),
            message: d.message.clone(),
            location: None,
            fix: None,
        })
        .collect()
}

/// Check a model load or just the supplied DAX against it. A partial load
/// cannot establish that a declaration is missing.
pub fn check(load: &Load, input: Input<'_>) -> CommandResult {
    check_with_visibility(load, input, false)
}

/// A name absent from the caller's projection may be hidden by permissions.
pub fn check_with_visibility(load: &Load, input: Input<'_>, visible_only: bool) -> CommandResult {
    check_with_coverage(
        load,
        input,
        if visible_only {
            Coverage::Visible
        } else {
            Coverage::Full
        },
    )
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Coverage {
    #[default]
    Full,
    /// A complete model, with unknown built-ins treated as errors too.
    Strict,
    /// Other definitions are visible but the engine cannot list model functions.
    NoFunctions,
    Visible,
    /// Require names that a saved schema can represent, not full definitions.
    StrictSchema,
}

impl Coverage {
    pub fn model(strict: bool) -> Self {
        if strict { Self::Strict } else { Self::Full }
    }
}

pub fn check_with_coverage(load: &Load, input: Input<'_>, coverage: Coverage) -> CommandResult {
    check_bodies(load, input, coverage, || bind_model(&load.model))
}

pub fn check_bound<'a>(
    load: &Load,
    bodies: &'a [BoundExpression<'a, &'a Bindings>],
) -> CommandResult {
    check_bodies(load, Input::Model, Coverage::Full, || {
        bodies.iter().cloned()
    })
}

fn check_bodies<
    'a,
    B: std::borrow::Borrow<Bindings> + 'a,
    I: Iterator<Item = BoundExpression<'a, B>>,
>(
    load: &Load,
    input: Input<'_>,
    coverage: Coverage,
    bodies: impl FnOnce() -> I,
) -> CommandResult {
    let partial = load.model.partial_reason();
    let coverage = if partial.is_some() {
        Coverage::Visible
    } else {
        coverage
    };
    let mut report = Report {
        diagnostics: load_diagnostics(load),
        coverage,
        ..Default::default()
    };
    if !load.has_errors() {
        match input {
            Input::Model => {
                for body in bodies() {
                    report.body(
                        &load.model,
                        body.bindings.borrow(),
                        body.expression.text(),
                        Some(&body),
                        body.kind,
                    );
                }
                report.cycles();
            }
            Input::Query(text) | Input::Expression(text) => {
                let kind = if matches!(input, Input::Query(_)) {
                    SourceKind::Query
                } else {
                    SourceKind::Expression
                };
                let b = bind(&load.model, text, kind, None);
                report.body::<Bindings>(&load.model, &b, text, None, kind);
                report.cycles();
                if kind == SourceKind::Query {
                    crate::locate_query(&b.syntax, text, &mut report.diagnostics);
                }
            }
        }
    } else {
        match input {
            Input::Model => {
                for body in crate::model_expressions(&load.model) {
                    report.count(body.kind, true, BodyCoverage::Skipped);
                }
            }
            Input::Query(_) => report.count(SourceKind::Query, false, BodyCoverage::Skipped),
            Input::Expression(_) => {
                report.count(SourceKind::Expression, false, BodyCoverage::Skipped)
            }
        }
    }
    crate::locate_model(&load.model, &mut report.diagnostics);
    let outcome = if load.has_errors() {
        Outcome::Refused {
            engine: None,
            reason: "Cannot check DAX against an incomplete model.".into(),
        }
    } else if report
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        Outcome::Refused {
            engine: None,
            reason: partial.map_or_else(
                || "DAX check found errors.".into(),
                |reason| format!("DAX check found errors. {reason}"),
            ),
        }
    } else if let Some(reason) = partial {
        Outcome::Degraded {
            engine: None,
            reason: reason.into(),
        }
    } else if report.incomplete {
        Outcome::Degraded {
            engine: None,
            reason: "Parser limitation: skipped semantic checks for affected DAX.".into(),
        }
    } else if coverage == Coverage::StrictSchema && report.assistance_truncated {
        Outcome::Refused {
            engine: None,
            reason: "Cannot pass a strict check with truncated diagnostics.".into(),
        }
    } else if coverage == Coverage::StrictSchema && report.missing {
        Outcome::Degraded {
            engine: None,
            reason: "One or more names could not be verified against the saved schema.".into(),
        }
    } else if report.counts.external_references > 0 {
        Outcome::Degraded {
            engine: None,
            reason: "Deploy-time names were accepted without definitions. Run check --strict on the generated model.".into(),
        }
    } else if coverage == Coverage::Visible {
        Outcome::Degraded {
            engine: None,
            reason: "Checked against visible names only.".into(),
        }
    } else {
        Outcome::Ok { engine: None }
    };
    CommandResult {
        outcome,
        diagnostics: report.diagnostics,
        truncated: report.assistance_truncated,
        coverage: Some(report.counts),
        objects: None,
        tests: None,
    }
}

/// Check an already bound query without reparsing it or losing its references.
pub(crate) fn query_error(model: &Model, bindings: &Bindings, text: &str) -> Option<Diagnostic> {
    let mut report = Report::default();
    report.body::<Bindings>(model, bindings, text, None, SourceKind::Query);
    report.cycles();
    report
        .diagnostics
        .into_iter()
        .find(|d| d.severity == Severity::Error)
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Measure {
    Model(MeasureId),
    Query(NodeId),
}

#[derive(Default)]
struct Report {
    diagnostics: Vec<Diagnostic>,
    coverage: Coverage,
    counts: CheckCoverage,
    signatures: functions::Signatures,
    missing: bool,
    incomplete: bool,
    assistance_truncated: bool,
    edges: HashMap<Measure, Vec<(Measure, SourceSpan)>>,
    order: Vec<Measure>,
}

enum BodyCoverage {
    Checked,
    Partial,
    Skipped,
}

impl Report {
    fn count(&mut self, kind: SourceKind, model_body: bool, coverage: BodyCoverage) {
        use SourceKind::*;
        let key = match kind {
            Measure => "measures",
            UdfBody => "functions",
            CalculatedColumn => "columns",
            CalculatedTable => "calculatedTables",
            CalculationItem => "calculationItems",
            RowLevelSecurity => "roles",
            FormatStringExpression => "formatStrings",
            DetailRows => "detailRows",
            DataCoverage => "dataCoverage",
            Expression if model_body => "kpis",
            Query => "queries",
            Expression | VisualCalculation | FormulaDefinition => "expressions",
        };
        let counts = match coverage {
            BodyCoverage::Skipped => &mut self.counts.skipped,
            BodyCoverage::Partial => &mut self.counts.partial,
            BodyCoverage::Checked => &mut self.counts.checked,
        };
        *counts.entry(key.into()).or_default() += 1;
    }

    fn body<B>(
        &mut self,
        model: &Model,
        b: &Bindings,
        text: &str,
        body: Option<&BoundExpression<'_, B>>,
        kind: SourceKind,
    ) {
        let owner = body.and_then(|b| b.measure.as_ref());
        let tree = &b.syntax;
        let span = |s: TextSpan| {
            let bytes = s.start as usize..s.end() as usize;
            if let Some(at) = body.and_then(|b| b.expression.file_span(bytes)) {
                return file_span(&at);
            }
            SourceSpan {
                source: body.map_or(Source::Dax, |b| Source::Model {
                    table: b.table.map(Into::into),
                    object: b.object.into(),
                    property: b.property.into(),
                }),
                start: s.start,
                end: s.end(),
            }
        };
        if !tree.diagnostics.is_empty() {
            self.count(kind, body.is_some(), BodyCoverage::Skipped);
            self.syntax(text, kind, &tree.diagnostics, span);
            return;
        }
        self.count(
            kind,
            body.is_some(),
            if b.external.is_empty() {
                BodyCoverage::Checked
            } else {
                BodyCoverage::Partial
            },
        );
        self.counts.external_references += b.external.len();
        self.diagnostics
            .extend(b.external.iter().map(|r| r.diagnostic(text, span(r.span))));
        for d in &b.diagnostics {
            let function = d.code == "unknown-function";
            let hidden = matches!(self.coverage, Coverage::Visible | Coverage::StrictSchema)
                && !d.query_local
                && matches!(
                    d.code,
                    "unknown-member" | "unknown-table" | "unknown-name" | "unknown-function"
                );
            let skipped = d
                .outside_schema
                .filter(|_| hidden && self.coverage == Coverage::StrictSchema);
            let unavailable = function && self.coverage == Coverage::NoFunctions;
            self.missing |= hidden && skipped.is_none();
            self.diagnostics.push(Diagnostic {
                code: d.code.into(),
                location: None,
                severity: if skipped.is_some() || unavailable {
                    Severity::Info
                } else if hidden {
                    Severity::Warning
                } else if d.model_function || (function && self.coverage == Coverage::Strict) {
                    Severity::Error
                } else {
                    severity(d.severity)
                },
                span: span(TextSpan {
                    start: d.span.start as u32,
                    length: d.span.len() as u32,
                }),
                message: if let Some(kind) = skipped {
                    format!("Not checked: {kind} outside the saved schema.")
                } else if unavailable || (hidden && function) {
                    "Not checked: model functions are hidden or unavailable.".into()
                } else if hidden {
                    "Cannot verify this name. It may be hidden or absent from the visible schema."
                        .into()
                } else {
                    d.message.clone()
                },
                fix: None,
            });
        }

        // Only scalar uses in a definitely rowless context need a diagnostic.
        // A reference argument, possible iterator or filter is not such a use.
        let mut skip_rows = HashSet::new();
        let mut skip_edges = HashSet::new();
        if kind == SourceKind::Expression
            && body.is_none()
            && let Some(expr) = tree.root().and_then(|r| tree.children(r).first()?.node())
        {
            self.check_relations(model, b, text, expr, &span);
        }
        for (i, node) in tree.nodes.iter().enumerate() {
            if node.kind == N::EvaluateStatement {
                let statement = NodeId::new(i as u32).unwrap();
                let mut expr = tree.expression(statement);
                if let Some(id) = expr {
                    self.check_relations(model, b, text, id, &span);
                }
                while let Some(id) = expr {
                    if is_measure(b.target(id)) {
                        self.error(
                            "evaluate-table",
                            span(tree.trimmed_span(id)),
                            "EVALUATE needs a table. Wrap the measure in { } for a single value."
                                .into(),
                        );
                    }
                    expr = match tree.nodes[id.index()].kind {
                        N::ParenthesizedExpression => tree.expression(id),
                        N::VariableExpression => tree.return_expression(id),
                        _ => None,
                    };
                }
            }
            if node.kind != N::CallExpression {
                continue;
            }
            let call = NodeId::new(i as u32).unwrap();
            let Some(Target::Builtin(name)) = b.target(call) else {
                if let Some(diagnostic) =
                    self.signatures
                        .check(model, b, call, text, &mut skip_edges, || {
                            span(tree.trimmed_span(call))
                        })
                {
                    self.diagnostics.push(diagnostic);
                }
                skip_rows.insert(call);
                continue;
            };
            let f = lookup(name).unwrap();
            let count = tree.argument_slots(call).count();
            if let Some(message) = bad_count(f, count) {
                self.error("argument-count", span(tree.trimmed_span(call)), message);
                skip_rows.insert(call);
                continue;
            }
            for (i, arg) in tree.argument_slots(call).enumerate() {
                let Some(arg) = arg else { continue };
                let role = crate::bind::formal(f, i, count).map(|j| f.arguments[j].kind);
                let check_rows = match f.iteration() {
                    Iteration::None => role == Some(Kind::Scalar),
                    // A table expression is evaluated before the iterator
                    // supplies a row. A bare column here is a shape error.
                    Iteration::Rows { table, .. } if i == table => {
                        role == Some(Kind::Table)
                            && !matches!(
                                b.target(arg),
                                Some(Target::Column { .. } | Target::QueryColumn(_))
                            )
                    }
                    _ => false,
                };
                if !check_rows {
                    skip_rows.insert(arg);
                }
                if matches!(role, Some(Kind::Reference | Kind::Measure)) {
                    skip_edges.insert(arg);
                }
                if i > 0
                    && matches!(f.name, "CALCULATE" | "CALCULATETABLE")
                    && let Some(id) = filter_measure(b, arg)
                {
                    self.error(
                        "measure-filter",
                        span(tree.trimmed_span(id)),
                        format!("A Boolean filter in {} cannot use a measure directly. Use FILTER or calculate the value in a variable first.", f.name),
                    );
                }
                if let Some(expected) = wrong_type(b, f, i, arg, role) {
                    self.error(
                        "argument-type",
                        span(tree.trimmed_span(arg)),
                        format!("{} expects {expected} at argument {}.", f.name, i + 1),
                    );
                }
            }
        }
        for r in tree.references(text) {
            let id = r.node;
            let ancestors = || tree.ancestors_and_self(id);
            let rowless = || {
                matches!(
                    kind,
                    SourceKind::Expression
                        | SourceKind::Measure
                        | SourceKind::FormatStringExpression
                        | SourceKind::CalculationItem
                        | SourceKind::Query
                        | SourceKind::CalculatedTable
                ) && !ancestors().any(|a| {
                    skip_rows.contains(&a)
                        || matches!(
                            tree.nodes[a.index()].kind,
                            N::ColumnDefinition
                                | N::VariationExpression
                                | N::OrderByClause
                                | N::LambdaExpression
                                | N::VisualShapeClause
                        )
                })
            };
            let target = match b.target(id) {
                Some(Target::Builtin(name))
                    if lookup(name)
                        .is_some_and(|f| f.implicit_context() == ImplicitContext::OuterRow) =>
                {
                    if rowless() {
                        let call = tree.nodes[id.index()].parent.unwrap();
                        self.error(
                            "no-row-context",
                            span(tree.trimmed_span(call)),
                            format!("{name} needs an outer row context."),
                        );
                    }
                    continue;
                }
                Some(Target::Column { .. } | Target::QueryColumn(_)) => {
                    if rowless() {
                        let column = match b.target(id) {
                            Some(Target::Column { table, name }) => format!("'{table}'[{name}]"),
                            _ => tree.trimmed_span(id).text(text).to_owned(),
                        };
                        self.error(
                            "no-row-context",
                            span(tree.trimmed_span(id)),
                            format!("{column} needs a current row or an aggregation."),
                        );
                    }
                    continue;
                }
                Some(Target::Measure(m)) => Measure::Model(m.clone()),
                Some(Target::QueryMeasure(m)) => Measure::Query(*m),
                _ => continue,
            };
            let from = if let Some(m) = owner {
                Measure::Model(m.clone())
            } else if let Some(m) =
                ancestors().find(|a| tree.nodes[a.index()].kind == N::MeasureDefinition)
            {
                if tree.declaration(m).unwrap().name.node() == Some(id) {
                    continue;
                }
                Measure::Query(m)
            } else {
                continue;
            };
            if ancestors().any(|a| skip_edges.contains(&a)) {
                continue;
            }
            let edges = self.edges.entry(from.clone()).or_default();
            if edges.is_empty() {
                self.order.push(from);
            }
            edges.push((target, span(tree.trimmed_span(id))));
        }
    }

    fn syntax(
        &mut self,
        text: &str,
        kind: SourceKind,
        raw: &[dax_core::Diagnostic],
        span: impl Fn(TextSpan) -> SourceSpan,
    ) {
        // Explanations parse a prefix and verifying a correction can reparse
        // the entire body. Bound both by raw ordinal, before grouping.
        const MAX_ASSISTED: usize = 32;
        let limited = raw.iter().any(parser_limit);
        self.incomplete |= limited;
        self.assistance_truncated |= !limited && raw.len() > MAX_ASSISTED;
        // Only reparse damaged bodies for the editor, never an incomplete tree.
        let mut assistance = (!limited).then(|| {
            let doc = Document::parse(text.into(), bind::parse_options(kind))
                .expect("same source and options as the binding parse");
            (Editor::new(&doc), doc)
        });
        let mut grouped = HashSet::new();
        let mut rows = Vec::with_capacity(raw.len());
        for (i, d) in raw.iter().enumerate() {
            let mut at = d.span;
            let message;
            let mut fix = None;
            if i < MAX_ASSISTED
                && let Some((editor, doc)) = &mut assistance
            {
                let explanation = editor.explain(doc, i, true).expect("current diagnostic");
                grouped.extend(
                    explanation
                        .grouped
                        .into_iter()
                        .filter(|&j| j < MAX_ASSISTED),
                );
                at = explanation.observed;
                let hint = explanation.hint;
                message = match d.code {
                    DiagCode::CloseParenExpected | DiagCode::CloseBraceExpected => {
                        format!("{} {hint}", d.code.default_message())
                    }
                    _ => hint.into(),
                };
                if let Ok(Decision::Proposed(proposal)) = editor.correction(doc, i)
                    && let [change] = proposal.changes()
                    && change.span.length == 0
                {
                    // The observed text need not be the gap where the edit belongs.
                    at = change.span;
                    fix = Some(Fix {
                        replacement: change.replacement.clone(),
                    });
                }
            } else {
                message = d.code.default_message().into();
            }
            rows.push(Diagnostic {
                code: d.code.as_str().into(),
                severity: if !parser_limit(d) && d.severity == dax_core::Severity::Error {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                span: span(at),
                location: None,
                message,
                fix,
            });
        }
        // A recovery diagnostic can precede its cause in source order.
        self.diagnostics.extend(
            rows.into_iter()
                .enumerate()
                .filter_map(|(i, row)| (!grouped.contains(&i)).then_some(row)),
        );
    }

    fn error(&mut self, code: &str, span: SourceSpan, message: String) {
        self.diagnostics.push(Diagnostic {
            code: code.into(),
            severity: Severity::Error,
            span,
            location: None,
            message,
            fix: None,
        });
    }

    // Iterative DFS: a long dependency chain must not consume the native stack.
    fn cycles(&mut self) {
        let mut seen = HashSet::new();
        let mut active = HashSet::new();
        for start in &self.order {
            if !seen.insert(start) {
                continue;
            }
            active.insert(start);
            let mut stack = vec![(start, self.edges[start].iter(), None::<&SourceSpan>)];
            while let Some((node, edges, _)) = stack.last_mut() {
                let Some((next, span)) = edges.next() else {
                    active.remove(*node);
                    stack.pop();
                    continue;
                };
                if active.contains(next) {
                    // A hand-written edge can close a cycle introduced by a
                    // variant. Prefer the generated edge within that cycle.
                    let span = std::iter::once(span)
                        .chain(
                            stack
                                .iter()
                                .rev()
                                .take_while(|(m, _, _)| *m != next)
                                .filter_map(|(_, _, incoming)| *incoming),
                        )
                        .find(|s| matches!(s.source, Source::Model { .. }))
                        .unwrap_or(span);
                    self.diagnostics.push(Diagnostic {
                        code: "circular-measure".into(),
                        severity: Severity::Error,
                        span: span.clone(),
                        location: None,
                        message: "This reference closes a circular measure dependency.".into(),
                        fix: None,
                    });
                } else if seen.insert(next)
                    && let Some(outgoing) = self.edges.get(next)
                {
                    active.insert(next);
                    stack.push((next, outgoing.iter(), Some(span)));
                }
            }
        }
    }
}

fn is_measure(target: Option<&Target>) -> bool {
    matches!(
        target,
        Some(Target::Measure(_) | Target::QueryMeasure(_) | Target::External(External::Measure(_)))
    )
}

// Follow only direct operands. Other calls may introduce a row context
// (FILTER), take a reference (NAMEOF), or supply a table rather than a predicate.
fn filter_measure(b: &Bindings, arg: NodeId) -> Option<NodeId> {
    let tree = &b.syntax;
    let mut pending = vec![arg];
    while let Some(id) = pending.pop() {
        match b.target(id) {
            target if is_measure(target) => return Some(id),
            Some(Target::Builtin("KEEPFILTERS")) => {
                pending.extend(tree.argument_slots(id).flatten())
            }
            _ if matches!(
                tree.nodes[id.index()].kind,
                N::ParenthesizedExpression
                    | N::BinaryExpression
                    | N::PrefixUnaryExpression
                    | N::MembershipExpression
            ) =>
            {
                pending.extend(tree.children(id).iter().rev().filter_map(|c| c.node()))
            }
            _ => {}
        }
    }
    None
}

fn bad_count(f: &Function, count: usize) -> Option<String> {
    let min = f.min_args();
    let expected = if count < min {
        format!("at least {min} arguments")
    } else if let Some(max) = f.max_args()
        && count > max
    {
        format!("at most {max} arguments")
    } else if (f.name == "ROW" && !count.is_multiple_of(2))
        || (f.name == "ADDCOLUMNS" && count.is_multiple_of(2))
    {
        "complete name/expression pairs".into()
    } else {
        return None;
    };
    Some(format!("{} expects {expected}; got {count}.", f.name))
}

fn wrong_type(
    b: &Bindings,
    f: &Function,
    index: usize,
    arg: NodeId,
    role: Option<Kind>,
) -> Option<&'static str> {
    // Do not infer types from scalar values or assume a table can't coerce
    // to a scalar. Only reject unambiguous shape mismatches.
    let node = b.syntax.nodes[arg.index()].kind;
    // Skipping WINDOW's FromType can shift an axis pair into To's position.
    if matches!(node, N::AxisPair | N::SortDirection)
        && !f.arguments.iter().take(index + 1).any(|a| a.skippable)
    {
        match role {
            Some(Kind::Scalar) => return Some("a scalar expression"),
            Some(Kind::Column) => return Some("a column reference"),
            _ => {}
        }
    }
    if index != 0 {
        return None;
    }
    match f.name {
        "SUM" | "AVERAGE" | "COUNT" | "DISTINCTCOUNT" | "COUNTBLANK" | "COUNTA"
            if matches!(
                node,
                N::LiteralExpression | N::BinaryExpression | N::TableConstructorExpression
            ) || is_measure(b.target(arg))
                || matches!(b.target(arg), Some(Target::Table(_)))
                || (node != N::QualifiedName
                    && matches!(b.target(arg), Some(Target::External(External::Table(_))))) =>
        {
            Some("a column reference")
        }
        "COUNTROWS" | "SUMX" | "AVERAGEX" | "FILTER" | "ADDCOLUMNS" | "SELECTCOLUMNS"
            if node == N::LiteralExpression
                || matches!(
                    b.target(arg),
                    Some(Target::Column { .. } | Target::QueryColumn(_))
                ) =>
        {
            Some("a table")
        }
        _ => None,
    }
}
