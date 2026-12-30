//! Independent row projection. Rebind the original occurrence, not the
//! companion's expression, frames, domain or reconstruction.
use super::*;
use context::Frame;
use items::RowStep;

fn unsupported() -> Box<Diagnostic> {
    error(
        "probe-row-proof",
        "Cannot independently establish this row occurrence and its context.",
    )
}

pub(crate) struct Proof<'a> {
    pub plan: replay::Plan<'a>,
    result: usize,
    grain: Option<Grain>,
}

struct Grain {
    keys: Vec<(String, Value)>,
    column: String,
    prefix: String,
}

impl Analysis {
    #[cfg(test)]
    pub(crate) fn proof(&self, model: &Model, at: usize, cell: &Cell) -> Result<Option<Proof<'_>>> {
        self.proof_bounded(model, at, cell, EXPLAIN_BUDGET.rows, 1)
    }

    pub(crate) fn proof_bounded(
        &self,
        model: &Model,
        at: usize,
        cell: &Cell,
        budget: u32,
        baseline_rows: u32,
    ) -> Result<Option<Proof<'_>>> {
        if !self.needs_proof(at) {
            return Ok(None);
        }
        let q = Body {
            text: &self.query,
            bindings: bind_query(model, &self.query),
            source: crate::Source::Dax,
            expression: None,
        };
        let consumed = self.frames[at].iter().find_map(|f| match f {
            Frame::Consumed(item) => Some(item),
            _ => None,
        });
        let row = self.frames[at].iter().find_map(|f| match f {
            Frame::Applied(item) => item.row.as_ref(),
            _ => None,
        });
        // Item nodes have metadata spans, not DAX spans. Bind their original
        // measure reference, skipping the other items in the same stack.
        let mut index = at;
        if matches!(row, Some(RowStep::Application | RowStep::Lower(..))) {
            while matches!(self.operations[index], context::Operation::Item) {
                index = self.nodes[index].parent.ok_or_else(unsupported)?;
            }
        }
        let site = &self.nodes[index];
        let mut sites = vec![site];
        let mut parent = site.parent;
        while let Some(i) = parent {
            let n = &self.nodes[i];
            if n.path.len() < sites.last().unwrap().path.len() {
                sites.push(n);
            }
            parent = n.parent;
        }
        sites.reverse();
        let prefix = format!("{}proof", self.prefix);
        let scan = Scan {
            model,
            query: &q,
            prefix: &prefix,
            sizing: false,
            applied: self.sources(at).last().is_some_and(Source::applied_filter),
            expand: consumed.is_some() || matches!(row, Some(RowStep::Body | RowStep::Lower(..))),
            lower: match row {
                Some(RowStep::Lower(op, n)) => Some((op, n)),
                _ => None,
            },
        };
        let target = self.visual.target;
        let project = |scan: &Scan<'_>| {
            if matches!(
                q.target(target),
                Some(Target::Measure(_) | Target::QueryMeasure(_))
            ) {
                scan.call(&q, target, &sites)
            } else {
                scan.body(&q, target, &sites)
            }
        };
        let expr = project(&scan)?;
        if expr.levels != self.sources(at).count() {
            return Err(unsupported());
        }
        // Rebind counts through the same contexts as the records, but
        // count children with SUMX instead of constructing their strings.
        let size = project(&Scan {
            sizing: true,
            ..scan
        })?
        .text;
        let grain = self.visual.matrix || self.visual.partial.is_some();
        let cost = if grain {
            format!("(1+({size}))*{prefix}slots")
        } else {
            format!("({size})")
        };
        let cap = if grain {
            budget
        } else {
            budget / baseline_rows.max(1)
        };
        let mut value = format!(
            r#"IF({cost} <= {cap},{},"{}")"#,
            expr.text,
            replay::OVERFLOW
        );
        if let Some(filter) = consumed.and_then(|c| c.filter.as_ref()) {
            value = format!("CALCULATE({value},{filter})");
        }
        if grain {
            let groups = self.visual.grouping.as_ref().ok_or_else(unsupported)?;
            // Enumerate every native group at this grain. Never re-filter to
            // the requested cell or feed a subtotal through another rollup.
            let mut keys = vec![];
            let mut args = vec![];
            let cell_value = |key: &String| {
                cell.row.iter().find_map(|(name, value)| {
                    (groups.aliases.get(name).unwrap_or(name) == key).then_some(value)
                })
            };
            for (key, col, flag) in &groups.columns {
                if let Some(f) = flag {
                    match cell_value(f) {
                        Some(Value::Boolean(true)) => continue,
                        Some(Value::Boolean(false)) => (),
                        _ => return Err(unsupported()),
                    }
                }
                keys.push((
                    key.clone(),
                    cell_value(key).ok_or_else(unsupported)?.clone(),
                ));
                args.push(q.raw(*col));
            }
            args.extend(groups.summary_filters.iter().map(|&id| q.raw(id)));
            let original = q.raw(target);
            let keep = format!(r#""{prefix}keep",1"#);
            args.push(&keep);
            let keys_and_filters = args.join(",");
            // A separate grain can have more groups than the original
            // window. Budget for each group row as well as its packet.
            let mut grain = format!(
                "VAR {prefix}slots = COUNTROWS(SUMMARIZECOLUMNS({keys_and_filters}))\nRETURN SUMMARIZECOLUMNS({keys_and_filters},\"{prefix}root\",{original},\"{prefix}\",{value})"
            );
            let tree = &q.bindings.syntax;
            let mut bindings = String::new();
            let mut inner = target;
            // A shared core and its callers can each introduce local VARs.
            // Restore them at their original depth, not as query definitions.
            for (i, site) in std::iter::once(target)
                .chain(groups.calculations.iter().copied())
                .enumerate()
            {
                if site != target {
                    // A DEFINE variable was evaluated before its consumer's
                    // filters. Keep that boundary even in the new EVALUATE.
                    if !q.range(site).contains(&q.range(inner).start) {
                        let name = format!("{prefix}grain{}", i - 1);
                        bindings.push_str(&format!("VAR {name} = ({grain})\nRETURN "));
                        grain = name;
                    }
                    let first = *q.args(site).first().ok_or_else(unsupported)?;
                    let tail = &q.text[q.range(first).end..q.range(site).end];
                    grain = format!("CALCULATETABLE({grain}{tail}");
                }
                inner = site;
                let mut child = site;
                for parent in tree.ancestors_and_self(site).skip(1) {
                    if groups.calculations.contains(&parent) {
                        break;
                    }
                    if q.kind(parent) == N::VariableExpression {
                        let prefix = &q.text[q.range(parent).start..q.range(child).start];
                        if tree.return_expression(parent) == Some(child) {
                            grain.insert_str(0, prefix);
                        } else if !prefix.trim().is_empty() {
                            grain = format!("{prefix}\nRETURN {grain}");
                        }
                    }
                    child = parent;
                }
            }
            let mut plan = self.project(String::new(), String::new(), vec![], 0);
            plan.dax.push_str(&format!("\nEVALUATE {bindings}{grain}"));
            return Ok(Some(Proof {
                plan,
                result: self.visual.result,
                grain: Some(Grain {
                    keys,
                    column: cell.column.clone(),
                    prefix,
                }),
            }));
        }
        if self.visual.ignored {
            value = format!("IGNORE({value})");
        }
        let label = format!("[{prefix}]");
        let plan = self.project(
            String::new(),
            format!(r#", "{prefix}", {value}"#),
            vec![replay::Binding {
                at,
                labels: vec![label],
            }],
            0,
        );
        Ok(Some(Proof {
            plan,
            result: self.visual.result,
            grain: None,
        }))
    }
}

