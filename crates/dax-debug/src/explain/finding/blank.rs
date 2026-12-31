use super::*;
use BlankCause::*;
use dax_model::Cardinality;

fn blank(step: &Step) -> bool {
    matches!(step.value(), Some(Answer::Scalar(Value::Blank)))
}

fn missing_match(model: &Model, step: &Step) -> bool {
    let Operation::ColumnCall("RELATED", table, column) = &step.op else {
        return false;
    };
    let Some(Answer::Rows(data, ..)) = step.value() else {
        return false;
    };
    // Only the related key proves absence. USERELATIONSHIP can replace the
    // default foreign key without identifying the active path in the packet.
    let mut keys = model.relationships.iter().filter_map(|r| {
        let to = r.to.as_ref()?;
        let from = r.from.as_ref()?;
        (r.is_active
            && &to.table == table
            && &to.column == column
            && r.from_cardinality == Cardinality::Many
            && r.to_cardinality == Cardinality::One)
            .then_some(from)
    });
    let Some(from) = keys.next() else {
        return false;
    };
    if keys.next().is_some()
        || model.relationships.iter().any(|r| {
            !r.is_active
                && r.to.as_ref().is_some_and(|key| &key.table == table)
                && r.from.as_ref().is_some_and(|key| key.table == from.table)
        })
    {
        return false;
    }
    let key = format!("{}[{}]", from.table, from.column);
    replay::index(data, &key).is_ok_and(|i| data.rows.iter().all(|r| r[i] != Value::Blank))
}

pub(super) fn locate(model: &Model, steps: &[Step], f: &mut Finding, root: usize) -> usize {
    if !blank(&steps[root]) {
        f.kind = FindingKind::NotBlank;
        return root;
    }
    let mut at = root;
    let mut inherited = None;
    loop {
        let s = &steps[at];
        let children = s.children.as_slice();
        let mut finish = |cause| {
            f.cause = Some(cause);
            at
        };
        let next = match (&s.op, children) {
            (Operation::Call("BLANK", 0), _) => return finish(inherited.unwrap_or(ExplicitBlank)),
            (Operation::Call("COUNTROWS", 1), _) => return finish(NoRows),
            (Operation::Call("CALCULATE", _), [body, ..]) | (Operation::Measure, [body]) => {
                Some(*body)
            }
            (Operation::Call("DIVIDE", 3), [num, _, _]) if blank(&steps[*num]) => {
                inherited = Some(BlankOperand);
                Some(*num)
            }
            (Operation::Call("DIVIDE", 3), [num, _, _]) if steps[*num].value().is_none() => None,
            (Operation::Call("DIVIDE", n @ (2 | 3)), [num, denom, ..]) if *n == children.len() => {
                match steps[*denom].value() {
                    Some(Answer::Scalar(Value::Blank)) => return finish(BlankDenominator),
                    Some(Answer::Scalar(
                        Value::Integer(0) | Value::Double(0.0) | Value::Currency(0),
                    )) => return finish(ZeroDenominator),
                    Some(Answer::Scalar(
                        Value::Integer(_) | Value::Double(_) | Value::Currency(_),
                    )) => {
                        inherited = Some(BlankOperand);
                        Some(*num)
                    }
                    _ => None,
                }
            }
            (Operation::Call("IF", 2), [_, yes]) if steps[*yes].skipped() => return finish(Branch),
            (Operation::Call("IF", n), [_, arms @ ..]) if *n == children.len() => {
                inherited = Some(Branch);
                arms.iter().copied().find(|&i| blank(&steps[i]))
            }
            (Operation::Call("SWITCH", n), _) if *n == children.len() => {
                let mut arms = children
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| (*i > 0 && i % 2 == 0) || *i + 1 == *n)
                    .map(|(_, &i)| i);
                if n % 2 == 1 && arms.clone().all(|i| steps[i].skipped()) {
                    return finish(Branch);
                }
                inherited = Some(Branch);
                arms.find(|&i| blank(&steps[i]))
            }
            (Operation::Binary(op), [x, y]) if op == "*" || op == "/" => {
                inherited = Some(BlankOperand);
                if blank(&steps[*x]) {
                    Some(*x)
                } else if op == "*" && steps[*x].value().is_some() {
                    Some(*y)
                } else {
                    None
                }
            }
            (Operation::Call(name, n), [input, body]) if support::rows(name, *n).blank => {
                if matches!(steps[*input].value(), Some(Answer::Rows(_, info, _)) if info.row_count == 0)
                {
                    return finish(NoRows);
                }
                let step = &steps[*body];
                if let Some(Answer::Rows(data, info, _)) = step.value()
                    && !info.truncated
                    && info.children.is_none()
                    && info.skipped.is_empty()
                    && !data.rows.is_empty()
                    && data.rows.len() as u64 == info.row_count
                    && data
                        .rows
                        .iter()
                        .all(|row| row.last() == Some(&Value::Blank))
                {
                    f.cause = Some(if missing_match(model, step) {
                        MissingMatch
                    } else {
                        BlankOperand
                    });
                    if f.cause != Some(MissingMatch)
                        && !matches!(
                            step.op,
                            Operation::Call("BLANK", 0)
                                | Operation::Syntax(N::QualifiedName | N::BracketedName)
                        )
                    {
                        f.gap = Some(step.gap(
                            "The iterator body was blank on every row; its inner cause is unknown.",
                        ));
                    }
                    return *body;
                }
                None
            }
            (Operation::ColumnCall(name, ..), _) if support::column(name).blank.is_some() => {
                return at;
            }
            _ => s.forwarded(steps),
        };
        if let Some(i) = next
            && blank(&steps[i])
        {
            at = i;
            continue;
        }
        let gap = children
            .iter()
            .map(|&i| &steps[i])
            .find(|step| step.value().is_none() && !step.skipped())
            .unwrap_or(s);
        f.gap = Some(gap.gap("No verified blank propagation rule for this step."));
        return at;
    }
}

