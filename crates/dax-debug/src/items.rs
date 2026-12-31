//! A calculation item applies to a call, not to every measure in its body.
//! Observe the selection in the caller, then check it again in each replay.
use super::*;
use context::Frame;
use dax_contract::{ResultSet, Value};
use dax_model::{DataType, Table};
use std::rc::Rc;

mod scalar;

const MAX_SELECTION_COLUMNS: usize = 128;
const VISUAL_SELECTION: usize = usize::MAX;

pub(super) struct Call {
    pub start: usize,
    pub end: usize,
    pub depth: usize,
    pub table: String,
    pub reference: String,
    pub identity: Option<String>,
}

impl Call {
    fn in_row(&self, a: &Analysis) -> bool {
        a.frames[self.start][..self.depth]
            .iter()
            .any(|f| matches!(f, Frame::Rows(_)))
    }

    fn closed_context(&self, a: &Analysis, model: &Model) -> bool {
        let mut surrounding = "1".to_string();
        for frame in a.frames[self.start][..self.depth].iter().rev() {
            match frame {
                Frame::Function(_) => return false,
                Frame::Rows(source) => {
                    if !source.parent() || self.identity.is_none() {
                        return false;
                    }
                    surrounding = source.selection(&surrounding);
                }
                Frame::Surround(before, after) => {
                    surrounding = format!("{before}{surrounding}{after}")
                }
                _ => (),
            }
        }
        scalar::closed(model, &surrounding)
    }
}

pub(super) struct Channels {
    pub table: String,
    pub original: String,
    pub value: String,
    pub root: String,
    pub rebuilt: String,
    pub guard: String,
    pub row: Option<RowStep>,
    pub visual_seed: Option<(String, String)>,
    seed: Seed,
}

pub(super) enum RowStep {
    Application,
    Lower(String, String),
    Body,
}

pub(super) struct Consumed {
    pub value: String,
    pub application: Option<String>,
    pub guard: String,
    pub body: String,
    pub seed: String,
    pub filter: Option<String>,
    pub lower: Option<LowerItem>,
}

pub(super) struct LowerItem {
    pub outer_group: String,
    pub operator: String,
    pub operand: String,
    pub seed: String,
}

impl Consumed {
    pub fn context(&self, expr: &str) -> String {
        let body = format!("CALCULATE({expr})");
        match &self.filter {
            Some(filter) => format!("CALCULATE({body},{filter})"),
            None => body,
        }
    }
}

#[derive(Clone)]
enum Seed {
    Expression(String),
    Name,
    Format,
}

impl Channels {
    pub fn row_check(&self, prefix: &str, seed: &str) -> String {
        // DAX == alone treats equal integers, currency and doubles alike.
        let tag = |expr| rows::encode(prefix, expr, None);
        format!(
            r#"IF(CALCULATE({}) && ({})==7,
                VAR {prefix}actual = ({})
                RETURN IF({prefix}actual<>"X" && EXACT({prefix}actual,({})) && EXACT({prefix}actual,({})),1,-1),-1)"#,
            self.guard,
            self.sentinel(seed),
            tag(&self.original),
            tag(&self.root),
            tag(&self.rebuilt)
        )
    }

    pub fn sentinel(&self, name: &str) -> String {
        let expected = match &self.seed {
            Seed::Expression(s) => s.clone(),
            Seed::Name => literal(name),
            Seed::Format => "BLANK()".into(),
        };
        format!("IF([{name}]==({expected}),7,-1)")
    }
}