struct Scan<'a> {
    model: &'a Model,
    query: &'a Body<'a>,
    prefix: &'a str,
    sizing: bool,
    applied: bool,
    expand: bool,
    lower: Option<(&'a str, &'a str)>,
}

struct Expr {
    text: String,
    levels: usize,
}

impl Scan<'_> {
    fn skipped(&self, expr: &Expr) -> &'static str {
        if self.sizing && expr.levels > 0 {
            "0"
        } else {
            "\"U\""
        }
    }

    // Walk the original bound span, independently of the companion's
    // expanded text, occurrence offsets and variable prefixes.
    fn read(&self, b: &Body<'_>, root: Id, range: Range<usize>, depth: usize) -> Result<String> {
        if !self.expand {
            return Ok(b.text[range].into());
        }
        let mut text = String::new();
        let mut cursor = range.start;
        for id in b.preorder(root) {
            let Some(Target::Measure(m)) = b.target(id) else {
                continue;
            };
            let r = b.range(id);
            if r.start < cursor || r.end > range.end {
                continue;
            }
            if depth >= 24 {
                return Err(unsupported());
            }
            let e = self
                .model
                .tables
                .iter()
                .find(|t| t.name == m.table)
                .and_then(|t| t.measures.iter().find(|v| v.name == m.name))
                .and_then(|v| v.expression.as_ref())
                .ok_or_else(unsupported)?;
            let body = Body {
                text: e.text(),
                bindings: bind(self.model, e.text(), SourceKind::Measure, Some(&m.table)),
                source: crate::Source::Dax,
                expression: Some(e),
            };
            let child = body
                .bindings
                .syntax
                .expression(body.root()?)
                .ok_or_else(unsupported)?;
            let inner = self.read(&body, child, body.range(child), depth + 1)?;
            text.push_str(&b.text[cursor..r.start]);
            text.push_str(&format!("CALCULATE({inner})"));
            cursor = r.end;
        }
        text.push_str(&b.text[cursor..range.end]);
        Ok(text)
    }

    fn call(&self, b: &Body<'_>, id: Id, sites: &[&ProbeNode]) -> Result<Expr> {
        let mut expr = match b.target(id) {
            Some(Target::QueryMeasure(decl)) => {
                let root = self
                    .query
                    .bindings
                    .syntax
                    .declaration(*decl)
                    .and_then(|d| d.initializer)
                    .ok_or_else(unsupported)?;
                self.body(self.query, root, sites)?
            }
            Some(Target::Measure(m)) => {
                let e = self
                    .model
                    .tables
                    .iter()
                    .find(|t| t.name == m.table)
                    .and_then(|t| t.measures.iter().find(|v| v.name == m.name))
                    .and_then(|v| v.expression.as_ref())
                    .ok_or_else(unsupported)?;
                let body = Body {
                    text: e.text(),
                    bindings: bind(self.model, e.text(), SourceKind::Measure, Some(&m.table)),
                    source: crate::Source::Model {
                        table: Some(m.table.clone()),
                        object: m.name.clone(),
                        property: "measure.expression".into(),
                    },
                    expression: Some(e),
                };
                let root = body
                    .bindings
                    .syntax
                    .expression(body.root()?)
                    .ok_or_else(unsupported)?;
                self.body(&body, root, sites)?
            }
            _ => return Err(unsupported()),
        };
        // A measure reference transitions all live row contexts. Do not
        // declare a second measure that might itself select an item.
        expr.text = format!("CALCULATE({})", expr.text);
        Ok(expr)
    }

    fn body(&self, b: &Body<'_>, root: Id, sites: &[&ProbeNode]) -> Result<Expr> {
        let (site, rest) = sites.split_first().ok_or_else(unsupported)?;
        let (_, id) = b
            .preorder(b.root()?)
            .enumerate()
            .find(|&(i, n)| {
                b.span(n) == site.span && site.path.last() == Some(&NodeId::new(b.text, i as u32))
            })
            .ok_or_else(|| {
                error(
                    "probe-row-proof",
                    "Source span does not match the selected occurrence.",
                )
            })?;
        let expr = if !rest.is_empty() {
            self.call(b, id, rest)?
        } else if self.applied {
            let call = b
                .bindings
                .syntax
                .ancestors_and_self(id)
                .skip(1)
                .find(|&n| b.kind(n) == N::CallExpression)
                .ok_or_else(unsupported)?;
            let args = b.args(call);
            if !matches!(b.call(call), "CALCULATE" | "CALCULATETABLE") || !args[1..].contains(&id) {
                return Err(unsupported());
            }
            let input = match (b.call(id), b.args(id).as_slice()) {
                ("KEEPFILTERS", [arg]) => *arg,
                _ => id,
            };
            let mut source = Source::filter_input(self.model, b, input).ok_or_else(unsupported)?;
            source.table = source.visible().ok_or_else(unsupported)?;
            let mut keys = self.project(b, source, None, None)?;
            // Independently put the scalar serializer in argument zero
            // rather than iterating a materialized CALCULATETABLE.
            keys.text = format!(
                "CALCULATE({}{}",
                keys.text,
                &b.text[b.range(args[0]).end..b.range(call).end]
            );
            return self.walk(b, root, call, keys, false);
        } else if let Some(source) = Source::table(self.model, b, id) {
            self.project(b, source, None, None)?
        } else {
            let mut value = self.read(b, id, b.range(id), 0)?;
            if let Some((op, n)) = self.lower {
                value = format!("({value}){op}{n}");
            }
            Expr {
                text: encode(self.prefix, &value, None),
                levels: 0,
            }
        };
        self.walk(b, root, id, expr, false)
    }

    fn walk(
        &self,
        b: &Body<'_>,
        root: Id,
        mut child: Id,
        mut expr: Expr,
        marker: bool,
    ) -> Result<Expr> {
        while child != root {
            let tree = &b.bindings.syntax;
            let mut parent = tree.nodes[child.index()].parent.ok_or_else(unsupported)?;
            if b.kind(parent) == N::Argument {
                parent = tree
                    .ancestors_and_self(parent)
                    .find(|&n| b.kind(n) == N::CallExpression)
                    .ok_or_else(unsupported)?;
            }
            if !marker
                && tree
                    .declaration(parent)
                    .is_some_and(|d| d.initializer == Some(child))
            {
                let scope = tree.nodes[parent.index()].parent.ok_or_else(unsupported)?;
                if b.kind(scope) != N::VariableExpression {
                    return Err(unsupported());
                }
                let returned = tree.return_expression(scope).ok_or_else(unsupported)?;
                // Recover each reference from the source. Follow its IF arms
                // and transitions outwards, independent of the plan's markers.
                let mut tests = Vec::new();
                for site in b
                    .preorder(scope)
                    .filter(|&n| matches!(b.target(n), Some(Target::Variable(d)) if *d == parent))
                {
                    if !b.range(returned).contains(&b.range(site).start)
                        || tests.len() >= context::MAX_CONDITIONAL_USES
                    {
                        return Err(unsupported());
                    }
                    // A packet belongs at the initializer, not the use. For
                    // row-producing paths require a direct, eager RETURN use.
                    if expr.levels > 0
                        && site != returned
                        && !(b.kind(returned) == N::BinaryExpression
                            && b.boolean_call(returned).is_none()
                            && b.children(returned).any(|n| n == site))
                    {
                        return Err(error(
                            "probe-row-proof",
                            "Cannot verify demand for an iterator in this variable initializer.",
                        ));
                    }
                    let yes = Expr {
                        text: "\"Y\"".into(),
                        levels: 0,
                    };
                    let guard = self.walk(b, returned, site, yes, true)?;
                    if guard.levels != 0 {
                        return Err(unsupported());
                    }
                    tests.push(format!("({})==\"Y\"", guard.text));
                }
                if tests.is_empty() {
                    return Err(unsupported());
                }
                let start = b.range(scope).start;
                let prefix = self.read(b, scope, start..b.range(returned).start, 0)?;
                let earlier = self.read(b, scope, start..b.range(parent).start, 0)?;
                if !earlier.is_empty() {
                    expr.text = format!("{earlier}\nRETURN {}", expr.text);
                }
                expr.text = format!(
                    "IF(({prefix}{}),{},{})",
                    tests.join(" || "),
                    expr.text,
                    self.skipped(&expr)
                );
                child = scope;
                continue;
            }
            match b.kind(parent) {
                N::CallExpression => {
                    let args = b.args(parent);
                    let i = args
                        .iter()
                        .position(|&n| n == child)
                        .ok_or_else(unsupported)?;
                    let name = b.call(parent);
                    let rows = support::rows(name, args.len());
                    let guard = support::guard(name);
                    match (name, i) {
                        (_, 1) if rows.prove_body => {
                            let source =
                                Source::table(self.model, b, args[0]).ok_or_else(unsupported)?;
                            expr = self.project(b, source, Some(child), Some(expr))?;
                        }
                        (_, 0) if rows.prove_input && expr.levels > 0 => {}
                        (_, 1 | 2) if matches!(guard, Some(support::Guard::If)) => {
                            let test = b.raw(args[0]);
                            let skipped = self.skipped(&expr);
                            expr.text = if i == 1 {
                                format!("IF({test},{},{skipped})", expr.text)
                            } else {
                                format!("IF({test},{skipped},{})", expr.text)
                            };
                        }
                        ("CALCULATE" | "CALCULATETABLE", 0) => {
                            expr.text = format!(
                                "CALCULATE({}{}",
                                expr.text,
                                &b.text[b.range(child).end..b.range(parent).end]
                            );
                        }
                        (_, 0)
                            if lookup(name).is_some_and(|f| {
                                f.filter_effect() == dax_semantics::FilterEffect::Period
                            }) =>
                        {
                            expr.text = format!(
                                "{name}({}{}",
                                expr.text,
                                &b.text[b.range(child).end..b.range(parent).end]
                            );
                        }
                        ("CALCULATE" | "CALCULATETABLE", 1..) | ("KEEPFILTERS", 0) => {
                            // Filter arguments run before context transition.
                            if expr.levels == 0 {
                                let source = Source::predicate(self.model, b, child)
                                    .ok_or_else(unsupported)?;
                                expr = self.project(b, source, Some(child), Some(expr))?;
                            }
                        }
                        (_, 1..) if guard.is_some() => return Err(unsupported()),
                        _ if lookup(name).is_some_and(support::unchanged_scalar) => {}
                        _ => return Err(unsupported()),
                    }
                }
                N::VariableExpression
                    if b.bindings.syntax.return_expression(parent) == Some(child) =>
                {
                    expr.text.insert_str(
                        0,
                        &self.read(b, parent, b.range(parent).start..b.range(child).start, 0)?,
                    );
                }
                N::BinaryExpression => {
                    if let Some(op) = b.boolean_call(parent)
                        && let Some(first) = b.children(parent).next()
                        && child != first
                    {
                        let test = b.raw(first);
                        let skipped = self.skipped(&expr);
                        expr.text = if op == "AND" {
                            format!("IF({test},{},{skipped})", expr.text)
                        } else {
                            format!("IF({test},{skipped},{})", expr.text)
                        };
                    }
                }
                N::ParenthesizedExpression | N::PrefixUnaryExpression | N::MembershipExpression => {
                }
                kind => {
                    return Err(error(
                        "probe-row-proof",
                        &format!("Unproven source frame: {kind:?}."),
                    ));
                }
            }
            child = parent;
        }
        Ok(expr)
    }

    fn project(
        &self,
        b: &Body<'_>,
        source: Source,
        body: Option<Id>,
        child: Option<Expr>,
    ) -> Result<Expr> {
        if self.sizing {
            let nested = child.filter(|e| e.levels > 0);
            return Ok(Expr {
                text: source.size(nested.as_ref().map(|e| e.text.as_str())),
                levels: 1 + nested.map_or(0, |e| e.levels),
            });
        }
        let p = self.prefix;
        let mut fields: Vec<_> = source
            .keys
            .iter()
            .map(|k| encode(p, &k.reference, k.kind))
            .collect();
        let mut levels = 1;
        if let Some(child) = child {
            levels += child.levels;
            if child.levels == 0 {
                fields.push(child.text);
            } else {
                let body = body.unwrap();
                fields.push(encode(p, &self.read(b, body, b.range(body), 0)?, None));
                fields.push(pack(&child.text, child.levels));
            }
        }
        let input = &source.table;
        let record = fields
            .iter()
            .map(|v| format!(r#"({v}) & "|" & "#))
            .collect::<String>();
        Ok(Expr {
            text: format!(
                r#"FORMAT(COALESCE(COUNTROWS({input}),0),"0","en-US") & ":Y" & CONCATENATEX({input},{record}"!",UNICHAR(10))"#
            ),
            levels,
        })
    }
}

impl Proof<'_> {
    pub fn packet_rows(&self, sets: &[ResultSet]) -> u32 {
        match &self.grain {
            Some(grain) => replay::packet_rows(sets, &format!("[{}]", grain.prefix)),
            None => self.plan.packet_rows(sets),
        }
    }

    pub fn evidence<'a>(
        &self,
        base: &[ResultSet],
        actual: &'a [ResultSet],
        row: usize,
    ) -> Result<&'a str> {
        if let Some(grain) = &self.grain {
            let (groups, original) = actual.split_last().ok_or_else(incomplete)?;
            self.plan.verified(base, original)?;
            let positions = grain
                .keys
                .iter()
                .map(|(key, v)| Ok((replay::index(groups, key)?, v)))
                .collect::<Result<Vec<_>>>()?;
            let mut matches = groups
                .rows
                .iter()
                .filter(|r| positions.iter().all(|(i, v)| r.get(*i) == Some(*v)));
            let selected = matches.next().ok_or_else(incomplete)?;
            let p = &grain.prefix;
            let baseline = &base[self.result];
            if matches.next().is_some()
                || selected.get(replay::index(groups, &format!("[{p}keep]"))?)
                    != Some(&Value::Integer(1))
                || selected.get(replay::index(groups, &format!("[{p}root]"))?)
                    != Some(&baseline.rows[row][replay::index(baseline, &grain.column)?])
            {
                return Err(error(
                    "probe-matrix",
                    "Missing, ambiguous or changed independent group.",
                ));
            }
            return match selected.get(replay::index(groups, &format!("[{p}]"))?) {
                Some(Value::String(packet)) => Self::checked_packet(packet),
                _ => Err(incomplete()),
            };
        }
        let bindings = self.plan.verified(base, actual)?;
        match &actual[self.result].rows[row][bindings[0].1[0]] {
            Value::String(packet) => Self::checked_packet(packet),
            _ => Err(incomplete()),
        }
    }

    fn checked_packet(packet: &str) -> Result<&str> {
        if packet == replay::OVERFLOW {
            return Err(error(
                "probe-row-limit",
                "The complete proof packet exceeds the remaining budget.",
            ));
        }
        Ok(packet)
    }

    pub fn compare(packet: &Value, count: &Value, proof: Option<&str>, depth: usize) -> Result<()> {
        let (Value::String(packet), Value::Integer(count)) = (packet, count) else {
            return Err(incomplete());
        };
        let (n, other) = proof
            .and_then(|p| p.split_once(':'))
            .ok_or_else(incomplete)?;
        if n != count.to_string() || bag(packet, depth)? != bag(other, depth)? {
            return Err(error(
                "probe-row-proof",
                "Independent replay disagrees on the complete typed rows.",
            ));
        }
        Ok(())
    }
}

// Compare lossless tagged records before decoding or clipping. Sorting
// within each parent preserves both parentage and duplicate multiplicities.
fn bag(packet: &str, depth: usize) -> Result<Vec<String>> {
    let mut records = vec![];
    for record in packet
        .strip_prefix('Y')
        .ok_or_else(incomplete)?
        .split_terminator('\n')
    {
        let fields = record.strip_suffix("|!").ok_or_else(incomplete)?;
        let mut item = fields.to_owned();
        if depth > 0 {
            let (parent, child) = fields.rsplit_once('|').ok_or_else(incomplete)?;
            if child != "U" {
                let (n, packet) = child.split_once(':').ok_or_else(incomplete)?;
                let children = bag(&unpack(packet, depth), depth - 1)?;
                item = format!(
                    "{parent}|{n}:{}",
                    children.join(if depth == 1 { ";" } else { "#" })
                );
            }
        }
        records.push(item);
    }
    records.sort_unstable();
    Ok(records)
}
