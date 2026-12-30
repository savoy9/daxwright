//! Follow a projected expression through the table operators that return it.
use super::*;

pub(super) struct Visual {
    pub result: usize,
    pub count: usize,
    pub evaluate: usize,
    pub keys: Vec<String>,
    pub secondary: Vec<String>,
    pub axis: usize,
    pub unordered: Option<Axis>,
    pub index: String,
    pub target: Id,
    pub insert: usize,
    pub carry: Vec<usize>,
    pub constructor: Option<std::ops::Range<usize>>,
    pub member: Option<Member>,
    pub padded: bool,
    pub ignored: bool,
    pub partial: Option<Partial>,
    pub filters: Vec<Id>,
    pub grouping: Option<Grouping>,
    pub matrix: bool,
}

// The visual splits a filter at some grain. Only a direct, bound pair
// with an unambiguous cell address can be classified more precisely.
pub(super) enum Partial {
    Unknown,
    Intact,
    Split([Target; 2]),
}

pub(super) struct Member {
    pub expression: String,
    pub value: Option<dax_contract::Value>,
}

pub(super) struct Axis {
    pub heads: String,
    pub sort: Vec<(String, String, bool)>,
    pub order: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Grouping {
    // Columns in a ROLLUPGROUP share one flag. A plain key never rolls up.
    pub columns: Vec<(String, Id, Option<String>)>,
    pub rollups: Vec<Vec<String>>,
    pub aliases: std::collections::HashMap<String, String>,
    pub summary_filters: Vec<Id>,
    pub calculations: Vec<Id>,
    level_filter: bool,
}

impl Grouping {
    pub fn partial_input(&self, model: &Model, b: &Body<'_>, table: Id) -> bool {
        !self.columns.is_empty()
            && b.preorder(table).any(|id| {
                matches!(b.call(id), "CALCULATETABLE" | "CALCULATE")
                    && self.partial_context(model, b, b.args(id).get(1..).unwrap_or_default())
            })
    }

    pub fn partial_context(&self, model: &Model, b: &Body<'_>, filters: &[Id]) -> bool {
        let trace = Trace {
            q: b,
            model,
            evals: vec![],
            remaining: std::cell::Cell::new(10_000),
        };
        filters.iter().any(|&f| trace.partial(f, self, 0))
    }

    pub(super) fn split<'a>(&self, tuple: impl IntoIterator<Item = &'a String>) -> bool {
        let level = |key: &String| {
            self.columns
                .iter()
                .find(|(name, ..)| name == key)
                .map(|(_, _, flag)| flag)
        };
        let mut levels = tuple.into_iter().map(level);
        levels
            .next()
            .is_some_and(|first| levels.any(|other| other != first))
    }
}

#[derive(Clone)]
struct Projection {
    name: String,
    core: Id,
    value: Id,
    carry: Vec<Id>,
    padded: bool,
}

#[derive(Default)]
struct Table {
    filters: Vec<Id>,
    keys: Vec<String>,
    grouping: Option<Grouping>,
    matrix: bool,
    projections: Vec<Projection>,
    partial: bool,
    secondary: Vec<String>,
    axis: usize,
    unordered: Option<Axis>,
    index: String,
}

struct Trace<'a> {
    q: &'a Body<'a>,
    model: &'a Model,
    evals: Vec<Id>,
    remaining: std::cell::Cell<usize>,
}

fn label(name: &str) -> String {
    if name.ends_with(']') {
        let tree = dax_core::parse(name, dax_core::ParseOptions::default());
        if tree.diagnostics().next().is_none()
            && let Some(reference) = tree.references(name).next()
            && tree.trimmed_span(reference.node).text(name) == name
            && let Some(table) = reference.qualifier
        {
            return format!("{table}[{}]", reference.name);
        }
    }
    format!("[{name}]")
}

