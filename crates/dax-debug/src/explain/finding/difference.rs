use super::*;
use dax_contract::{KeepFiltersChange, ProbeRows};
use std::rc::Rc;

// A plain predicate normally reports truth per candidate, not the keys
// visible after CALCULATE. Only change its projection for a matched edit.
pub(super) fn pair_filters(left: &mut Analysis, right: &mut Analysis, shared_template: bool) {
    let (plain, kept) = if left.nodes.len() < right.nodes.len() {
        (left, right)
    } else {
        (right, left)
    };
    if plain.nodes.len() + 1 != kept.nodes.len()
        || (!shared_template && plain.query != kept.query && !same_projection(plain, kept))
    {
        return;
    }
    let op = |a: &Analysis, i: usize| a.operations.get(i).cloned();
    let keep = Some(Operation::Call("KEEPFILTERS", 1));
    let Some(at) = (0..plain.nodes.len()).find(|&i| op(kept, i) == keep && op(plain, i) != keep)
    else {
        return;
    };
    let Some(parent) = plain.nodes[at].parent else {
        return;
    };
    let Some(Operation::Call("CALCULATE" | "CALCULATETABLE", arity)) = op(plain, parent) else {
        return;
    };
    if kept.nodes[at].parent != Some(parent)
        || kept.nodes[at + 1].parent != Some(at)
        || op(kept, parent) != op(plain, parent)
        || !kept.source(at).is_some_and(rows::Source::applied_filter)
        || plain.nodes[at].refusal.is_some()
        || kept.nodes[at].refusal.is_some()
        || plain.sources(at).count() != 1
    {
        return;
    }
    let mut callers = HashSet::new();
    let mut ancestor = Some(parent);
    while let Some(i) = ancestor {
        callers.insert(i);
        ancestor = plain.nodes[i].parent;
    }
    for (i, node) in plain.nodes.iter().enumerate() {
        let other = &kept.nodes[i + usize::from(i >= at)];
        if !callers.contains(&i) && !same_tokens(&node.expression, &other.expression) {
            return;
        }
    }
    let args: Vec<_> = plain
        .nodes
        .iter()
        .filter(|n| n.parent == Some(parent))
        .map(|n| n.expression.as_str())
        .collect();
    if args.len() != arity || arity < 2 {
        return;
    }
    // Match the entire containing expression, not just a repeated literal
    // or column. Model and query spans need not use the same coordinates.
    let bodies = |a: &Analysis| {
        a.frames[at]
            .iter()
            .filter_map(|f| {
                let context::Frame::Measure {
                    body, occurrence, ..
                } = f
                else {
                    return None;
                };
                let mut text = body.to_string();
                text.replace_range(occurrence.clone(), "0");
                Some(text)
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (bodies(plain), bodies(kept));
    if a.len() != b.len() || !a.iter().zip(b).all(|(x, y)| same_tokens(x, &y)) {
        return;
    }
    if let Some(context::Frame::Rows(source)) = plain.frames[at].last_mut()
        && let Some(applied) = source.applied(&args[1..], false)
    {
        *source = Rc::new(applied);
    }
}

fn same_projection(a: &Analysis, b: &Analysis) -> bool {
    if a.query[..a.projection.start] == b.query[..b.projection.start]
        && a.query[a.projection.end..] == b.query[b.projection.end..]
    {
        return true;
    }
    // A DEFINE measure can change while the projected call stays fixed.
    let (x, y) = (&a.nodes[0].span, &b.nodes[0].span);
    x.source == Source::Dax
        && y.source == Source::Dax
        && a.query[..x.start as usize] == b.query[..y.start as usize]
        && a.query[x.end as usize..] == b.query[y.end as usize..]
}

fn same_tokens(x: &str, y: &str) -> bool {
    if x == y {
        return true;
    }
    let a = dax_core::parse(x, Default::default());
    let b = dax_core::parse(y, Default::default());
    a.tokens
        .iter()
        .map(|t| t.span.text(x))
        .eq(b.tokens.iter().map(|t| t.span.text(y)))
}

// Matching results alone do not establish an operator-only edit. A skipped
// operand has no value, and a different expression may happen to agree.
fn changed_operator(
    a: &[Step],
    x: &Step,
    b: &[Step],
    y: &Step,
    row: Option<[usize; 2]>,
) -> Option<[String; 2]> {
    let (left, right, arity) = match (&x.op, &y.op) {
        (Operation::Binary(l), Operation::Binary(r)) => (l, r, 2),
        (Operation::Unary(l), Operation::Unary(r)) => (l, r, 1),
        _ => return None,
    };
    if left == right
        || left.is_empty()
        || right.is_empty()
        || x.children.len() != arity
        || y.children.len() != arity
    {
        return None;
    }
    for (&i, &j) in x.children.iter().zip(&y.children) {
        let (u, v) = (&a[i], &b[j]);
        if !same_tokens(&u.node.expression, &v.node.expression) {
            return None;
        }
        if let Some([p, q]) = row {
            if iteration(x, p, u)?.1 != iteration(y, q, v)?.1 {
                return None;
            }
        } else if !matches!(u.value(), Some(Answer::Scalar(_)))
            || !matches!(compare(u, v), Comparison::Equal)
        {
            return None;
        }
    }
    Some([left.clone(), right.clone()])
}

enum Comparison {
    Equal,
    Different(Option<[usize; 2]>),
    Gap(Diagnostic),
}

fn compare(a: &Step, b: &Step) -> Comparison {
    use Comparison::*;
    if a.skipped() && b.skipped() {
        return Equal;
    }
    let message = "The two steps have no comparable, reached values.";
    match (a.value(), b.value()) {
        (None, _) => Gap(a.gap(message)),
        (_, None) => Gap(b.gap(message)),
        (Some(Answer::Scalar(x)), Some(Answer::Scalar(y))) => {
            if [x, y]
                .iter()
                .any(|v| matches!(v, Value::Double(n) if n.is_nan()))
            {
                Gap(a.gap("Cannot compare NaN."))
            } else if x == y {
                Equal
            } else {
                Different(None)
            }
        }
        (Some(Answer::Rows(x, u, _)), Some(Answer::Rows(y, v, _))) => bags(x, u, y, v)
            .unwrap_or_else(|| {
                Gap(a
                    .gap("Iterator inputs, reachability or complete row bags could not be paired."))
            }),
        _ => Gap(a.gap(message)),
    }
}

// Match full typed input tuples, never sample positions or generated labels.
// Duplicate inputs with unequal outputs have no unique witness.
fn bags(x: &ResultSet, u: &ProbeRows, y: &ResultSet, v: &ProbeRows) -> Option<Comparison> {
    if u.truncated
        || v.truncated
        || u.children.is_some()
        || v.children.is_some()
        || !x.columns.iter().map(input).eq(y.columns.iter().map(input))
        || !multiset(&u.skipped, &v.skipped)
        || x.rows
            .iter()
            .chain(&y.rows)
            .flatten()
            .any(|v| matches!(v, Value::Double(n) if n.is_nan()))
    {
        return None;
    }
    if multiset(&x.rows, &y.rows) {
        return Some(Comparison::Equal);
    }
    let Some(value) = x.columns.iter().position(|c| c.node_id.is_some()) else {
        return Some(Comparison::Different(None));
    };
    if x.rows.len() != y.rows.len() {
        return None;
    }
    let mut witness = None;
    let mut used = vec![false; y.rows.len()];
    for (i, row) in x.rows.iter().enumerate() {
        let j = y
            .rows
            .iter()
            .enumerate()
            .position(|(j, other)| !used[j] && row[..value] == other[..value])?;
        used[j] = true;
        // A repeated key isn't a witness, but needn't hide a different,
        // unique one. Still pair every input to check multiplicity.
        if witness.is_none()
            && row[value] != y.rows[j][value]
            && x.rows.iter().filter(|r| r[..value] == row[..value]).count() == 1
        {
            witness = Some([i, j]);
        }
    }
    witness.map(|indices| Comparison::Different(Some(indices)))
}

fn multiset(left: &[Vec<Value>], right: &[Vec<Value>]) -> bool {
    let mut remaining: Vec<_> = right.iter().collect();
    left.len() == right.len()
        && left.iter().all(|row| {
            let Some(i) = remaining.iter().position(|&r| r == row) else {
                return false;
            };
            remaining.swap_remove(i);
            true
        })
}

fn input(c: &dax_contract::Column) -> Option<&str> {
    c.node_id.is_none().then_some(c.name.as_str())
}

// Inner comparisons must stay on the witness row. A difference cancelled
// on another iteration cannot explain this one's body.
fn iteration(parent: &Step, row: usize, child: &Step) -> Option<(usize, Value)> {
    let Answer::Rows(from, ..) = parent.value()? else {
        return None;
    };
    let Answer::Rows(to, info, _) = child.value()? else {
        return None;
    };
    if info.truncated
        || info.children.is_some()
        || !from
            .columns
            .iter()
            .map(input)
            .eq(to.columns.iter().map(input))
    {
        return None;
    }
    let value = to.columns.iter().position(|c| c.node_id.is_some())?;
    let mut matching = to
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r[..value] == from.rows[row][..value]);
    let (index, record) = matching.next()?;
    if matching.next().is_some() || matches!(record[value], Value::Double(n) if n.is_nan()) {
        return None;
    }
    Some((index, record[value].clone()))
}

fn forward(steps: &[Step], at: usize, finding: &mut Finding, side: usize) -> usize {
    let step = &steps[at];
    if let Some(next) = step.forwarded(steps, at) {
        if let Some(rows) = &mut finding.iteration {
            let row = rows[side];
            if let Some((_, value)) = iteration(step, row, step)
                && let Some((mapped, forwarded)) = iteration(step, row, &steps[next])
                && value == forwarded
            {
                rows[side] = mapped;
                return next;
            }
        } else if matches!(compare(step, &steps[next]), Comparison::Equal) {
            return next;
        }
        finding
            .gap
            .get_or_insert_with(|| steps[next].gap("Could not verify the forwarded value."));
    } else if matches!(step.op, Operation::Variable(_)) {
        finding
            .gap
            .get_or_insert_with(|| step.gap("The declaration is outside the explanation."));
    }
    at
}

fn selected_arm(steps: &[Step], step: &Step) -> Option<usize> {
    let (Operation::Call("IF", 3), [test, yes, no]) = (&step.op, step.children.as_slice()) else {
        return None;
    };
    let Answer::Scalar(Value::Boolean(condition)) = steps[*test].value()? else {
        return None;
    };
    let (arm, other) = if *condition { (*yes, *no) } else { (*no, *yes) };
    (steps[other].skipped() && matches!(compare(step, &steps[arm]), Comparison::Equal))
        .then_some(arm)
}

fn complete(step: &Step) -> Option<&ResultSet> {
    let Answer::Rows(data, info, _) = step.value()? else {
        return None;
    };
    (!info.truncated
        && info.children.is_none()
        && info.skipped.is_empty()
        && data.rows.len() as u64 == info.row_count
        && !data.rows.is_empty()
        && data.rows.iter().all(|row| row.len() == data.columns.len())
        && !data
            .rows
            .iter()
            .flatten()
            .any(|v| matches!(v, Value::Double(n) if n.is_nan())))
    .then_some(data)
}

// Probes are separate queries. Check their input schemas and full bags,
// including multiplicity, before reading a column at a shared offset.
fn on_inputs<'a>(inputs: &ResultSet, step: &'a Step) -> Option<&'a ResultSet> {
    let data = complete(step)?;
    let width = inputs.columns.len();
    if data.columns.len() != width + 1
        || data.columns[width].node_id.is_none()
        || !data.columns[..width]
            .iter()
            .map(input)
            .eq(inputs.columns.iter().map(input))
    {
        return None;
    }
    let rows: Vec<_> = data.rows.iter().map(|r| r[..width].to_vec()).collect();
    multiset(&inputs.rows, &rows).then_some(data)
}