/// Diagnose a reached blank in the original projection. Skipped expressions
/// have no value and cannot be the source of a blank.
pub fn why_blank<'a>(
    target: impl Into<Execution<'a>>,
    query: &str,
    cell: &Cell,
    folder: Option<&Load>,
    limits: impl Into<Limits>,
) -> CommandResult {
    why_blank_at(target, query, cell, None, folder, limits)
}

/// Trace a scalar occurrence while retaining the original visual and cell.
pub fn why_blank_at<'a>(
    target: impl Into<Execution<'a>>,
    query: &str,
    cell: &Cell,
    path: Option<&[NodeId]>,
    folder: Option<&Load>,
    limits: impl Into<Limits>,
) -> CommandResult {
    diagnose(target, limits.into(), folder, |session, live| {
        let mut subject = execute::setup(live, query, cell, folder)?;
        let model = subject.model;
        let base = session.baseline(query, &subject.edits)?;
        let mut tree = Explanation {
            with_dependencies: true,
            ..Default::default()
        };
        session.observe(&mut tree, &mut subject, cell, path, Some(&base))?;
        let a = &subject.analysis;
        let start = tree.start;
        let root = tree.focus;
        let tree = Tree::new(a, tree)?;
        if !matches!(tree.steps[root].value(), Some(Answer::Scalar(_))) {
            return Err(error(
                "probe-context",
                "Select a scalar occurrence to trace a blank.",
            ));
        }
        let mut report = Report::new(Some(cell.clone()), 1, FindingKind::Blank);
        let at = locate(model, &tree.steps, &mut report.finding, root);
        let step = &tree.steps[at];
        if matches!(
            report.finding.cause,
            Some(ZeroDenominator | BlankDenominator)
        ) && let Some((slot, label, Answer::Scalar(value))) =
            &tree.steps[step.children[1]].sample
        {
            report.finding.evidence = Some(dax_contract::ProbeReplay {
                query: slot.query,
                result_set: slot.ordinal,
                column: Some(label.clone()),
                rows: None,
            });
            report.evidence = Some((*slot, value.clone()));
        }
        if blank(step)
            && let Operation::ColumnCall(name, table, column) = &step.op
            && let Some(check) = support::column(name).blank
        {
            let table = dax_core::quote_table_name(table);
            let selected = check == support::BlankCheck::VisibleValues;
            let witness = if selected {
                let column = dax_core::quote_bracketed_name(column);
                format!("COALESCE(COUNTROWS(VALUES({table}{column})),0)")
            } else {
                format!("ISEMPTY({table})")
            };
            let rows = base.iter().map(|s| s.rows.len() as u32).sum();
            if let Some(d) = allowance(session.runner, session.limits.budget, rows) {
                report.truncated = true;
                report.finding.gap = Some(*d);
            } else if let Some((plan, label)) = a.blank_check(start + at, witness) {
                let row = a.locate(&base, cell)?;
                let query = session.runner.report().queries.len();
                let sets =
                    session.execute(Query::prepare(Dax::Query(&plan.dax), &subject.edits)?)?;
                if session.runner.truncated() || sets.is_empty() {
                    return Err(error("probe-execution", "Incomplete blank cause check."));
                }
                if plan.single(&base, &sets, cell, row, None)? != Answer::Scalar(Value::Blank) {
                    return Err(error(
                        "probe-changed",
                        "The checked expression no longer returns blank.",
                    ));
                }
                let set = &sets[a.visual.result];
                let value = &set.rows[row][replay::index(set, &label)?];
                report.finding.cause = Some(match (selected, value) {
                    (true, Value::Integer(0)) => NoValues,
                    (true, Value::Integer(1)) => BlankOperand,
                    (true, Value::Integer(2..)) => MultipleValues,
                    (false, Value::Boolean(true)) => NoRows,
                    (false, Value::Boolean(false)) => BlankOperand,
                    _ => {
                        return Err(error(
                            "probe-context",
                            "Expected a visible value count or Boolean empty-table check.",
                        ));
                    }
                });
                report.finding.evidence = Some(dax_contract::ProbeReplay {
                    query,
                    result_set: a.visual.result,
                    column: Some(label),
                    rows: None,
                });
                report.evidence = Some((
                    Slot {
                        query,
                        ordinal: a.visual.result,
                        count: a.visual.count,
                    },
                    value.clone(),
                ));
            } else {
                report.finding.gap = Some(step.gap("Cannot check row presence in this frame."));
            }
        }
        report.select(tree, at);
        Ok(report)
    })
}