impl Trace<'_> {
    fn selected_grain(&self, table: &Table, p: &Projection, cell: &Cell) -> Option<Partial> {
        let q = self.q;
        let grouping = table.grouping.as_ref()?;
        let [filter] = table.filters.as_slice() else {
            return None;
        };
        if grouping.level_filter
            || q.call(p.core) != "SUMMARIZECOLUMNS"
            || !q.args(p.core).contains(filter)
            || !p.carry.is_empty()
            || p.padded
            || self
                .model
                .tables
                .iter()
                .any(|t| t.calculation_group.is_some())
        {
            return None;
        }
        let filter = self.resolve(*filter).ok()?;
        let [_, a, b] = q.args(filter)[..] else {
            return None;
        };
        if q.call(filter) != "TREATAS"
            || !matches!((q.target(a), q.target(b)),
                (Some(Target::Column { table: x, .. }), Some(Target::Column { table: y, .. })) if x == y)
        {
            return None;
        }
        let pair = [q.target(a)?.clone(), q.target(b)?.clone()];
        let mut grouped = 0;
        for (key, col, flag) in &grouping.columns {
            if !matches!(q.target(*col), Some(Target::Column { .. })) {
                return None;
            }
            let value = cell.row.get(key)?;
            if let Some(f) = flag {
                match cell.row.get(f)? {
                    dax_contract::Value::Boolean(false) => (),
                    dax_contract::Value::Boolean(true) if *value == dax_contract::Value::Blank => {
                        continue;
                    }
                    _ => return None,
                }
            }
            grouped += usize::from(pair.contains(q.target(*col)?));
        }
        Some(if grouped == 1 {
            Partial::Split(pair)
        } else {
            Partial::Intact
        })
    }

    fn resolve(&self, mut id: Id) -> Result<Id> {
        let q = self.q;
        let tree = &q.bindings.syntax;
        for _ in 0..64 {
            let next = match (q.kind(id), q.target(id)) {
                (_, Some(Target::Variable(d))) => tree.declaration(*d).and_then(|d| d.initializer),
                (N::VariableExpression, _) => tree.return_expression(id),
                (N::ParenthesizedExpression | N::EvaluateStatement, _) => tree.expression(id),
                _ => return Ok(id),
            };
            id = next.ok_or_else(|| q.unknown(id, "Missing table expression."))?;
        }
        Err(q.unknown(id, "Cyclic or too deep table definition."))
    }

    fn key(&self, id: Id) -> Result<String> {
        if let Some(Target::Column { table, name }) = self.q.target(id) {
            Ok(format!("{table}[{name}]"))
        } else if self.q.kind(id) == N::BracketedName {
            Ok(label(&self.q.name(id)))
        } else {
            Err(self.q.unknown(id, "Cannot identify a grouping column."))
        }
    }

    fn literal(&self, id: Id) -> bool {
        self.q.kind(id) == N::LiteralExpression && self.q.raw(id).starts_with('"')
    }

    fn projection(&self, core: Id, name: String, value: Id) -> Projection {
        Projection {
            name,
            core,
            value,
            carry: vec![],
            padded: false,
        }
    }

    fn named(&self, id: Id, args: &[Id], mut table: Table) -> Result<Table> {
        let q = self.q;
        let select = q.call(id) == "SELECTCOLUMNS";
        let mut output = if select {
            Table {
                grouping: table.grouping.take(),
                ..Default::default()
            }
        } else {
            std::mem::take(&mut table)
        };
        output.partial |= table.partial;
        output.filters.append(&mut table.filters);
        let mut aliases = std::collections::HashMap::new();
        let matrix = select && !table.secondary.is_empty();
        let mut retained = HashSet::new();
        let (pairs, rest) = args.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(q.unknown(id, "Expected name and expression pairs."));
        }
        for &[alias, expr] in pairs {
            if !self.literal(alias) {
                return Err(q.unknown(alias, "Expected a literal projection name."));
            }
            let name = label(&q.name(alias));
            if select && let Ok(key) = self.key(expr) {
                if matrix && key.eq_ignore_ascii_case(&table.index) {
                    if !output.index.is_empty() {
                        return Err(q.unknown(id, "Ambiguous projected matrix index."));
                    }
                    output.index = name;
                    continue;
                }
                if let Some(source) = table.keys.iter().find(|k| k.eq_ignore_ascii_case(&key)) {
                    if matrix && !retained.insert(source) {
                        return Err(q.unknown(id, "Repeated projected matrix key."));
                    }
                    if let Some(grouping) = &output.grouping {
                        let original = grouping.aliases.get(source).unwrap_or(source);
                        aliases.insert(name.clone(), original.clone());
                    }
                    output.keys.push(name);
                    continue;
                }
                if let Some(source) = table
                    .projections
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(&key))
                {
                    let mut p = source.clone();
                    p.name = name;
                    p.carry.push(id);
                    output.projections.push(p);
                    continue;
                }
            }
            let value = match q.args(expr).as_slice() {
                [inner] if q.call(expr) == "IGNORE" => *inner,
                _ => expr,
            };
            output.projections.push(self.projection(id, name, value));
        }
        if matrix {
            if retained.len() != table.keys.len() || output.index.is_empty() {
                return Err(q.unknown(id, "Matrix projection lost a row key or index."));
            }
            output.matrix = table.matrix;
            output.secondary = table.secondary;
            output.axis = table.axis;
            output.unordered = table.unordered;
            if let Some(grouping) = &output.grouping {
                for key in &output.secondary {
                    if let Some(source) = grouping.aliases.get(key) {
                        aliases.insert(key.clone(), source.clone());
                    }
                }
            }
        }
        if select && let Some(grouping) = &mut output.grouping {
            grouping.aliases = aliases;
        }
        Ok(output)
    }

    // A filter with unknown lineage cannot certify iterator rows. It does
    // not prevent scalar replay in the untouched grouping context.
    fn partial(&self, filter: Id, grouping: &Grouping, depth: usize) -> bool {
        let Ok(id) = self.resolve(filter) else {
            return true;
        };
        let args = self.q.args(id);
        let tuple: Vec<_> = match (self.q.call(id), args.as_slice()) {
            ("REMOVEFILTERS" | "USERELATIONSHIP" | "CROSSFILTER" | "ALLEXCEPT", _) => return false,
            (_, [col, ..])
                if lookup(self.q.call(id))
                    .is_some_and(|f| f.filter_effect() == dax_semantics::FilterEffect::DateSet)
                    && matches!(self.q.target(*col), Some(Target::Column { .. })) =>
            {
                return false;
            }
            ("TREATAS", [_, cols @ ..]) | ("ALL", cols)
                if !cols.is_empty()
                    && cols
                        .iter()
                        .all(|&c| matches!(self.q.target(c), Some(Target::Column { .. }))) =>
            {
                cols.iter().map(|&c| self.key(c).unwrap()).collect()
            }
            ("FILTER" | "KEEPFILTERS" | "NONVISUAL", [input, ..]) if depth < 64 => {
                return self.partial(*input, grouping, depth + 1);
            }
            _ if matches!(
                self.q.kind(id),
                N::BinaryExpression | N::MembershipExpression
            ) =>
            {
                self.q
                    .preorder(id)
                    .filter(|&c| matches!(self.q.target(c), Some(Target::Column { .. })))
                    .map(|c| self.key(c).unwrap())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect()
            }
            _ => match self.table(id, depth + 1) {
                Ok(t)
                    if !t.partial
                        && t.projections.is_empty()
                        && t.keys.iter().all(|k| !k.starts_with('[')) =>
                {
                    t.keys
                }
                _ => return true,
            },
        };
        grouping.split(&tuple)
    }

    fn summary(&self, id: Id, args: &[Id], depth: usize) -> Result<Table> {
        let q = self.q;
        let mut table = Table::default();
        let mut filters = vec![];
        let mut grouping = Grouping::default();
        let split = args
            .iter()
            .position(|&a| self.literal(a))
            .unwrap_or(args.len());
        for &a in &args[..split] {
            if q.call(a) == "ROLLUPADDISSUBTOTAL" {
                let levels = q.args(a);
                let mut i = 0;
                let mut flags = vec![];
                while i < levels.len() {
                    let level = levels[i];
                    if let Some(&flag) = levels.get(i + 1).filter(|&&f| self.literal(f)) {
                        let flag = label(&q.name(flag));
                        let cols = if q.call(level) == "ROLLUPGROUP" {
                            q.args(level)
                        } else {
                            vec![level]
                        };
                        for col in cols {
                            let name = self.key(col)?;
                            grouping
                                .columns
                                .push((name.clone(), col, Some(flag.clone())));
                            table.keys.push(name);
                        }
                        flags.push(flag.clone());
                        table.keys.push(flag);
                        i += 2;
                    } else {
                        grouping.level_filter = true;
                        filters.push(level);
                        i += 1;
                    }
                }
                grouping.rollups.push(flags);
            } else if matches!(q.target(a), Some(Target::Column { .. }))
                || q.kind(a) == N::BracketedName
            {
                let name = self.key(a)?;
                grouping.columns.push((name.clone(), a, None));
                table.keys.push(name);
            } else {
                filters.push(a);
            }
        }
        table.partial = filters.iter().any(|&f| self.partial(f, &grouping, depth));
        // Outer CALCULATETABLE filters apply before any output renames.
        grouping.summary_filters = filters.clone();
        table.grouping = Some(grouping);
        table.filters = filters;
        self.named(id, &args[split..], table)
    }

    fn table(&self, input: Id, depth: usize) -> Result<Table> {
        let q = self.q;
        let id = self.resolve(input)?;
        if depth > 64 || self.remaining.get() == 0 {
            return Err(q.unknown(id, "Cyclic or too deep table path."));
        }
        self.remaining.set(self.remaining.get() - 1);
        let args = q.args(id);
        let trace = |arg| self.table(arg, depth + 1);
        match (q.call(id), args.as_slice()) {
            ("SUMMARIZECOLUMNS", _) => self.summary(id, &args, depth),
            ("SUMMARIZE", [from, cols @ ..]) => {
                let mut table = self.summary(id, cols, depth)?;
                if !table.projections.is_empty()
                    && let Some(grouping) = &table.grouping
                {
                    table.filters.push(*from);
                    table.partial |= self.partial_source(*from, grouping, depth);
                }
                Ok(table)
            }
            ("ROW", _) => self.named(id, &args, Table::default()),
            ("ADDCOLUMNS" | "SELECTCOLUMNS", [from, pairs @ ..]) => {
                self.named(id, pairs, trace(*from)?)
            }
            ("CALCULATETABLE", [from, filters @ ..]) => {
                let mut t = trace(*from)?;
                if let Some(grouping) = &mut t.grouping {
                    t.partial |= filters.iter().any(|&f| self.partial(f, grouping, depth));
                    grouping.calculations.push(id);
                }
                t.filters.extend_from_slice(filters);
                Ok(t)
            }
            ("TOPN", [_, from, ..]) | ("FILTER" | "KEEPFILTERS", [from, ..]) => trace(*from),
            ("ADDMISSINGITEMS", _) => {
                let from = args
                    .iter()
                    .find(|&&a| !matches!(q.target(a), Some(Target::Column { .. })))
                    .ok_or_else(|| q.unknown(id, "Missing input to ADDMISSINGITEMS."))?;
                let mut table = trace(*from)?;
                for p in &mut table.projections {
                    p.padded = true;
                }
                Ok(table)
            }
            ("VALUES" | "DISTINCT" | "ALL", [col])
                if matches!(q.target(*col), Some(Target::Column { .. })) =>
            {
                Ok(Table {
                    keys: vec![self.key(*col)?],
                    ..Default::default()
                })
            }
            ("NATURALLEFTOUTERJOIN", [left, right]) => {
                self.matrix(id, *left, self.resolve(*right)?, depth)
            }
            _ if q.kind(id) == N::TableConstructorExpression => {
                let mut items = q.bindings.syntax.elements(id);
                if let Some(value) = items.next()
                    && items.next().is_none()
                    && q.kind(value) != N::RowConstructorExpression
                {
                    Ok(Table {
                        projections: vec![self.projection(id, label("Value"), value)],
                        ..Default::default()
                    })
                } else {
                    Err(q.reject(id, "probe-constructor", "Need a direct constructor with one identifiable expression in the selected column."))
                }
            }
            _ => {
                if let Some(Target::Table(name)) = q.target(id)
                    && let Some(t) = self.model.tables.iter().find(|t| &t.name == name)
                {
                    return Ok(Table {
                        keys: t
                            .columns
                            .iter()
                            .map(|c| format!("{name}[{}]", c.name))
                            .collect(),
                        ..Default::default()
                    });
                }
                Err(q.unknown(
                    id,
                    "Cannot trace the projected column through this table operator.",
                ))
            }
        }
    }

    fn partial_source(&self, input: Id, grouping: &Grouping, depth: usize) -> bool {
        let Ok(id) = self.resolve(input) else {
            return true;
        };
        if depth >= 64 {
            return true;
        }
        match (self.q.call(id), self.q.args(id).as_slice()) {
            ("CALCULATETABLE" | "FILTER", [from, filters @ ..]) => {
                filters
                    .iter()
                    .any(|&f| self.partial(f, grouping, depth + 1))
                    || self.partial_source(*from, grouping, depth + 1)
            }
            ("KEEPFILTERS", [from]) => self.partial_source(*from, grouping, depth + 1),
            (_, _) if matches!(self.q.target(id), Some(Target::Table(_))) => false,
            _ => self.partial(id, grouping, depth + 1),
        }
    }

    fn matrix(&self, join: Id, left: Id, sub: Id, depth: usize) -> Result<Table> {
        let q = self.q;
        let fail = || q.unknown(join, "Cannot establish an ordered, lossless matrix index.");
        let args = q.args(sub);
        let [core, index, columns, sort @ ..] = args.as_slice() else {
            return Err(fail());
        };
        if q.call(sub) != "SUBSTITUTEWITHINDEX"
            || !self.literal(*index)
            || sort.is_empty()
            || !sort.len().is_multiple_of(2)
        {
            return Err(fail());
        }
        let columns = self.resolve(*columns)?;
        let tree = &q.bindings.syntax;
        let mut terms = vec![];
        let mut sorted = HashSet::new();
        for &[key, dir] in sort.as_chunks::<2>().0 {
            let asc = match q.raw(dir).to_ascii_uppercase().as_str() {
                "ASC" | "1" => true,
                "DESC" | "0" => false,
                _ => return Err(fail()),
            };
            let name = self.key(key)?;
            if !sorted.insert(name.clone()) {
                return Err(fail());
            }
            terms.push((name, q.raw(key).to_owned(), asc));
        }
        let mut unsorted = None;
        let ordered_axis = self.evals.iter().position(|&eval| {
            if self.resolve(eval) != Ok(columns) {
                return false;
            }
            let mut order = tree.order_by_items(eval).peekable();
            if order.peek().is_none() {
                unsorted.get_or_insert(eval);
                return false;
            }
            terms.iter().all(|(name, _, asc)| {
                let Some(item) = order.next().and_then(|id| tree.order_by_item(id)) else {
                    return false;
                };
                let ascending = item.direction_token.is_none_or(|t| {
                    tree.tokens[t.index()]
                        .value_text(q.text)
                        .eq_ignore_ascii_case("asc")
                });
                self.key(item.expression).as_ref() == Ok(name) && *asc == ascending
            }) && order.next().is_none()
        });
        let core = self.resolve(*core)?;
        let mut table = self.table(core, depth + 1)?;
        // Each axis must be a projection of this same core. An unrelated
        // left table can contribute a lookalike alias or an unevaluated row.
        let axis_keys = |input| {
            let mut id = self.resolve(input)?;
            if self.q.call(id) == "TOPN" {
                id = self.resolve(*self.q.args(id).get(1).ok_or_else(fail)?)?;
            }
            let args = q.args(id);
            let (source, keys) = args.split_first().ok_or_else(fail)?;
            if q.call(id) != "SUMMARIZE" || self.resolve(*source)? != core || keys.is_empty() {
                return Err(fail());
            }
            keys.iter()
                .map(|&a| self.key(a))
                .collect::<Result<Vec<_>>>()
        };
        let heads = axis_keys(columns)?;
        if sorted.len() != heads.len()
            || !heads
                .iter()
                .all(|k| sorted.contains(k) && table.keys.contains(k))
        {
            return Err(fail());
        }
        let ordered = table.keys.iter().filter(|k| sorted.contains(*k)).eq(&heads);
        table.keys.retain(|k| !sorted.contains(k));
        if axis_keys(left)? != table.keys {
            return Err(fail());
        }
        if ordered
            && q.call(core) == "SUMMARIZECOLUMNS"
            && let Some(grouping) = &table.grouping
            && !grouping.level_filter
            && grouping.columns.iter().all(|(key, id, flag)| {
                matches!(q.target(*id), Some(Target::Column { .. }))
                    && flag
                        .as_ref()
                        .is_none_or(|f| sorted.contains(f) == sorted.contains(key))
            })
        {
            table.matrix = true;
        }
        table.secondary = heads;
        if let Some(axis) = ordered_axis {
            table.axis = axis;
        } else {
            let eval = unsorted.ok_or_else(fail)?;
            table.axis = self
                .evals
                .iter()
                .position(|&e| e == eval)
                .ok_or_else(fail)?;
            table.unordered = Some(Axis {
                heads: q.raw(tree.expression(eval).ok_or_else(fail)?).into(),
                sort: terms,
                order: vec![],
            });
        }
        table.index = label(&q.name(*index));
        Ok(table)
    }
}