// A new arithmetic operation has no literal on the other side. Stop at
// the operation only after checking its unchanged input and new operand.
fn adjustment<'a>(steps: &'a [Step], step: &Step) -> Option<(&'a Step, &'a Step)> {
    let (Operation::Binary(op), [base, delta]) = (&step.op, step.children.as_slice()) else {
        return None;
    };
    (matches!(op.as_str(), "+" | "-" | "*")
        && steps[*delta].op == Operation::Syntax(N::LiteralExpression))
    .then_some((&steps[*base], &steps[*delta]))
}

fn adjusted(original: &Step, steps: &[Step], changed: &Step) -> bool {
    adjustment(steps, changed).is_some_and(|(base, delta)| {
        base.op == original.op
            && base.node.expression == original.node.expression
            && matches!(delta.value(), Some(Answer::Scalar(_)))
            && matches!(compare(original, base), Comparison::Equal)
    })
}

fn surrounding<'a>(query: &'a str, step: &Step) -> Option<(&'a str, &'a str)> {
    let span = &step.node.span;
    if span.source != Source::Dax {
        return None;
    }
    Some((
        query.get(..span.start as usize)?,
        query.get(span.end as usize..)?,
    ))
}

// SUM has no row-valued child to pair with SUMX. Certify the aggregate
// boundary only for the same base table and column in an unchanged query.
fn adjusted_sum(original: &Step, steps: &[Step], changed: &Step) -> Option<()> {
    let (Operation::ColumnCall("SUM", table, column), Operation::Call("SUMX", 2), [input, body]) =
        (&original.op, &changed.op, changed.children.as_slice())
    else {
        return None;
    };
    let input = &steps[*input];
    let body = &steps[*body];
    let (base, delta) = adjustment(steps, body)?;
    let label = format!("{table}[{column}]");
    if input.node.expression != *table
        || base.node.expression != label
        || base.op != Operation::Syntax(N::QualifiedName)
        || !matches!(original.value(), Some(Answer::Scalar(_)))
    {
        return None;
    }
    let rows = complete(input)?;
    let index = replay::index(rows, &label).ok()?;
    let before = on_inputs(rows, base)?;
    let after = on_inputs(rows, body)?;
    on_inputs(rows, delta)?;
    (before
        .rows
        .iter()
        .all(|row| row.last() == Some(&row[index]))
        && after.rows.iter().any(|row| row.last() != Some(&row[index])))
    .then_some(())
}

