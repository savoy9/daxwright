//! Match the lineage of the table actually returned, not a call found by name.
use super::*;
use dax_model::DataType;
use std::cell::RefCell;

pub(super) struct Visual {
    pub result: usize,
    pub count: usize,
    pub keys: Vec<String>,
    pub secondary: Vec<String>,
    pub measures: Vec<Id>,
    pub target: Id,
    pub insert: usize,
    pub padded: bool,
    pub list: bool,
    pub partial: bool,
}

#[derive(Default)]
struct Core {
    keys: Vec<String>,
    secondary: Vec<String>,
    filters: Vec<Id>,
    projections: Vec<(String, Id)>,
    partial: bool,
    ignored: bool,
}

struct Shape<'a> {
    q: &'a Body<'a>,
    model: &'a Model,
    used: RefCell<HashSet<Id>>,
    measures: RefCell<Vec<Id>>,
}

type Order = Vec<(String, bool)>;

fn label(name: &str) -> String {
    format!("[{name}]")
}

impl Shape<'_> {
    fn resolve(&self, id: Id) -> Id {
        if let Some(Target::Variable(d)) = self.q.target(id)
            && self.q.kind(*d) == N::QueryVariableDefinition
            && let Some(init) = self
                .q
                .bindings
                .syntax
                .declaration(*d)
                .and_then(|d| d.initializer)
        {
            self.used.borrow_mut().insert(*d);
            return init;
        }
        id
    }
    fn call(&self, id: Id, name: &str) -> Result<Vec<Id>> {
        if self.q.call(id) != name {
            return Err(self.q.unknown(
                id,
                &format!("Expected {name} in the tested visual composition."),
            ));
        }
        Ok(self.q.args(id))
    }
    fn single(&self, id: Id, name: &str) -> Result<Id> {
        match self.call(id, name)?.as_slice() {
            [arg] => Ok(*arg),
            _ => Err(self.q.unknown(id, "Expected one argument in this wrapper.")),
        }
    }
    fn column(&self, id: Id) -> Result<String> {
        if let Some(Target::Column { table, name }) = self.q.target(id) {
            Ok(format!("{table}[{name}]"))
        } else {
            Err(self.q.unknown(id, "Expected a bound grouping column."))
        }
    }
    fn key(&self, id: Id) -> Result<String> {
        if self.q.kind(id) == N::BracketedName {
            Ok(label(&self.q.name(id)))
        } else {
            self.column(id)
        }
    }
    fn literal(&self, id: Id) -> bool {
        self.q.kind(id) == N::LiteralExpression && self.q.raw(id).starts_with('"')
    }
    fn month(&self, key: &str) -> bool {
        self.model.tables.iter().any(|t| {
            t.columns
                .iter()
                .any(|c| c.data_type == Some(DataType::DateTime))
                && t.columns.iter().any(|c| {
                    format!("{}[{}]", t.name, c.name) == key
                        && c.data_type == Some(DataType::String)
                        && c.name.to_lowercase().contains("month")
                })
        })
    }
    fn pair(&self, keys: &[String]) -> bool {
        let [first, second] = keys else { return false };
        self.month(first)
            && self.model.tables.iter().any(|t| {
                let find = |key: &str| {
                    t.columns
                        .iter()
                        .find(|c| format!("{}[{}]", t.name, c.name) == key)
                };
                let (Some(a), Some(b)) = (find(first), find(second)) else {
                    return false;
                };
                b.data_type == Some(DataType::Int64) && a.sort_by_column.as_ref() == Some(&b.name)
            })
    }
    fn projections(&self, id: Id, items: &[Id], c: &mut Core) -> Result<()> {
        let q = self.q;
        c.ignored = true;
        if items.is_empty() || !items.len().is_multiple_of(2) {
            return Err(q.unknown(id, "Expected named measure projections."));
        }
        for pair in items.as_chunks::<2>().0 {
            let name = label(&q.name(pair[0]));
            if !self.literal(pair[0])
                || c.projections
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case(&name))
                || c.keys.contains(&name)
                || c.secondary.contains(&name)
            {
                return Err(q.unknown(pair[0], "Missing or ambiguous projection alias."));
            }
            let value = if q.call(pair[1]) == "IGNORE" {
                self.single(pair[1], "IGNORE")?
            } else {
                c.ignored = false;
                pair[1]
            };
            if !matches!(
                q.target(value),
                Some(Target::Measure(_) | Target::QueryMeasure(_))
            ) {
                return Err(q.unknown(
                    value,
                    "Only a direct measure or IGNORE of a measure can be probed.",
                ));
            }
            self.measures.borrow_mut().push(value);
            c.projections.push((name, value));
        }
        Ok(())
    }
    fn summary(&self, id: Id, inner: bool) -> Result<Core> {
        let q = self.q;
        let mut c = Core::default();
        let mut axes = 0;
        let args = self.call(id, "SUMMARIZECOLUMNS")?;
        let split = args
            .iter()
            .position(|&a| self.literal(a))
            .ok_or_else(|| q.unknown(id, "Missing measure projection."))?;
        for &arg in &args[..split] {
            if q.call(arg) == "ROLLUPADDISSUBTOTAL" && !inner && c.filters.is_empty() {
                let axis = match axes {
                    0 if c.keys.is_empty() => &mut c.keys,
                    1 => &mut c.secondary,
                    _ => return Err(q.unknown(arg, "Expected exactly two rollup axes.")),
                };
                axes += 1;
                let pairs = q.args(arg);
                if !axis.is_empty() || !matches!(pairs.len(), 4 | 6) {
                    return Err(q.unknown(arg, "Unknown matrix prefix levels."));
                }
                for p in pairs.as_chunks::<2>().0 {
                    if !self.literal(p[1]) {
                        return Err(q.unknown(p[1], "Unknown subtotal flag."));
                    }
                    axis.extend([self.column(p[0])?, label(&q.name(p[1]))]);
                }
            } else if axes == 0
                && matches!(q.target(arg), Some(Target::Column { .. }))
                && c.filters.is_empty()
            {
                c.keys.push(self.column(arg)?);
            } else {
                c.filters.push(self.resolve(arg))
            }
        }
        let matrix = axes == 2;
        if axes == 1
            || (matrix && (c.keys.len() != 6 || c.secondary.len() != 4))
            || (!matrix && c.keys.len() > 2)
            || c.keys
                .iter()
                .chain(&c.secondary)
                .collect::<HashSet<_>>()
                .len()
                != c.keys.len() + c.secondary.len()
        {
            return Err(q.unknown(id, "Unsupported or ambiguous grouping levels."));
        }
        self.projections(id, &args[split..], &mut c)?;
        let kinds = c.filters.iter().map(|&f| q.call(f)).collect::<Vec<_>>();
        if !matches!(
            kinds.as_slice(),
            [] | ["TREATAS"] | ["FILTER"] | ["TREATAS", "FILTER"]
        ) || (matrix && !matches!(kinds.as_slice(), [] | ["TREATAS"]))
        {
            return Err(q.unknown(id, "Untested combination of visual filters."));
        }
        for &filter in &c.filters {
            let tuple = self.filter(filter, inner)?;
            let grouped = tuple
                .iter()
                .filter(|key| c.keys.contains(key) || c.secondary.contains(key))
                .count();
            if tuple.len() > 1 && grouped > 0 {
                if q.call(filter) != "TREATAS" && (grouped != tuple.len() || matrix) {
                    return Err(q.unknown(
                        filter,
                        "Month value filter must group both keys or neither.",
                    ));
                }
                // Both matrix axes have every prefix, including the empty prefix.
                c.partial |= matrix || grouped != tuple.len();
            }
        }
        Ok(c)
    }
    fn predicate(&self, id: Id, aliases: &[(String, Id)], op: &str, n: &str) -> Result<()> {
        let q = self.q;
        let parts: Vec<_> = q.children(id).collect();
        if q.kind(id) == N::BinaryExpression
            && let [lhs, rhs] = parts[..]
            && q.kind(lhs) == N::BracketedName
            && aliases.iter().any(|(a, _)| *a == label(&q.name(lhs)))
            && q.text[q.range(lhs).end..q.range(rhs).start].trim() == op
            && q.raw(rhs) == n
        {
            return Ok(());
        }
        Err(q.unknown(id, "Unknown value filter or count predicate."))
    }
    fn filter(&self, id: Id, inner: bool) -> Result<Vec<String>> {
        let q = self.q;
        let args = q.args(id);
        match (q.call(id), args.as_slice()) {
            ("TREATAS", [rows, keys @ ..])
                if !keys.is_empty()
                    && keys.len() <= 2
                    && q.kind(*rows) == N::TableConstructorExpression =>
            {
                for row in q.bindings.syntax.elements(*rows) {
                    if !(keys.len() == 1 && q.kind(row) == N::LiteralExpression
                        || q.kind(row) == N::RowConstructorExpression
                            && q.bindings.syntax.elements(row).count() == keys.len()
                            && q.bindings
                                .syntax
                                .elements(row)
                                .all(|e| q.kind(e) == N::LiteralExpression))
                    {
                        return Err(q.unknown(row, "Expected literal TREATAS tuples."));
                    }
                }
                let columns = keys
                    .iter()
                    .map(|&k| self.column(k))
                    .collect::<Result<Vec<_>>>()?;
                if columns.len() == 2 && columns[0] == columns[1] {
                    return Err(q.unknown(id, "Duplicate TREATAS column."));
                }
                Ok(columns)
            }
            ("FILTER", [input, predicate]) if !inner => {
                let source = self.single(*input, "KEEPFILTERS")?;
                if q.call(source) == "VALUES" {
                    let key = self.column(self.single(source, "VALUES")?)?;
                    let tests = if q.call(*predicate) == "AND" {
                        q.args(*predicate)
                    } else {
                        vec![*predicate]
                    };
                    for (i, &test) in tests.iter().enumerate() {
                        let parts: Vec<_> = q.children(test).collect();
                        if let [lhs, rhs] = parts[..]
                            && q.kind(test) == N::BinaryExpression
                            && self.column(lhs)? == key
                        {
                            let op = q.text[q.range(lhs).end..q.range(rhs).start].trim();
                            if (tests.len() == 1
                                && op == "="
                                && q.raw(rhs).eq_ignore_ascii_case("true"))
                                || (tests.len() == 2
                                    && op == [">=", "<="][i]
                                    && q.call(rhs) == "DATE"
                                    && q.args(rhs).len() == 3
                                    && q.args(rhs)
                                        .iter()
                                        .all(|&a| q.kind(a) == N::LiteralExpression))
                            {
                                continue;
                            }
                        }
                        return Err(
                            q.unknown(test, "Expected a date range or a Boolean flag filter.")
                        );
                    }
                    if tests.is_empty() {
                        return Err(q.unknown(*predicate, "Missing date bounds."));
                    }
                    return Ok(vec![key]);
                }
                let core = self.summary(source, true)?;
                if core.keys.len() == 1 {
                    self.predicate(*predicate, &core.projections, ">", "0")?;
                } else if self.pair(&core.keys)
                    && core.projections.len() == 1
                    && core.ignored
                    && core.filters.is_empty()
                {
                    self.predicate(*predicate, &core.projections, "=", "1")?;
                } else {
                    return Err(q.unknown(
                        source,
                        "Only a single key or a proven date label and sort-key pair is supported.",
                    ));
                }
                Ok(core.keys)
            }
            _ => Err(q.unknown(id, "Unknown visual filter lineage.")),
        }
    }
    fn list(&self, id: Id) -> Result<(Id, Core)> {
        let q = self.q;
        let mut c = Core::default();
        let [source, predicate] = q.args(id)[..] else {
            return Err(q.unknown(id, "Unknown list filter."));
        };
        let table = self.single(source, "KEEPFILTERS")?;
        let single = q.call(table) == "CALCULATETABLE";
        let add = if single {
            let [add, f] = q.args(table)[..] else {
                return Err(q.unknown(table, "Unknown list context."));
            };
            let filter = self.resolve(self.single(f, "KEEPFILTERS")?);
            if q.call(filter) != "FILTER"
                || self.filter(filter, false)?.len() != 1
                || q.call(self.single(q.args(filter)[0], "KEEPFILTERS")?) != "VALUES"
            {
                return Err(q.unknown(f, "Unknown list flag."));
            }
            add
        } else {
            table
        };
        let args = self.call(add, "ADDCOLUMNS")?;
        let [base, name, measure] = args[..] else {
            return Err(q.unknown(add, "Expected one added count."));
        };
        let keys = self.single(base, "KEEPFILTERS")?;
        if single {
            let key = self.column(self.single(keys, "VALUES")?)?;
            if !self.month(&key) {
                return Err(q.unknown(keys, "Expected a month label on a date table."));
            }
            c.keys.push(key)
        } else {
            let cols = self.call(keys, "SUMMARIZE")?;
            let [rows, a, b] = cols[..] else {
                return Err(q.unknown(keys, "Expected a month list."));
            };
            c.keys = vec![self.column(a)?, self.column(b)?];
            if !self.pair(&c.keys)
                || !matches!((q.target(self.single(rows,"VALUES")?),q.target(a)),(Some(Target::Table(t)),Some(Target::Column{table,..})) if t==table)
            {
                return Err(q.unknown(keys, "Unknown month-list lineage."));
            }
        }
        self.projections(add, &[name, measure], &mut c)?;
        if c.ignored {
            return Err(q.unknown(measure, "IGNORE is not a list projection."));
        }
        self.predicate(predicate, &c.projections, ">", "0")?;
        Ok((add, c))
    }
    fn order(&self, eval: Id) -> Result<Order> {
        let tree = &self.q.bindings.syntax;
        tree.order_by_items(eval)
            .map(|id| {
                let item = tree
                    .order_by_item(id)
                    .ok_or_else(|| self.q.unknown(id, "Unknown ORDER BY item."))?;
                Ok((
                    self.key(item.expression)?,
                    item.direction_token.is_none_or(|t| {
                        tree.tokens[t.index()]
                            .value_text(self.q.text)
                            .eq_ignore_ascii_case("asc")
                    }),
                ))
            })
            .collect()
    }
    fn sorts(&self, id: Id, args: &[Id], words: bool) -> Result<Order> {
        if args.is_empty() || !args.len().is_multiple_of(2) {
            return Err(self.q.unknown(id, "Missing sort keys."));
        }
        args.as_chunks::<2>()
            .0
            .iter()
            .map(|p| {
                let asc = match (words, self.q.raw(p[1]).to_ascii_uppercase().as_str()) {
                    (false, "1") | (true, "ASC") => true,
                    (false, "0") => false,
                    _ => return Err(self.q.unknown(p[1], "Unknown sort direction.")),
                };
                Ok((self.key(p[0])?, asc))
            })
            .collect()
    }
    fn top(&self, id: Id) -> Result<(Id, Order)> {
        let args = self.call(id, "TOPN")?;
        if let [limit, input, rest @ ..] = args.as_slice()
            && self.q.raw(*limit).parse::<u32>().is_ok_and(|n| n > 0)
        {
            return Ok((self.resolve(*input), self.sorts(id, rest, false)?));
        }
        Err(self
            .q
            .unknown(id, "Expected a literal TOPN limit and deterministic order."))
    }
    fn window(&self, id: Id, eval: Id) -> Result<(Id, Core, bool, bool)> {
        let q = self.q;
        let (input, sort) = self.top(id)?;
        let padded = q.call(input) == "ADDMISSINGITEMS";
        let list = q.call(input) == "FILTER";
        let (core, c) = if list {
            self.list(input)?
        } else if padded {
            let args = q.args(input);
            let pos = args
                .iter()
                .position(|&a| q.call(self.resolve(a)) == "SUMMARIZECOLUMNS")
                .ok_or_else(|| q.unknown(input, "Missing padded core."))?;
            let core = self.resolve(args[pos]);
            let c = self.summary(core, false)?;
            if pos != c.keys.len()
                || args.len() != 2 * pos + 1 + c.filters.len()
                || args[..pos]
                    .iter()
                    .chain(&args[pos + 1..2 * pos + 1])
                    .map(|&a| self.column(a))
                    .collect::<Result<Vec<_>>>()?
                    != [c.keys.as_slice(), c.keys.as_slice()].concat()
                || !args[2 * pos + 1..]
                    .iter()
                    .map(|&a| self.resolve(a))
                    .eq(c.filters.iter().copied())
            {
                return Err(q.unknown(input, "ADDMISSINGITEMS changed grouping or filter lineage."));
            }
            (core, c)
        } else {
            (input, self.summary(input, false)?)
        };
        let mut expected: Order = c.keys.iter().rev().map(|s| (s.clone(), true)).collect();
        if !padded && !list && sort.len() == 2 && c.projections.iter().any(|(n, _)| *n == sort[0].0)
        {
            expected.insert(0, (sort[0].0.clone(), false))
        }
        if !c.secondary.is_empty()
            || c.keys.is_empty()
            || (padded && !self.month(&c.keys[0]))
            || (c.keys.len() == 2 && (!self.pair(&c.keys) || (!padded && !list)))
            || sort != expected
            || self.order(eval)? != sort
        {
            return Err(q.unknown(
                id,
                "Window needs the tested ordering with all grouping keys and matching ORDER BY.",
            ));
        }
        Ok((core, c, padded, list))
    }
    fn matrix(&self, join: Id, evals: &[Id]) -> Result<(Id, Core)> {
        let q = self.q;
        let fail = || {
            q.unknown(
                join,
                "Cannot establish ordered matrix prefixes and ColumnIndex mapping.",
            )
        };
        let [first, second] = evals else {
            return Err(fail());
        };
        let [rows, sub] = q.args(join)[..] else {
            return Err(fail());
        };
        let args = self.call(sub, "SUBSTITUTEWITHINDEX")?;
        let [core, index, columns, sort @ ..] = args.as_slice() else {
            return Err(fail());
        };
        let core = self.resolve(*core);
        let c = self.summary(core, false)?;
        let columns = self.resolve(*columns);
        if c.secondary.is_empty()
            || !self.literal(*index)
            || q.name(*index) != "ColumnIndex"
            || self.resolve(q.bindings.syntax.expression(*first).ok_or_else(fail)?) != columns
        {
            return Err(fail());
        }
        for (window, keys, eval, secondary) in [
            (columns, &c.secondary, *first, true),
            (self.resolve(rows), &c.keys, *second, false),
        ] {
            let (base, order) = self.top(window)?;
            let summary = self.call(base, "SUMMARIZE")?;
            let Some((&from, cols)) = summary.split_first() else {
                return Err(fail());
            };
            let mut expected: Order = keys
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [(p[1].clone(), secondary), (p[0].clone(), true)])
                .collect();
            if self.resolve(from) != core
                || cols
                    .iter()
                    .map(|&a| self.key(a))
                    .collect::<Result<Vec<_>>>()?
                    != *keys
                || order != expected
            {
                return Err(fail());
            }
            if secondary {
                if self.sorts(sub, sort, true)? != order {
                    return Err(fail());
                }
            } else {
                expected.push(("[ColumnIndex]".into(), true))
            }
            if self.order(eval)? != expected {
                return Err(fail());
            }
        }
        Ok((core, c))
    }
}