pub(super) fn recognize(model: &Model, q: &Body<'_>, root: Id, cell: &Cell) -> Result<Visual> {
    let trace = Trace {
        q,
        model,
        remaining: std::cell::Cell::new(10_000),
        evals: q
            .children(root)
            .filter(|&id| q.kind(id) == N::EvaluateStatement)
            .collect(),
    };
    let result = cell.result_set as usize;
    let eval = trace
        .evals
        .get(result)
        .ok_or_else(|| q.reject(root, "probe-result", "No such result ordinal."))?;
    let tree = &q.bindings.syntax;
    let mut member = None;
    let table = if let Some(id) = tree.expression(*eval)
        && q.kind(id) == N::TableConstructorExpression
        && (tree.elements(id).nth(1).is_some()
            || tree
                .elements(id)
                .any(|n| q.kind(n) == N::RowConstructorExpression))
    {
        let mut rows = tree
            .elements(id)
            .map(|row| {
                if q.kind(row) == N::RowConstructorExpression {
                    tree.elements(row).collect::<Vec<_>>()
                } else {
                    vec![row]
                }
            })
            .peekable();
        let fail = || {
            q.reject(
                id,
                "probe-constructor",
                "Need exactly one nonliteral expression in the selected constructor column.",
            )
        };
        let width = rows.peek().ok_or_else(fail)?.len();
        let col = (0..width)
            .position(|i| {
                cell.column
                    == if width == 1 {
                        label("Value")
                    } else {
                        label(&format!("Value{}", i + 1))
                    }
            })
            .ok_or_else(fail)?;
        let mut selected = None;
        for row in rows {
            if row.len() != width {
                return Err(fail());
            }
            let value = row[col];
            if q.kind(value) != N::LiteralExpression && selected.replace(value).is_some() {
                return Err(fail());
            }
        }
        let value = selected.ok_or_else(fail)?;
        member = Some(Member {
            expression: q.raw(value).into(),
            value: None,
        });
        Table {
            projections: vec![trace.projection(id, cell.column.clone(), value)],
            ..Default::default()
        }
    } else {
        trace.table(*eval, 0)?
    };
    let mut names = HashSet::new();
    if !table
        .keys
        .iter()
        .chain(&table.secondary)
        .chain((!table.index.is_empty()).then_some(&table.index))
        .chain(table.projections.iter().map(|p| &p.name))
        .all(|n| names.insert(n.to_lowercase()))
    {
        return Err(q.unknown(*eval, "Ambiguous output labels."));
    }
    let p = table
        .projections
        .iter()
        .find(|p| p.name == cell.column)
        .ok_or_else(|| {
            q.reject(
                *eval,
                "probe-projection",
                "No projected expression with that output label.",
            )
        })?;
    let insert = |id| {
        q.bindings
            .syntax
            .delimiters(id)
            .map(|d| d.1.start as usize)
            .ok_or_else(|| q.unknown(id, "No insertion point."))
    };
    let partial = table.partial.then(|| {
        trace
            .selected_grain(&table, p, cell)
            .unwrap_or(Partial::Unknown)
    });
    Ok(Visual {
        result,
        count: trace.evals.len(),
        evaluate: q.range(*eval).start,
        keys: table.keys,
        secondary: table.secondary,
        axis: table.axis,
        unordered: table.unordered,
        index: table.index,
        target: p.value,
        insert: insert(p.core)?,
        carry: p.carry.iter().copied().map(insert).collect::<Result<_>>()?,
        constructor: (q.kind(p.core) == N::TableConstructorExpression).then(|| q.range(p.core)),
        member,
        padded: p.padded,
        ignored: q.call(p.core) == "SUMMARIZECOLUMNS",
        partial,
        filters: table.filters,
        grouping: table.grouping,
        matrix: table.matrix,
    })
}