struct Predicate<'a> {
    op: &'a Operation,
    column: &'a str,
    literal: usize,
    value: &'a Value,
    truth: Vec<(&'a Value, &'a Value)>,
}

// Explicit FILTER iterates facts; an implicit predicate iterates distinct
// values. Only align a direct column comparison with an invariant literal.
fn predicate<'a>(steps: &'a [Step], step: &'a Step) -> Option<Predicate<'a>> {
    let (step, domain) = match (&step.op, step.children.as_slice()) {
        (Operation::Call("FILTER", 2), [input, test]) => {
            complete(step)?;
            (&steps[*test], Some(complete(&steps[*input])?))
        }
        _ => (step, None),
    };
    let (Operation::Binary(_), [column, literal]) = (&step.op, step.children.as_slice()) else {
        return None;
    };
    let test = complete(step)?;
    let distinct;
    let inputs = if let Some(data) = domain {
        on_inputs(data, step)?;
        data
    } else {
        if test.columns.len() != 2 || test.columns[1].node_id.is_none() {
            return None;
        }
        distinct = ResultSet {
            columns: test.columns[..1].to_vec(),
            rows: test.rows.iter().map(|r| r[..1].to_vec()).collect(),
        };
        &distinct
    };
    let key = replay::index(inputs, &steps[*column].node.expression).ok()?;
    let read = on_inputs(inputs, &steps[*column])?;
    let constants = on_inputs(inputs, &steps[*literal])?;
    let value = constants.rows[0].last()?;
    if steps[*column].op != Operation::Syntax(N::QualifiedName)
        || steps[*literal].op != Operation::Syntax(N::LiteralExpression)
        || !read.rows.iter().all(|r| r.last() == Some(&r[key]))
        || !constants.rows.iter().all(|r| r.last() == Some(value))
        || !test
            .rows
            .iter()
            .all(|r| matches!(r.last(), Some(Value::Boolean(_))))
    {
        return None;
    }
    Some(Predicate {
        op: &step.op,
        column: &test.columns[key].name,
        literal: *literal,
        value,
        truth: test
            .rows
            .iter()
            .map(|r| (&r[key], &r[inputs.columns.len()]))
            .collect(),
    })
}