fn literal(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn groups(model: &Model) -> impl Iterator<Item = &Table> {
    model
        .tables
        .iter()
        .filter(|t| t.calculation_group.is_some())
}

fn key(t: &Table) -> Option<String> {
    let column = t.columns.iter().find(|c| {
        c.source_column
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Name"))
    })?;
    Some(format!(
        "{}{}",
        dax_core::quote_table_name(&t.name),
        dax_core::quote_bracketed_name(&column.name)
    ))
}

impl Analysis {
    // A row candidate is not a cell-wide assertion. The replay verifies it
    // after context transition on every reached row.
    pub(super) fn selection_plan(&self, model: &Model) -> Option<replay::Plan<'_>> {
        if self.guard.is_empty() || !self.visual.ignored {
            return None;
        }
        let selectors = groups(model)
            .map(|t| {
                Some(format!(
                    "IF(ISCROSSFILTERED({}),SELECTEDVALUE({}))",
                    dax_core::quote_table_name(&t.name),
                    key(t)?
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        let mut projections = String::new();
        let mut probes = vec![];
        // An inline iterator can change the selection at the call. Its
        // outer constant measure still runs in the unmodified visual.
        if self.calls.iter().any(|call| {
            call.in_row(self)
                && matches!(
                    self.frames[call.start].first(),
                    Some(Frame::Measure { table: None, .. })
                )
        }) && selectors.len() * 2 <= MAX_SELECTION_COLUMNS
        {
            let mut labels = vec![];
            for (i, selector) in selectors.iter().enumerate() {
                let alias = format!("{}visual{i}", self.prefix);
                projections.push_str(&format!(",\"{alias}\",IGNORE({selector})"));
                labels.push(format!("[{alias}]"));
            }
            probes.push(replay::Binding {
                at: VISUAL_SELECTION,
                labels,
            });
        }
        for call in self
            .calls
            .iter()
            .take(MAX_SELECTION_COLUMNS / selectors.len() - probes.len())
        {
            if self.nodes[call.start].refusal.is_some() || !call.closed_context(self, model) {
                continue;
            }
            let mut labels = vec![];
            for (i, selector) in selectors.iter().enumerate() {
                let mut expr = format!("CALCULATE({selector})");
                for frame in self.frames[call.start][..call.depth].iter().rev() {
                    match frame {
                        Frame::Surround(before, after) => expr = format!("{before}{expr}{after}"),
                        Frame::Measure { table: Some(_), .. } => {
                            expr = format!("CALCULATE({expr})")
                        }
                        Frame::Rows(source) => expr = source.selection(&expr),
                        _ => (),
                    }
                }
                let alias = format!("{}item{}_{}", self.prefix, call.start, i);
                projections.push_str(&format!(",\"{alias}\",IGNORE({expr})"));
                labels.push(format!("[{alias}]"));
            }
            probes.push(replay::Binding {
                at: call.start,
                labels,
            });
        }
        (!probes.is_empty()).then(|| self.project(String::new(), projections, probes, 0))
    }

    pub(super) fn selections<'a>(
        &self,
        base: &[ResultSet],
        sets: &'a [ResultSet],
        row: usize,
        plan: &replay::Plan<'_>,
    ) -> Result<Vec<(usize, Vec<&'a str>)>> {
        plan.verified(base, sets)?
            .into_iter()
            .map(|(b, columns)| {
                let names = columns
                    .into_iter()
                    .map(|i| match &sets[self.visual.result].rows[row][i] {
                        Value::String(s) if !s.is_empty() => Ok(s.as_str()),
                        Value::Blank => Ok(""),
                        _ => Err(error(
                            "probe-calculation-context",
                            "Expected a calculation item name or blank.",
                        )),
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok((b.at, names))
            })
            .collect()
    }
}

fn selected(b: &Body<'_>, id: Id) -> bool {
    b.call(id) == "SELECTEDMEASURE" && b.args(id).is_empty()
}

pub(super) fn operator<'a>(b: &'a Body<'_>, id: Id) -> Option<&'a str> {
    let syntax = &b.bindings.syntax;
    let token = syntax.children(id).iter().find_map(|c| c.token())?;
    let span = syntax.tokens[token.index()].span;
    Some(&b.text[span.start as usize..span.end() as usize])
}

fn period(model: &Model, b: &Body<'_>, filter: Id) -> bool {
    let args = b.args(filter);
    let date = match (b.call(filter), args.as_slice()) {
        ("DATESYTD" | "DATESQTD" | "DATESMTD" | "SAMEPERIODLASTYEAR", [date]) => *date,
        ("DATEADD", [date, offset, unit])
            if b.raw(*offset) == "-1"
                && matches!(
                    b.raw(*unit).to_ascii_uppercase().as_str(),
                    "DAY" | "MONTH" | "QUARTER" | "YEAR"
                ) =>
        {
            *date
        }
        _ => return false,
    };
    let Some(Target::Column { table, name }) = b.target(date) else {
        return false;
    };
    b.kind(date) == N::QualifiedName
        && model.tables.iter().any(|t| {
            t.name == *table
                && t.calculation_group.is_none()
                && t.columns
                    .iter()
                    .any(|c| c.name == *name && c.data_type == Some(DataType::DateTime) && c.is_key)
        })
}

enum Shape {
    Arithmetic(String, String),
    Remove(String),
    Period(String),
    Growth(String, Box<[ProbeNode; 2]>),
    Identity {
        terminal: Option<String>,
        guard: String,
        seed: Seed,
    },
}

impl Shape {
    fn apply(&self, x: &str) -> String {
        match self {
            Self::Arithmetic(op, n) => format!("({x}){op}{n}"),
            Self::Period(f) | Self::Remove(f) => format!("CALCULATE({x},{f})"),
            Self::Growth(f, _) => {
                let prev = format!("CALCULATE({x},{f})");
                ratio(x, &prev)
            }
            Self::Identity { terminal, .. } => terminal.clone().unwrap_or_else(|| x.to_owned()),
        }
    }
}

fn ratio(now: &str, prev: &str) -> String {
    format!("DIVIDE(({now})-({prev}),({prev}))")
}

pub(super) fn inactive_guard(model: &Model) -> String {
    groups(model)
        .map(|t| {
            let inactive = inactive(t).unwrap_or_else(|| "FALSE()".into());
            let Some(column) = key(t) else {
                return inactive;
            };
            // Only a bare identity leaves the enclosing iterator's domain
            // unchanged. A REMOVEFILTERS item is not inactive here.
            let mut identities = vec![];
            for item in &t.calculation_group.as_ref().unwrap().items {
                let Some(e) = &item.expression else { continue };
                let b = item_body(model, t, &item.name, e);
                if b.root()
                    .ok()
                    .and_then(|r| b.bindings.syntax.expression(r))
                    .is_some_and(|id| selected(&b, id))
                {
                    identities.push(format!(
                        "EXACT(SELECTEDVALUE({column}),{})",
                        literal(&item.name)
                    ));
                }
            }
            if identities.is_empty() {
                inactive
            } else {
                let table = dax_core::quote_table_name(&t.name);
                format!(
                    "({inactive} || (ISCROSSFILTERED({table}) && ({})))",
                    identities.join(" || ")
                )
            }
        })
        .collect::<Vec<_>>()
        .join(" && ")
}

fn inactive(t: &Table) -> Option<String> {
    let group = t.calculation_group.as_ref()?;
    let table = dax_core::quote_table_name(&t.name);
    let mut allowed = vec![];
    if group.no_selection.is_none() {
        allowed.push(format!("NOT ISCROSSFILTERED({table})"));
    }

    if group.multiple_or_empty_selection.is_none() {
        allowed.push(format!(
            "ISCROSSFILTERED({table}) && NOT HASONEVALUE({})",
            key(t)?
        ));
    }
    Some(if allowed.is_empty() {
        "FALSE()".into()
    } else {
        format!("({})", allowed.join(" || "))
    })
}

struct Application<'a> {
    model: &'a Model,
    call: &'a Call,
    items: Vec<Item>,
    guard: String,
    body: String,
    iterator: Option<Analysis>,
    row: bool,
    visual_seed: Option<(String, String)>,
}

impl<'a> Application<'a> {
    fn new(
        model: &'a Model,
        a: &Analysis,
        call: &'a Call,
        names: &[&str],
        edits: bool,
    ) -> Option<Self> {
        // A surrounding filter or variable can itself capture a measure.
        // Leave those callers to ordinary guarded replay.
        if !call.closed_context(a, model)
            || groups(model).count() != names.len()
            || call.end - call.start > 256
        {
            return None;
        }
        let mut items = vec![];
        let mut guards = vec![];
        for (t, &name) in groups(model).zip(names) {
            if name.is_empty() {
                guards.push(inactive(t)?);
                continue;
            }
            let item = classify(model, call, t, name, edits)?;
            guards.push(format!(
                "ISCROSSFILTERED({}) && EXACT(SELECTEDVALUE({}),{})",
                dax_core::quote_table_name(&t.name),
                key(t)?,
                literal(name)
            ));
            if let Shape::Identity { guard, .. } = &item.shape {
                guards.push(format!("({guard})"));
            }
            items.push(item);
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.precedence));
        match items.as_slice() {
            [first, second]
                if first.precedence != second.precedence
                    && items
                        .iter()
                        .all(|i| matches!(i.shape, Shape::Arithmetic(..))) => {}
            [_] => (),
            _ => return None,
        }
        let terminal = matches!(
            items[0].shape,
            Shape::Identity {
                terminal: Some(_),
                ..
            }
        );
        let row = call.in_row(a);
        let arithmetic = items
            .iter()
            .all(|i| matches!(i.shape, Shape::Arithmetic(..)));
        if row && !arithmetic {
            return None;
        }
        let iterator = if !row && (arithmetic || matches!(items[0].shape, Shape::Remove(_))) {
            scalar::iterator(model, a, call)
        } else {
            None
        };
        let body = if let Some(inline) = &iterator {
            format!("CALCULATE({})", inline.original)
        } else if terminal {
            String::new()
        } else {
            scalar::capture(model, a, call, call.start)?.0
        };
        if let Shape::Growth(f, _) = &items[0].shape {
            let prior = format!("CALCULATE({body},{f})");
            guards.push(format!("NOT ISBLANK({prior}) && ({prior}) <> 0"));
        }
        Some(Self {
            model,
            call,
            items,
            guard: guards.join(" && "),
            body,
            iterator,
            row,
            visual_seed: None,
        })
    }

    fn transform(&self, value: &str) -> String {
        self.items
            .iter()
            .rev()
            .fold(value.to_owned(), |x, item| item.shape.apply(&x))
    }

    fn channels(&self, a: &Analysis, step: Step) -> Option<Vec<Frame>> {
        if let Some(inline) = &self.iterator {
            let lower = if matches!(step, Step::Item(1)) {
                let outer = &self.items[0];
                let Shape::Arithmetic(op, n) = &outer.shape else {
                    return None;
                };
                let Source::Model {
                    table: Some(group), ..
                } = &outer.node.span.source
                else {
                    return None;
                };
                // The lower step alone must run without the outer item. Do
                // not change a selection read by the closed measure itself.
                let t = groups(self.model).find(|t| t.name == *group)?;
                let b = bind(self.model, &inline.original, SourceKind::Measure, None);
                if t.calculation_group.as_ref()?.no_selection.is_some()
                    || b.syntax.references(&inline.original).any(|r| {
                        matches!(b.target(r.node),
                        Some(Target::Table(table) | Target::Column { table, .. }) if table == group)
                    })
                {
                    return None;
                }
                Some(LowerItem {
                    outer_group: dax_core::quote_table_name(group),
                    operator: op.clone(),
                    operand: n.clone(),
                    seed: self.items[1].shape.apply("7"),
                })
            } else {
                None
            };
            let (at, application) = match step {
                Step::Body(at, _) => (at, None),
                Step::Item(_) => (0, Some(self.call.reference.clone())),
            };
            if inline.nodes[at].refusal.is_some() {
                return None;
            }
            let mut path = vec![Frame::Consumed(Rc::new(Consumed {
                value: inline.nodes[at].expression.clone(),
                application,
                guard: self.guard.clone(),
                body: inline.original.clone(),
                seed: self.transform("7"),
                lower,
                filter: match &self.items[0].shape {
                    Shape::Remove(f) => Some(f.clone()),
                    _ => None,
                },
            }))];
            path.extend_from_slice(&inline.frames[at]);
            return Some(path);
        }
        let root = self.transform(&self.body);
        let var = format!("{}captured", a.prefix);
        let (value, rebuilt) = match step {
            Step::Item(i) => {
                let value = if i == 0 {
                    root.clone()
                } else {
                    self.items[i].shape.apply(&self.body)
                };
                let expr = if i == 0 {
                    var.clone()
                } else {
                    self.items[0].shape.apply(&var)
                };
                (value, expr)
            }
            Step::Body(at, prior) => {
                let (value, inner) = scalar::capture(self.model, a, self.call, at)?;
                match &self.items[0].shape {
                    Shape::Growth(f, _) if prior => (
                        format!("CALCULATE({value},{f})"),
                        ratio(&self.body, &format!("CALCULATE({inner},{f})")),
                    ),
                    Shape::Growth(f, _) => (
                        value,
                        ratio(&inner, &format!("CALCULATE({},{f})", self.body)),
                    ),
                    Shape::Period(_) => (self.transform(&value), self.transform(&inner)),
                    _ => (value, self.transform(&inner)),
                }
            }
        };
        let rebuilt = format!("(VAR {var} = {value}\nRETURN {rebuilt})");
        if !scalar::closed(self.model, &root)
            || !scalar::closed(self.model, &value)
            || !scalar::closed(self.model, &rebuilt)
        {
            return None;
        }
        let seed = match &self.items[0].shape {
            Shape::Identity { seed, .. } => seed.clone(),
            _ => Seed::Expression(self.transform("7")),
        };
        let row = if self.row {
            Some(match step {
                Step::Item(0) => RowStep::Application,
                Step::Item(i) => {
                    let Shape::Arithmetic(op, n) = &self.items[i].shape else {
                        return None;
                    };
                    RowStep::Lower(op.clone(), n.clone())
                }
                Step::Body(..) => RowStep::Body,
            })
        } else {
            None
        };
        Some(vec![Frame::Applied(Rc::new(Channels {
            table: self.call.table.clone(),
            original: self.call.reference.clone(),
            // Report the engine's actual application, including terminal
            // strings, not a diagnostic measure's name or format.
            value: if !self.row && matches!(step, Step::Item(0)) {
                self.call.reference.clone()
            } else {
                value
            },
            root,
            rebuilt,
            guard: self.guard.clone(),
            row,
            seed,
            visual_seed: self.visual_seed.clone(),
        }))])
    }
}

#[derive(Clone, Copy)]
enum Step {
    Item(usize),
    Body(usize, bool),
}

fn refused(node: &mut ProbeNode) {
    if node.refusal.is_none() {
        let mut d = error(
            "probe-calculation-context",
            "Cannot certify this item at the call or fully expand the selected measure and its row contexts.",
        );
        d.span = node.span.clone();
        node.refusal = Some(*d);
    }
}

impl Analysis {
    pub(super) fn list_items(&mut self, model: &Model) -> Result<()> {
        self.list_items_for(model, false)
    }

    pub(super) fn list_items_for(&mut self, model: &Model, edits: bool) -> Result<()> {
        if !self.visual.ignored || self.guard.is_empty() {
            return Ok(());
        }
        let mut remaining = context::MAX_NODES.saturating_sub(self.nodes.len());
        let mut inserts = vec![];
        'calls: for call in self
            .calls
            .iter()
            .take(MAX_SELECTION_COLUMNS / groups(model).count())
        {
            if self.nodes[call.start].refusal.is_some() || !call.closed_context(self, model) {
                continue;
            }
            inserts.push((call.end, vec![], vec![]));
            let (_, nodes, operations) = inserts.last_mut().unwrap();
            for t in groups(model) {
                for i in &t.calculation_group.as_ref().unwrap().items {
                    let Some(mut item) = classify(model, call, t, &i.name, edits) else {
                        continue;
                    };
                    if (call.in_row(self) && !matches!(item.shape, Shape::Arithmetic(..)))
                        || (matches!(item.shape, Shape::Remove(_))
                            && !(call.depth == 0
                                && (call.start..call.end).any(|at| self.source(at).is_some())))
                    {
                        continue;
                    }
                    // Reserve the whole candidate before copying any growth
                    // sites. Reaching the cap must not hide ordinary paths.
                    let size = match &item.shape {
                        Shape::Growth(_, sites) => 1 + sites.len() + call.end - call.start,
                        _ => 1,
                    };
                    if size > remaining {
                        break 'calls;
                    }
                    remaining -= size;
                    let root = &self.nodes[call.start];
                    item.node.parent = root.parent;
                    item.node
                        .path
                        .splice(..0, root.path[..root.path.len() - 1].iter().cloned());
                    let index = nodes.len();
                    nodes.push(item.node);
                    operations.push(context::Operation::Item);
                    if let Shape::Growth(_, sites) = item.shape {
                        for mut site in *sites {
                            site.parent = Some(call.end + index);
                            site.path.splice(..0, nodes[index].path.iter().cloned());
                            nodes.push(site);
                            operations.push(context::Operation::Item);
                        }
                        let prior = nodes.len() - 1;
                        for at in call.start..call.end {
                            let mut node = self.nodes[at].clone();
                            node.path.splice(
                                ..self.nodes[call.start].path.len() - 1,
                                nodes[prior].path.iter().cloned(),
                            );
                            node.parent = Some(
                                call.end
                                    + if at == call.start {
                                        prior
                                    } else {
                                        prior + 1 + node.parent.unwrap() - call.start
                                    },
                            );
                            nodes.push(node);
                            operations.push(self.operations[at].clone());
                        }
                    }
                }
            }
        }
        // Insert alternatives immediately after their call's subtree. When
        // two calls end together, insert the outer first so the inner stays
        // inside it. Right-to-left keeps all pending indices valid.
        inserts.sort_by_key(|(end, ..)| std::cmp::Reverse(*end));
        for (end, nodes, operations) in inserts {
            if nodes.is_empty() {
                continue;
            }
            let shift = |i: usize| if i >= end { i + nodes.len() } else { i };
            for node in &mut self.nodes[end..] {
                node.parent = node.parent.map(shift);
            }
            for call in &mut self.calls {
                call.start = shift(call.start);
                call.end = shift(call.end - 1) + 1;
            }
            self.unclassified = self.unclassified.iter().copied().map(shift).collect();
            self.frames
                .splice(end..end, std::iter::repeat_n(vec![], nodes.len()));
            self.operations.splice(end..end, operations);
            self.nodes.splice(end..end, nodes);
        }
        Ok(())
    }

    pub(super) fn apply_items(
        &mut self,
        model: &Model,
        selections: &[(usize, Vec<&str>)],
        edits: bool,
    ) {
        // Consume the entire subtree so descendants cannot reapply the same group.
        let calls = std::mem::take(&mut self.calls);
        let mut consumed = 0;
        let mut replacements = vec![];
        for call in &calls {
            if call.start < consumed {
                continue;
            }
            let Some((_, names)) = selections.iter().find(|(at, _)| *at == call.start) else {
                continue;
            };
            let changes = groups(model).zip(names).any(|(t, name)| {
                !name.is_empty()
                    && !transparent(
                        model,
                        t,
                        t.calculation_group
                            .as_ref()
                            .unwrap()
                            .items
                            .iter()
                            .find(|i| i.name == *name)
                            .and_then(|i| i.expression.as_ref()),
                    )
            });
            // A transparent REMOVEFILTERS still changes the iterator domain.
            // Ordinary probes use fresh measures; the independent projection
            // is inline and needs that filter explicitly.
            if !changes
                && !(call.depth == 0
                    && names.iter().any(|n| !n.is_empty())
                    && (call.start..call.end).any(|at| self.source(at).is_some()))
            {
                continue;
            }
            if let Some(mut app) = Application::new(model, self, call, names, edits) {
                if !changes && app.iterator.is_none() {
                    continue;
                }
                if app.row
                    && let Some((_, visual)) =
                        selections.iter().find(|(at, _)| *at == VISUAL_SELECTION)
                    && visual != names
                    && let Some(outer) = Application::new(model, self, call, visual, edits)
                {
                    app.visual_seed = Some((outer.guard.clone(), outer.transform("7")));
                }
                consumed = call.end;
                replacements.push(app);
            } else if changes {
                consumed = call.end;
                for node in &mut self.nodes[call.start..call.end] {
                    refused(node)
                }
            }
        }
        for app in replacements.into_iter().rev() {
            self.insert_application(&app);
        }
    }

    fn insert_application(&mut self, app: &Application<'_>) {
        let call = app.call;
        let mut nodes = vec![];
        let mut frames = vec![];
        let mut operations = vec![];
        let mut push = |mut node: ProbeNode, step, op| {
            let mut path = self.frames[call.start][..call.depth].to_vec();
            if let Some(frames) = app.channels(self, step) {
                path.extend(frames)
            } else {
                refused(&mut node)
            }
            frames.push(path);
            nodes.push(node);
            operations.push(op);
        };
        let root = &self.nodes[call.start];
        for (i, item) in app.items.iter().enumerate() {
            let mut node = item.node.clone();
            node.path
                .splice(..0, root.path[..root.path.len() - 1].iter().cloned());
            node.parent = if i == 0 {
                root.parent
            } else {
                Some(call.start + i - 1)
            };
            push(node, Step::Item(i), context::Operation::Item);
        }
        let sites = match &app.items[0].shape {
            Shape::Identity {
                terminal: Some(_), ..
            } => vec![],
            Shape::Growth(_, sites) => sites.iter().map(Some).collect(),
            _ => vec![None],
        };
        let mut start = call.start + app.items.len();
        for (i, site) in sites.into_iter().enumerate() {
            let mut prefix = vec![];
            if let Some(site) = site {
                let mut slot = site.clone();
                slot.parent = Some(call.start);
                slot.path.splice(
                    ..0,
                    root.path[..root.path.len() - 1]
                        .iter()
                        .chain(&app.items[0].node.path)
                        .cloned(),
                );
                if i != 0 {
                    prefix = slot.path.clone()
                }
                push(
                    slot,
                    Step::Body(call.start, i != 0),
                    context::Operation::Item,
                );
                start += 1;
            }
            for (at, mut node) in self
                .nodes
                .iter()
                .cloned()
                .enumerate()
                .take(call.end)
                .skip(call.start)
            {
                if !prefix.is_empty() {
                    node.path
                        .splice(..root.path.len() - 1, prefix.iter().cloned());
                }
                node.parent = Some(if at == call.start {
                    start - 1
                } else {
                    node.parent.unwrap() + start - call.start
                });
                push(node, Step::Body(at, i != 0), self.operations[at].clone());
            }
            start += call.end - call.start;
        }
        let offset = nodes.len() as isize - (call.end - call.start) as isize;
        let shift = |i: usize| {
            if i >= call.end {
                i.checked_add_signed(offset).unwrap()
            } else {
                i
            }
        };
        for node in &mut self.nodes[call.end..] {
            node.parent = node.parent.map(shift);
        }
        self.unclassified = self
            .unclassified
            .iter()
            .filter(|i| !(call.start..call.end).contains(i))
            .map(|&i| shift(i))
            .collect();
        self.nodes.splice(call.start..call.end, nodes);
        self.operations.splice(call.start..call.end, operations);
        self.frames.splice(call.start..call.end, frames);
    }
}

struct Item {
    node: ProbeNode,
    shape: Shape,
    precedence: i32,
}

fn position(b: &Body<'_>, id: Id) -> NodeId {
    NodeId::new(
        b.text,
        b.preorder(b.root().unwrap()).position(|n| n == id).unwrap() as u32,
    )
}

fn growth(model: &Model, b: &Body<'_>, root: Id) -> Option<Shape> {
    let syntax = &b.bindings.syntax;
    let mut vars = syntax.declarations(root);
    let var = vars.next()?;
    if vars.next().is_some() {
        return None;
    }
    let init = syntax.declaration(var)?.initializer?;
    let [prior, filter] = *b.args(init).as_slice() else {
        return None;
    };
    let result = syntax.return_expression(root)?;
    let [diff, denom] = *b.args(result).as_slice() else {
        return None;
    };
    let [now, prev] = *b.children(diff).collect::<Vec<_>>().as_slice() else {
        return None;
    };
    (b.call(init) == "CALCULATE"
        && selected(b, prior)
        && period(model, b, filter)
        && matches!(b.call(filter), "DATEADD" | "SAMEPERIODLASTYEAR")
        && b.call(result) == "DIVIDE"
        && b.kind(diff) == N::BinaryExpression
        && operator(b, diff) == Some("-")
        && selected(b, now)
        && [prev, denom]
            .iter()
            .all(|&n| b.target(n) == Some(&Target::Variable(var))))
    .then(|| {
        Shape::Growth(
            b.raw(filter).into(),
            Box::new([now, prior].map(|id| ProbeNode {
                bindings: vec![],
                expression: b.raw(id).into(),
                span: b.span(id),
                path: vec![position(b, id)],
                parent: None,
                refusal: None,
                replay: None,
            })),
        )
    })
}

fn identity(model: &Model, call: &Call, b: &Body<'_>, root: Id) -> Option<Shape> {
    let name = call.identity.as_ref()?;
    let measure = model
        .tables
        .iter()
        .find(|t| t.name == call.table)?
        .measures
        .iter()
        .find(|m| m.name == *name)?;
    let mut guard = "TRUE()".to_string();
    let (terminal, seed) = match (b.call(root), b.args(root).as_slice()) {
        ("SELECTEDMEASURENAME", []) => (Some(literal(name)), Seed::Name),
        ("SELECTEDMEASUREFORMATSTRING", []) => {
            let format = if let Some(e) = &measure.format_string_definition {
                scalar::format_expression(model, e.text())?
            } else {
                literal(measure.format_string.as_ref()?)
            };
            (Some(format), Seed::Format)
        }
        ("IF", &[test, yes, no]) if b.kind(yes) == N::LiteralExpression && selected(b, no) => {
            let chosen = if b.call(test) == "ISSELECTEDMEASURE" {
                let args = b.args(test);
                if args.is_empty()
                    || !args
                        .iter()
                        .all(|&id| matches!(b.target(id), Some(Target::Measure(_))))
                {
                    return None;
                }
                args.iter().any(|&id| matches!(b.target(id),Some(Target::Measure(m)) if m.name == *name && m.table == call.table))
            } else {
                let [lhs, rhs] = *b.children(test).collect::<Vec<_>>().as_slice() else {
                    return None;
                };
                if b.kind(test) != N::BinaryExpression
                    || !matches!(operator(b, test), Some("=" | "=="))
                    || b.call(lhs) != "SELECTEDMEASURENAME"
                    || !b.args(lhs).is_empty()
                    || b.kind(rhs) != N::LiteralExpression
                    || !b.raw(rhs).starts_with('"')
                {
                    return None;
                }
                let chosen = b.name(rhs).eq_ignore_ascii_case(name);
                // Let the model's collation veto the proposed branch.
                guard = format!(
                    "({} = {}) == {}()",
                    literal(name),
                    b.raw(rhs),
                    if chosen { "TRUE" } else { "FALSE" }
                );
                chosen
            };
            (
                chosen.then(|| b.raw(yes).into()),
                Seed::Expression("7".into()),
            )
        }
        _ => return None,
    };
    Some(Shape::Identity {
        terminal,
        guard,
        seed,
    })
}

fn item_body<'a>(model: &Model, table: &Table, name: &str, e: &'a Expression) -> Body<'a> {
    Body {
        text: e.text(),
        bindings: bind(
            model,
            e.text(),
            SourceKind::CalculationItem,
            Some(&table.name),
        ),
        expression: Some(e),
        source: Source::Model {
            table: Some(table.name.clone()),
            object: name.into(),
            property: "calculationItem.expression".into(),
        },
    }
}

fn classify(model: &Model, call: &Call, table: &Table, name: &str, edits: bool) -> Option<Item> {
    let group = table.calculation_group.as_ref()?;
    let item = group.items.iter().find(|i| i.name == name)?;
    let e = item.expression.as_ref()?;
    let b = item_body(model, table, name, e);
    let root = b.bindings.syntax.expression(b.root().ok()?)?;
    let shape = match b.kind(root) {
        N::BinaryExpression if matches!(operator(&b, root), Some("+" | "-" | "*")) => {
            let [lhs, rhs] = *b.children(root).collect::<Vec<_>>().as_slice() else {
                return None;
            };
            if !selected(&b, lhs)
                || b.kind(rhs) != N::LiteralExpression
                || !b.raw(rhs).starts_with(|c: char| c.is_ascii_digit())
            {
                return None;
            }
            Shape::Arithmetic(operator(&b, root)?.into(), b.raw(rhs).into())
        }
        N::CallExpression if b.call(root) == "CALCULATE" => {
            let [arg, filter] = *b.args(root).as_slice() else {
                return None;
            };
            if !selected(&b, arg) {
                return None;
            }
            if period(model, &b, filter) {
                Shape::Period(b.raw(filter).into())
            } else if transparent(model, table, Some(e)) {
                Shape::Remove(b.raw(filter).into())
            } else {
                return None;
            }
        }
        N::VariableExpression => growth(model, &b, root)?,
        _ if !edits => identity(model, call, &b, root)?,
        _ => return None,
    };
    let node = ProbeNode {
        bindings: vec![],
        path: vec![
            NodeId::new(
                &format!(
                    "{}{}",
                    dax_core::quote_table_name(&table.name),
                    dax_core::quote_bracketed_name(name)
                ),
                0,
            ),
            position(&b, root),
        ],
        span: b.span(root),
        expression: b.raw(root).into(),
        parent: None,
        refusal: None,
        replay: None,
    };
    Some(Item {
        node,
        shape,
        precedence: group.precedence,
    })
}
