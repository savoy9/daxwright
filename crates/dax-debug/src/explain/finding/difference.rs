use super::*;
use dax_contract::ProbeRows;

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
        (Some(Answer::Rows(x, u)), Some(Answer::Rows(y, v))) => {
            bags(x, u, y, v).unwrap_or_else(|| {
                Gap(a
                    .gap("Iterator inputs, reachability or complete row bags could not be paired."))
            })
        }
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
        if row[value] != y.rows[j][value] {
            if x.rows.iter().filter(|r| r[..value] == row[..value]).count() != 1 {
                return None;
            }
            witness.get_or_insert([i, j]);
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
    let Answer::Rows(from, _) = parent.value()? else {
        return None;
    };
    let Answer::Rows(to, info) = child.value()? else {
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

fn forward(steps: &[Step], at: usize, finding: &mut Finding) -> usize {
    let step = &steps[at];
    if let Some(next) = step.forwarded(steps, at) {
        if finding.iteration.is_none() && matches!(compare(step, &steps[next]), Comparison::Equal) {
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

pub(super) fn locate(a: &[Step], b: &[Step], finding: &mut Finding) -> Result<(usize, usize)> {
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
        let next = (forward(a, i, finding), forward(b, j, finding));
        if next != (i, j) {
            (i, j) = next;
            continue;
        }
        if x.children.is_empty() && y.children.is_empty() {
            break;
        }
        if x.op != y.op
            || x.children.len() != y.children.len()
            || (x.op == Operation::Item && x.node.expression != y.node.expression)
            || matches!(x.op, Operation::Call("", _))
            || matches!(x.op, Operation::Call(_, n) if n != x.children.len())
            || matches!(x.op, Operation::Syntax(N::VariableExpression))
        {
            finding
                .gap
                .get_or_insert_with(|| x.gap("The rewrite has no reliable child alignment."));
            break;
        }
        let mut children: Vec<_> = x.children.iter().zip(&y.children).collect();
        if matches!(x.op, Operation::Call("CALCULATE" | "CALCULATETABLE", _)) {
            children.rotate_left(1);
        }
        for (&l, &r) in children {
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