fn changed_filter(a: &[Step], x: &Step, b: &[Step], y: &Step) -> Option<(usize, usize)> {
    if (x.op == Operation::Call("FILTER", 2)) == (y.op == Operation::Call("FILTER", 2)) {
        return None;
    }
    let left = predicate(a, x)?;
    let right = predicate(b, y)?;
    if left.op != right.op || left.column != right.column || left.value == right.value {
        return None;
    }
    // Compare the entire projected domain before using a changed truth
    // value. A missing key could instead be the effect of the table filter.
    let covers = |a: &Predicate, b: &Predicate| {
        a.truth
            .iter()
            .all(|(k, _)| b.truth.iter().any(|(other, _)| k == other))
    };
    (covers(&left, &right)
        && covers(&right, &left)
        && left.truth.iter().any(|pair| !right.truth.contains(pair)))
    .then_some((left.literal, right.literal))
}

pub(super) fn locate(
    a: &[Step],
    b: &[Step],
    finding: &mut Finding,
    queries: [&str; 2],
) -> Result<(usize, usize)> {
    match compare(&a[0], &b[0]) {
        Comparison::Equal => {
            finding.kind = FindingKind::NoDifferenceFound;
            return Ok((0, 0));
        }
        Comparison::Gap(d) => return Err(Box::new(d)),
        Comparison::Different(_) => {}
    }
    let (mut i, mut j) = (0, 0);
    'descend: loop {
        let (x, y) = (&a[i], &b[j]);
        let next = (forward(a, i, finding, 0), forward(b, j, finding, 1));
        if next != (i, j) {
            (i, j) = next;
            continue;
        }
        if x.children.is_empty() && y.children.is_empty() {
            break;
        }
        if let Some(operators) = changed_operator(a, x, b, y, finding.iteration) {
            finding.operators = Some(operators);
            break;
        }
        if x.op != y.op && finding.iteration.is_none() {
            if !matches!(y.op, Operation::Call("IF", _))
                && let Some(arm) = selected_arm(a, x)
            {
                i = arm;
                continue;
            }
            if !matches!(x.op, Operation::Call("IF", _))
                && let Some(arm) = selected_arm(b, y)
            {
                j = arm;
                continue;
            }
            if adjusted(x, b, y) || adjusted(y, a, x) {
                break;
            }
            if let Some(scope) = surrounding(queries[0], x)
                && Some(scope) == surrounding(queries[1], y)
                && (adjusted_sum(x, b, y).is_some() || adjusted_sum(y, a, x).is_some())
            {
                break;
            }
        }
        if x.op != y.op
            || x.children.len() != y.children.len()
            || (x.op == Operation::Item && x.node.expression != y.node.expression)
            || matches!(x.op, Operation::Call("", _))
            || matches!(x.op, Operation::Call(_, n) if n != x.children.len())
            || matches!(x.op, Operation::Syntax(N::VariableExpression))
        {
            finding.gap.get_or_insert_with(|| {
                let has_keep = |steps: &[Step], root: usize| {
                    steps[root..].iter().skip(1)
                        .take_while(|s| s.node.parent.is_some_and(|p| p >= root))
                        .any(|s| s.op == Operation::Call("KEEPFILTERS", 1))
                };
                if has_keep(a, i) || has_keep(b, j) {
                    x.gap("Cannot align the KEEPFILTERS calculation. Compare the two calculation bodies in the same cell without changing the surrounding expression.")
                } else {
                    x.gap("The rewrite has no reliable child alignment.")
                }
            });
            break;
        }
        let mut children: Vec<_> = x.children.iter().zip(&y.children).collect();
        let calculate = matches!(x.op, Operation::Call("CALCULATE" | "CALCULATETABLE", _));
        if calculate {
            children.rotate_left(1);
            for &(&l, &r) in &children {
                let keep = Operation::Call("KEEPFILTERS", 1);
                if (a[l].op == keep) == (b[r].op == keep) {
                    continue;
                }
                if a[l].applied_filter
                    && b[r].applied_filter
                    && finding.iteration.is_none()
                    && matches!(compare(&a[l], &b[r]), Comparison::Different(None))
                {
                    finding.keep_filters = Some(if b[r].op == keep {
                        KeepFiltersChange::Added
                    } else {
                        KeepFiltersChange::Removed
                    });
                    return Ok((l, r));
                }
                let step = if a[l].op == keep { &a[l] } else { &b[r] };
                finding.gap.get_or_insert_with(|| step.gap(
                    "Cannot isolate the KEEPFILTERS change. Compare only the wrapper in one cell with complete filter rows.",
                ));
                return Ok((i, j));
            }
        }
        for (&l, &r) in children {
            // Effective keys also reflect siblings. Compare like wrappers
            // by their actual inputs before attributing a change to them.
            let (l, r) = match (&a[l].op, &b[r].op, &a[l].children[..], &b[r].children[..]) {
                (
                    Operation::Call("KEEPFILTERS", 1),
                    Operation::Call("KEEPFILTERS", 1),
                    [p],
                    [q],
                ) if calculate && a[l].value().is_some() && b[r].value().is_some() => (*p, *q),
                _ => (l, r),
            };
            if calculate
                && l != x.children[0]
                && finding.iteration.is_none()
                && let Some(pair) = changed_filter(a, &a[l], b, &b[r])
            {
                return Ok(pair);
            }
            let evidence = if let Some([p, q]) = finding.iteration {
                match (iteration(x, p, &a[l]), iteration(y, q, &b[r])) {
                    (Some((_, left)), Some((_, right))) if left == right => Comparison::Equal,
                    (Some((u, _)), Some((v, _))) => Comparison::Different(Some([u, v])),
                    _ => Comparison::Gap(a[l].gap("Could not follow this iteration.")),
                }
            } else {
                compare(&a[l], &b[r])
            };
            match evidence {
                Comparison::Equal => (),
                Comparison::Gap(d) => {
                    finding.gap.get_or_insert(d);
                }
                Comparison::Different(row) => {
                    finding.iteration = row;
                    (i, j) = (l, r);
                    continue 'descend;
                }
            }
        }
        break;
    }
    Ok((i, j))
}