pub(super) fn recognize(model: &Model, q: &Body<'_>, root: Id, cell: &Cell) -> Result<Visual> {
    let shape = Shape {
        q,
        model,
        used: RefCell::default(),
        measures: RefCell::default(),
    };
    let tree = &q.bindings.syntax;
    let evals: Vec<_> = q
        .children(root)
        .filter(|&id| q.kind(id) == N::EvaluateStatement)
        .collect();
    let target = cell.result_set as usize;
    if !(1..=2).contains(&evals.len()) || target >= evals.len() {
        return Err(q.reject(
            root,
            "probe-result",
            "Expected an explicit existing result ordinal in a one- or two-result visual.",
        ));
    }
    let tables = evals
        .iter()
        .map(|&id| {
            tree.expression(id)
                .map(|e| shape.resolve(e))
                .ok_or_else(|| q.unknown(id, "Missing result expression."))
        })
        .collect::<Result<Vec<_>>>()?;
    let matrix = q.call(*tables.last().unwrap()) == "NATURALLEFTOUTERJOIN";
    let mut selected = None;
    let mut partial = false;
    for (i, &table) in tables.iter().enumerate() {
        if matrix && i == 0 {
            continue;
        }
        let (core, c, padded, list) = match q.call(table) {
            "SUMMARIZECOLUMNS" if i == 0 => {
                let c = shape.summary(table, false)?;
                if !c.keys.is_empty() || !c.ignored || !shape.order(evals[i])?.is_empty() {
                    return Err(q.unknown(
                        table,
                        "Only an all-ignored card or title is supported without a window.",
                    ));
                }
                (table, c, false, false)
            }
            "TOPN" if i + 1 == tables.len() => shape.window(table, evals[i])?,
            "NATURALLEFTOUTERJOIN" => {
                let (core, c) = shape.matrix(table, &evals)?;
                (core, c, false, false)
            }
            _ => return Err(q.unknown(table, "Unknown visual result or composition.")),
        };
        if list && tables.len() != 1 {
            return Err(q.unknown(table, "List windows must be single-result."));
        }
        partial |= c.partial;
        if i == target {
            let value = c
                .projections
                .iter()
                .find(|(n, _)| n == &cell.column)
                .ok_or_else(|| {
                    q.reject(
                        core,
                        "probe-projection",
                        "No unique direct measure with that output label.",
                    )
                })?
                .1;
            let insert = tree
                .delimiters(core)
                .ok_or_else(|| q.unknown(core, "No insertion point."))?
                .1
                .start as usize;
            selected = Some(Visual {
                result: i,
                count: tables.len(),
                keys: c.keys,
                secondary: c.secondary,
                measures: vec![],
                target: value,
                insert,
                padded,
                list,
                partial: false,
            });
        }
    }
    for section in q
        .children(root)
        .filter(|&id| q.kind(id) == N::DefineSection)
    {
        for id in tree.declarations(section) {
            match q.kind(id) {
                N::QueryVariableDefinition if shape.used.borrow().contains(&id) => (),
                N::MeasureDefinition => (),
                _ => return Err(q.unknown(id, "Unexpected or unaccounted query definition.")),
            }
        }
    }
    let mut visual = selected
        .ok_or_else(|| q.unknown(root, "Matrix measures are in the second result only."))?;
    visual.measures = shape.measures.into_inner();
    visual.partial = partial;
    Ok(visual)
}
