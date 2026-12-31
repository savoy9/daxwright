use super::*;
use context::Frame;
use dax_contract::{Column, ProbeReplay, ProbeRows, ResultSet, Value};
use std::collections::BTreeMap;

const DIAGNOSTICS: [&str; 5] = ["value", "reached", "root", "sentinel", "rebuilt"];
pub(super) const MAX_BATCH: usize = 8;
pub(super) const OVERFLOW: &str = "@overflow@";

#[derive(Clone, Copy)]
struct RowLimits {
    display: u32,
    packet: u32,
}

pub(super) fn packet_rows(sets: &[ResultSet], label: &str) -> u32 {
    let mut rows = 0u32;
    for set in sets {
        for (i, column) in set.columns.iter().enumerate() {
            if column.name == label {
                for row in &set.rows {
                    if let Some(Value::String(packet)) = row.get(i) {
                        rows = rows.saturating_add(rows::proof_size(packet));
                    }
                }
            }
        }
    }
    rows
}

pub(super) struct Plan<'a> {
    pub dax: String,
    analysis: &'a Analysis,
    probes: Vec<Binding>,
    limit: u32,
}

pub(super) struct Pack<'a> {
    pub dax: String,
    plans: Vec<Plan<'a>>,
}

impl Pack<'_> {
    pub fn packet_rows(&self, sets: &[ResultSet]) -> u32 {
        self.plans
            .iter()
            .zip(sets)
            .map(|(plan, set)| plan.packet_rows(std::slice::from_ref(set)))
            .fold(0, u32::saturating_add)
    }

    pub fn compare(
        &self,
        base: &[ResultSet],
        sets: &[ResultSet],
        cell: &Cell,
        row: usize,
        truncated: bool,
    ) -> Vec<Sample> {
        let mut samples = Vec::new();
        for (ordinal, plan) in self.plans.iter().enumerate() {
            let probe = &plan.probes[0];
            let value = if let Some(set) = sets.get(ordinal) {
                plan.single(base, std::slice::from_ref(set), cell, row, None)
            } else if !truncated && ordinal == sets.len() && ordinal != 0 {
                Err(error(
                    "probe-execution",
                    &format!("Engine rejected EVALUATE {} of the replay.", ordinal + 1),
                ))
            } else {
                // No prefix may also mean a bind failure anywhere in the
                // statement. Do not blame the first step without evidence.
                break;
            };
            samples.push(Sample {
                at: probe.at,
                column: probe.labels[0].clone(),
                value,
            });
        }
        samples
    }
}

pub(super) struct Binding {
    pub at: usize,
    pub labels: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Sample {
    pub at: usize,
    pub column: String,
    pub value: Result<Answer>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Answer {
    Scalar(Value),
    Rows(ResultSet, ProbeRows, Option<String>),
}

impl Answer {
    pub fn publish(
        self,
        set: &mut ResultSet,
        node: &mut ProbeNode,
        query: usize,
        result_set: usize,
        label: String,
    ) {
        let (column, rows) = match self {
            Self::Scalar(value) => {
                set.columns.push(Column {
                    name: label.clone(),
                    node_id: node.path.last().cloned(),
                });
                if set.rows.is_empty() {
                    set.rows.push(vec![])
                }
                set.rows[0].push(value);
                (Some(label), None)
            }
            Self::Rows(data, info, column) => {
                *set = data;
                (column, Some(info))
            }
        };
        node.replay = Some(ProbeReplay {
            query,
            result_set,
            column,
            rows,
        });
    }
}

fn measure(defs: &mut String, table: &str, name: &str, value: &str) -> String {
    let reference = format!("[{name}]");
    defs.push_str(&format!(
        "\nMEASURE {}{reference} =\n{value}\n",
        dax_core::quote_table_name(table)
    ));
    reference
}

impl Analysis {
    pub(super) fn occurrence(&self, path: &[NodeId]) -> Result<usize> {
        self.nodes
            .iter()
            .position(|n| n.path == path)
            .ok_or_else(|| {
                error(
                    "probe-node",
                    "Unknown or stale node path. List nodes for this source and projection.",
                )
            })
    }

    #[cfg(test)]
    pub(super) fn plan(&self, path: &[NodeId]) -> Result<Plan<'_>> {
        self.build(&[self.occurrence(path)?], false, 100)
    }

    pub(super) fn width(&self) -> usize {
        if self.visual.ignored { MAX_BATCH } else { 1 }
    }

    pub(super) fn can_pack(&self) -> bool {
        let v = &self.visual;
        // A visual defined by a query VAR would change the shared DEFINE.
        v.count == 1 && v.insert >= v.evaluate && v.carry.iter().all(|&pos| pos >= v.evaluate)
    }

    /// Share declarations, not evidence: each EVALUATE still returns the
    /// original visual with exactly one occurrence's diagnostic columns.
    pub(super) fn pack(&self, indices: &[usize], limit: u32) -> Result<Pack<'_>> {
        if !self.can_pack() || indices.iter().any(|&at| self.needs_proof(at)) {
            return Err(error("probe-path", "Expected independent replays."));
        }
        let mut defs = String::new();
        let mut dax = self.query[..self.visual.evaluate].to_owned();
        let mut plans = Vec::new();
        for &at in indices {
            let mut additions = String::new();
            let prefix = format!("{}p{at}_", self.prefix);
            let probe = self.append_probe(
                at,
                &prefix,
                RowLimits {
                    display: limit,
                    packet: limit,
                },
                &mut defs,
                &mut additions,
                None,
            )?;
            let plan = self.project(String::new(), additions, vec![probe], limit);
            dax.push('\n');
            dax.push_str(&plan.dax[self.visual.evaluate..]);
            plans.push(plan);
        }
        self.insert_definitions(&mut dax, defs);
        Ok(Pack { dax, plans })
    }

    // Indices belong to one analyzed projection: no cross-core or cross-cell plans.
    #[cfg(test)]
    pub(super) fn batch(&self, indices: &[usize]) -> Result<Plan<'_>> {
        self.build(indices, true, 100)
    }

    pub(super) fn source(&self, at: usize) -> Option<&rows::Source> {
        self.sources(at).next()
    }

    pub(super) fn sources(&self, at: usize) -> impl Iterator<Item = &rows::Source> {
        self.frames[at].iter().filter_map(|f| match f {
            Frame::Rows(source) => Some(source.as_ref()),
            _ => None,
        })
    }

    pub(super) fn needs_proof(&self, at: usize) -> bool {
        self.source(at).is_some()
            && (self.visual.member.is_some()
                || self.visual.partial.is_some()
                || !self.visual.secondary.is_empty()
                || (!self.visual.filters.is_empty()
                    && self
                        .visual
                        .grouping
                        .as_ref()
                        .is_some_and(|g| g.columns.iter().any(|(_, _, flag)| flag.is_some())))
                || self.sources(at).nth(1).is_some()
                || self.frames[at].iter().any(|f| {
                    matches!(f, Frame::CheckRows | Frame::Consumed(_) | Frame::Applied(_))
                })
                || self.sources(at).any(|s| s.extended))
    }

    #[cfg(test)]
    pub(super) fn build(
        &self,
        indices: &[usize],
        label_occurrence: bool,
        limit: u32,
    ) -> Result<Plan<'_>> {
        self.build_bounded(indices, label_occurrence, limit, EXPLAIN_BUDGET.rows)
    }

    pub(super) fn build_bounded(
        &self,
        indices: &[usize],
        label_occurrence: bool,
        limit: u32,
        cap: u32,
    ) -> Result<Plan<'_>> {
        if !(1..=self.width()).contains(&indices.len())
            || indices.iter().collect::<HashSet<_>>().len() != indices.len()
        {
            return Err(error("probe-path", "Invalid probe group for this visual."));
        }
        let mut defs = String::new();
        let mut additions = String::new();
        let mut probes = Vec::new();
        for &at in indices {
            let prefix = if label_occurrence {
                format!("{}p{at}_", self.prefix)
            } else {
                self.prefix.clone()
            };
            probes.push(self.append_probe(
                at,
                &prefix,
                RowLimits {
                    display: limit,
                    packet: cap,
                },
                &mut defs,
                &mut additions,
                None,
            )?);
        }
        if indices.len() > 1 && indices.iter().any(|&at| self.source(at).is_some()) {
            return Err(error("probe-path", "Row probes must run alone."));
        }
        Ok(self.project(defs, additions, probes, limit))
    }

    /// Carry the witness for a blank through the same scalar frames.
    pub(super) fn blank_check(&self, at: usize, expr: String) -> Option<(Plan<'_>, String)> {
        if self.frames[at].iter().any(|f| {
            !matches!(
                f,
                Frame::Measure { .. } | Frame::Function(_) | Frame::Surround(..)
            )
        }) {
            return None;
        }
        let mut defs = String::new();
        let mut additions = String::new();
        let probe = self
            .append_probe(
                at,
                &self.prefix,
                RowLimits {
                    display: 0,
                    packet: 0,
                },
                &mut defs,
                &mut additions,
                Some(expr),
            )
            .ok()?;
        let label = probe.labels.last()?.clone();
        Some((self.project(defs, additions, vec![probe], 0), label))
    }

    pub(super) fn project(
        &self,
        defs: String,
        additions: String,
        probes: Vec<Binding>,
        limit: u32,
    ) -> Plan<'_> {
        let mut dax = self.query.clone();
        let mut edits = vec![];
        if let Some(range) = &self.visual.constructor {
            if self.visual.member.is_some() {
                // Keep constructor coercion and every sibling intact. Unlike
                // ADDCOLUMNS, the independent ROW has no new row context.
                let table = &self.query[range.clone()];
                let diagnostics = additions.trim_start_matches(',');
                edits.push((
                    range.clone(),
                    format!("CROSSJOIN({table},ROW({diagnostics}))"),
                ));
            } else {
                let expr = &self.query[range.start + 1..range.end - 1];
                edits.push((range.clone(), format!("ROW(\"Value\",{expr}\n{additions})")));
            }
        } else {
            let pos = self.visual.insert;
            edits.push((pos..pos, additions));
        }
        for &pos in &self.visual.carry {
            let mut carry = String::new();
            for label in probes.iter().flat_map(|p| &p.labels) {
                carry.push_str(&format!(", \"{}\", {label}", &label[1..label.len() - 1]));
            }
            edits.push((pos..pos, carry));
        }
        edits.sort_by_key(|(r, _)| r.start);
        for (range, replacement) in edits.into_iter().rev() {
            dax.replace_range(range, &replacement);
        }
        self.insert_definitions(&mut dax, defs);
        Plan {
            dax,
            analysis: self,
            probes,
            limit,
        }
    }

    fn insert_definitions(&self, dax: &mut String, mut defs: String) {
        if !defs.is_empty() {
            if self.define == 0 {
                defs.insert_str(0, "DEFINE")
            }
            dax.insert_str(self.define, &defs);
        }
    }

    fn append_probe(
        &self,
        at: usize,
        prefix: &str,
        limits: RowLimits,
        defs: &mut String,
        additions: &mut String,
        mut count: Option<String>,
    ) -> Result<Binding> {
        let node = &self.nodes[at];
        if let Some(d) = &node.refusal {
            return Err(Box::new(d.clone()));
        }
        let mut value = match self.frames[at].first() {
            Some(Frame::Consumed(item)) => item.value.clone(),
            _ => node.expression.clone(),
        };
        let mut reached = "1".to_string();
        let mut rebuilt: Option<String> = None;
        let mut captures: Vec<(&rows::Source, String, String)> = Vec::new();
        let levels = self.sources(at).count();
        let mut level = levels;
        let checked = self.needs_proof(at);
        let limit = limits.display;
        let mut nested_size: Option<String> = None;
        let mut constant = false;
        let mut home = None;
        let mut applied_root = None;
        let mut local = Vec::new();
        let mut row_item = None;
        for (i, frame) in self.frames[at].iter().enumerate().rev() {
            match frame {
                Frame::Function(call) => {
                    let mut project = |channel: &str, expr: &str| {
                        call.project(defs, &format!("{prefix}fn{i}{channel}"), expr)
                    };
                    value = project("value", &value);
                    reached = project("ran", &reached);
                    rebuilt = rebuilt.map(|expr| project("rebuilt", &expr));
                    if let Some(expr) = &mut count {
                        *expr = project("count", expr);
                    }
                    if let Some(expr) = &mut nested_size {
                        *expr = project("size", expr);
                    }
                }
                Frame::Consumed(item) => {
                    let seed = measure(defs, &self.home, &format!("{prefix}seed"), "7");
                    // Let the engine apply the item to each closed measure.
                    // Inline BLANK AVERAGEX + 5 is double; the item returns Int64.
                    let root = measure(defs, &self.home, &format!("{prefix}check"), &item.body);
                    let mut seed_check = format!("{seed}==({})", item.seed);
                    if let Some(lower) = &item.lower {
                        let filter = format!("REMOVEFILTERS({})", lower.outer_group);
                        value = format!("CALCULATE({root},{filter})");
                        seed_check
                            .push_str(&format!(" && CALCULATE({seed},{filter})==({})", lower.seed));
                        rebuilt = Some(format!(
                            "VAR {prefix}captured = {value}\nRETURN ({prefix}captured){}{}",
                            lower.operator, lower.operand
                        ));
                    } else {
                        value = item
                            .application
                            .clone()
                            .unwrap_or_else(|| item.context(&value));
                        rebuilt = rebuilt
                            .map(|x| measure(defs, &self.home, &format!("{prefix}rebuild"), &x));
                    }
                    applied_root = Some((root, format!("IF({seed_check},7,-1)")));
                    reached = format!("IF({}, {}, -1)", item.guard, item.context(&reached));
                    count = count.map(|c| item.context(&c));
                }
                Frame::Applied(item) => {
                    let seed = format!("{prefix}seed");
                    measure(defs, &item.table, &seed, "7");
                    value = item.value.clone();
                    reached = format!("IF({},1,-1)", item.guard);
                    rebuilt = Some(item.rebuilt.clone());
                    if item.row.is_some() {
                        row_item = Some(item);
                        reached = item.row_check(&format!("{prefix}item"), &seed);
                    } else if i == 0 {
                        applied_root = Some((item.root.clone(), item.sentinel(&seed)));
                    } else {
                        local = vec![
                            ("applied", item.original.clone()),
                            ("expanded", item.root.clone()),
                            ("reconstructed", item.rebuilt.clone()),
                            ("seedcheck", item.sentinel(&seed)),
                        ];
                    }
                }
                Frame::Measure {
                    table,
                    body,
                    occurrence,
                    start,
                } => {
                    // Inline projections must stay inline: a new measure here
                    // would introduce context transition in ADDCOLUMNS.
                    if let Some(table) = table {
                        value = measure(defs, table, &format!("{prefix}child{i}"), &value);
                        reached = measure(defs, table, &format!("{prefix}ran{i}"), &reached);
                        if let Some(size) = &mut nested_size {
                            *size = measure(defs, table, &format!("{prefix}size{i}"), size);
                        }
                        let guard = if local.is_empty() && row_item.is_none() {
                            &self.guard
                        } else {
                            &self.inactive
                        };
                        if !guard.is_empty() {
                            reached = format!("IF(CALCULATE({guard}),{reached},-1)");
                        }
                        for (label, expr) in &mut local {
                            *expr = measure(defs, table, &format!("{prefix}{label}{i}"), expr);
                        }
                        if let Some(expr) = &mut count {
                            *expr = measure(defs, table, &format!("{prefix}count{i}"), expr);
                        }
                    }
                    // Freeze the child before putting it back, so a surrounding
                    // CALCULATE cannot apply the same filters to the probe twice.
                    let mut original = body.to_string();
                    let mut range = occurrence.clone();
                    for (source, child, p) in captures.drain(..) {
                        let (span, reference) =
                            source.rebuild(&p, *start, range, &child, rebuilt.take())?;
                        range = span;
                        rebuilt = Some(reference);
                    }
                    if let Some(reference) = rebuilt.take() {
                        original.replace_range(range, &reference);
                    } else {
                        let replacement = format!("{prefix}captured");
                        original.replace_range(occurrence.clone(), &replacement);
                        original = if constant {
                            // DIVIDE requires a compile-time constant. Bind the literal
                            // and verify the captured value before recombining it.
                            constant = false;
                            format!(
                                "VAR {replacement} = {}\nRETURN IF(IF(({reached}) == 1, ({value}) == {replacement}, TRUE()),\n({original}),ERROR(\"Probe constant changed\"))",
                                node.expression
                            )
                        } else {
                            format!("VAR {replacement} = {value}\nRETURN\n{original}")
                        };
                    }
                    rebuilt = Some(match table {
                        Some(table) => {
                            measure(defs, table, &format!("{prefix}rebuild{i}"), &original)
                        }
                        None => original,
                    });
                    home = table.as_deref();
                }
                Frame::Constant => constant = true,
                Frame::CheckRows => (),
                Frame::Surround(before, after) => {
                    value = format!("{before}{value}{after}");
                    reached = format!("{before}{reached}{after}");
                    if let Some(size) = &mut nested_size {
                        *size = format!("{before}{size}{after}");
                    }
                    for (_, expr) in &mut local {
                        *expr = format!("{before}{expr}{after}");
                    }
                    if let Some(expr) = &mut count {
                        *expr = format!("{before}{expr}{after}");
                    }
                }
                Frame::Rows(source) => {
                    if !(1..=1000).contains(&limit) {
                        return Err(error(
                            "probe-row-limit",
                            "Row probes need a limit from 1 to 1000 and room in the row budget.",
                        ));
                    }
                    level -= 1;
                    let p = format!("{prefix}{}", "inner".repeat(level));
                    let fits = format!("{p}fits");
                    let cap = limits.packet;
                    if checked {
                        nested_size = Some(source.size(nested_size.as_deref()));
                    }
                    // Count every reached child before building the outer packet.
                    // Keep TOCSV outside IF; its input is empty on overflow.
                    let size = if level == 0 { nested_size.take() } else { None };
                    let packet = source.packet(
                        &p,
                        &value,
                        &reached,
                        if checked { cap.max(1) } else { limit },
                        size.as_ref().map(|_| fits.as_str()),
                        levels - level - 1,
                    );
                    let packet = if let Some(size) = size {
                        format!(
                            "VAR {fits} = ({size}) <= {cap}\nRETURN IF({fits},\"\",\"{OVERFLOW}\") & ({packet})"
                        )
                    } else {
                        packet
                    };
                    captures.push((source.as_ref(), value, p));
                    value = if level == 0 {
                        count = Some(source.count());
                        packet
                    } else {
                        format!(
                            r#"FORMAT({},"0","en-US") & ":" & ({packet})"#,
                            source.count()
                        )
                    };
                    reached = "1".into();
                }
            }
        }
        let (root, sentinel) = if let Some(pair) = applied_root {
            pair
        } else if home.is_none()
            && let Some((_, seed)) = local.iter().find(|(label, _)| *label == "seedcheck")
        {
            // An inline caller has no copied measure of its own. Use the
            // calibrated seed inside the same surrounds as its application.
            (self.original.clone(), seed.clone())
        } else {
            let root = match home {
                Some(table) => measure(defs, table, &format!("{prefix}check"), &self.original),
                None => self.original.clone(),
            };
            let name = format!("{prefix}constant");
            let mut sentinel = measure(defs, home.unwrap_or(&self.home), &name, "7");
            // An inline iterator isn't itself a measure. A fresh measure
            // beside it, however, is subject to the visual's active items.
            if home.is_none()
                && let Some(item) = row_item
            {
                sentinel = match &item.visual_seed {
                    Some((guard, expected)) => {
                        format!("IF(({guard}) && {sentinel}==({expected}),7,-1)")
                    }
                    None => format!(
                        "IF({}, {sentinel}, IF({}, {}, -1))",
                        self.inactive,
                        item.guard,
                        item.sentinel(&name)
                    ),
                };
            }
            (root, sentinel)
        };
        let mut labels = vec![];
        let mut append = |suffix: &str, expr: &str| {
            let alias = format!("{prefix}{suffix}");
            labels.push(format!("[{alias}]"));
            let expr = if self.visual.ignored {
                format!("IGNORE({expr})")
            } else {
                expr.to_owned()
            };
            additions.push_str(&format!(", \"{alias}\", {expr}"));
        };
        for (suffix, expr) in
            DIAGNOSTICS
                .into_iter()
                .zip([value, reached, root, sentinel, rebuilt.unwrap()])
        {
            append(suffix, &expr)
        }
        if self.visual.padded {
            append("present", "1")
        }
        if let Some(count) = count {
            append("count", &count)
        }
        for (label, expr) in local {
            append(label, &expr);
        }
        Ok(Binding { at, labels })
    }
}

pub(super) fn index(set: &ResultSet, name: &str) -> Result<usize> {
    let mut matches = set
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == name);
    let found = matches
        .next()
        .ok_or_else(|| error("probe-column", "A required output column is missing."))?
        .0;
    if matches.next().is_some() {
        return Err(error("probe-column", "Ambiguous output column."));
    }
    Ok(found)
}

fn row_key(set: &ResultSet, row: &[Value], labels: &[String]) -> Result<BTreeMap<String, Value>> {
    labels
        .iter()
        .map(|label| Ok((label.clone(), row[index(set, label)?].clone())))
        .collect()
}

fn check_rollups(grouping: Option<&visual::Grouping>, key: &BTreeMap<String, Value>) -> Result<()> {
    let Some(grouping) = grouping else {
        return Ok(());
    };
    if grouping.rollups.is_empty() {
        return Ok(());
    }
    let mut native = BTreeMap::new();
    for (label, value) in key {
        let source = grouping.aliases.get(label).unwrap_or(label);
        if native
            .insert(source, value)
            .is_some_and(|previous| previous != value)
        {
            return Err(error(
                "probe-matrix",
                "Inconsistent aliases for one grouping key.",
            ));
        }
    }
    for flags in &grouping.rollups {
        let mut subtotal = false;
        for label in flags {
            // One axis can carry a flag for keys on both axes.
            let Some(&value) = native.get(label) else {
                continue;
            };
            let Value::Boolean(flag) = value else {
                return Err(error("probe-matrix", "Missing Boolean subtotal flag."));
            };
            if subtotal && !flag {
                return Err(error("probe-matrix", "Non-prefix subtotal."));
            }
            if *flag {
                for (key, _, _) in grouping
                    .columns
                    .iter()
                    .filter(|(_, _, f)| f.as_ref() == Some(label))
                {
                    if native.get(key).is_some_and(|v| **v != Value::Blank) {
                        return Err(error("probe-matrix", "Populated key in a rolled-up group."));
                    }
                }
            }
            subtotal = *flag;
        }
    }
    Ok(())
}

fn well_formed(sets: &[ResultSet]) -> bool {
    sets.iter().all(|s| {
        s.rows.iter().all(|r| r.len() == s.columns.len())
            && s.columns
                .iter()
                .map(|c| &c.name)
                .collect::<HashSet<_>>()
                .len()
                == s.columns.len()
    })
}

fn comparable(sets: &[ResultSet]) -> Result<()> {
    if sets
        .iter()
        .flat_map(|set| set.rows.iter().flatten())
        .any(|v| matches!(v,Value::Double(n) if n.is_nan()))
    {
        return Err(error(
            "probe-nan",
            "Cannot establish equality for an original NaN result.",
        ));
    }
    Ok(())
}

impl Analysis {
    pub(super) fn address_query(&self) -> Option<String> {
        if let Some(member) = &self.visual.member {
            return Some(format!(
                "{}\nEVALUATE ROW(\"{}member\",{})",
                self.query, self.prefix, member.expression
            ));
        }
        // Ask the engine for both the ordered keys and the index it
        // assigns to a copy of each key, not the first result's order.
        let axis = self.visual.unordered.as_ref()?;
        let h = &axis.heads;
        let p = &self.prefix;
        let mut copies = String::new();
        let mut order = vec![];
        let mut sort = String::new();
        for (i, (_, term, asc)) in axis.sort.iter().enumerate() {
            let dir = if *asc { "ASC" } else { "DESC" };
            copies.push_str(&format!(r#", "{p}key{i}", {term}"#));
            order.push(format!("{term} {dir}"));
            sort.push_str(&format!(", {term}, {dir}"));
        }
        Some(format!(
            "{}\nEVALUATE {h} ORDER BY {}\nEVALUATE SUBSTITUTEWITHINDEX(ADDCOLUMNS({h}{copies}),\"{p}index\",{h}{sort}) ORDER BY [{p}index]",
            self.query,
            order.join(",")
        ))
    }

    pub(super) fn check_address(&mut self, base: &[ResultSet], sets: &[ResultSet]) -> Result<()> {
        comparable(base)?;
        if let Some(member) = &mut self.visual.member {
            let bad = || {
                error(
                    "probe-constructor",
                    "Missing or changed constructor occurrence.",
                )
            };
            let (witness, original) = sets.split_last().ok_or_else(bad)?;
            if original != base || !well_formed(sets) || witness.rows.len() != 1 {
                return Err(bad());
            }
            let column = index(witness, &format!("[{}member]", self.prefix))?;
            member.value = Some(witness.rows[0][column].clone());
            return Ok(());
        }
        let bad = || {
            error(
                "probe-matrix",
                "Cannot verify the complete secondary key to index mapping.",
            )
        };
        let [original @ .., ordered, indexed] = sets else {
            return Err(bad());
        };
        let heads = base.get(self.visual.axis).ok_or_else(bad)?;
        if original != base
            || !well_formed(sets)
            || ordered.columns != heads.columns
            || ordered.rows.len() != heads.rows.len()
            || indexed.rows.len() != heads.rows.len()
        {
            return Err(bad());
        }
        let axis = self.visual.unordered.as_mut().ok_or_else(bad)?;
        let idx = index(indexed, &format!("[{}index]", self.prefix))?;
        let copies = axis
            .sort
            .iter()
            .enumerate()
            .map(|(i, (key, ..))| {
                Ok((
                    index(ordered, key)?,
                    index(indexed, &format!("[{}key{i}]", self.prefix))?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut order = Vec::new();
        for (n, (key, row)) in ordered.rows.iter().zip(&indexed.rows).enumerate() {
            let pos = heads.rows.iter().position(|r| r == key).ok_or_else(bad)?;
            if order.contains(&pos)
                || row[idx] != Value::Integer(n as i64)
                || copies.iter().any(|&(k, c)| key[k] != row[c])
            {
                return Err(bad());
            }
            order.push(pos);
        }
        axis.order = order;
        Ok(())
    }

    pub(super) fn locate(&self, sets: &[ResultSet], cell: &Cell) -> Result<usize> {
        comparable(sets)?;
        let v = &self.visual;
        if sets.len() != v.count || !well_formed(sets) {
            return Err(error(
                "probe-results",
                "Incomplete or ambiguous baseline schema.",
            ));
        }
        let set = &sets[v.result];
        let column = index(set, &cell.column)?;
        if cell.row.len() != v.keys.len() + v.secondary.len()
            || !v
                .keys
                .iter()
                .chain(&v.secondary)
                .all(|k| cell.row.contains_key(k))
        {
            return Err(error(
                "probe-key",
                "Supply every typed grouping key and subtotal flag, without extra columns.",
            ));
        }
        let mut mapping = vec![];
        let matrix = !v.secondary.is_empty();
        if matrix {
            for row in &sets[v.axis].rows {
                let keys = row_key(&sets[v.axis], row, &v.secondary)?;
                check_rollups(v.grouping.as_ref(), &keys)?;
                if mapping.contains(&keys) {
                    return Err(error(
                        "probe-matrix",
                        "Duplicate secondary keys in the ordered axis.",
                    ));
                }
                mapping.push(keys);
            }
        }
        let mut found = None;
        for (i, row) in set.rows.iter().enumerate() {
            if let Some(member) = &v.member
                && member.value.as_ref() != Some(&row[column])
            {
                continue;
            }
            let mut key = row_key(set, row, &v.keys)?;
            if matrix {
                let bad = || error("probe-matrix", "Missing or invalid zero-based ColumnIndex.");
                let n = match row[index(set, &v.index)?] {
                    // A left join keeps headers with no cell inside the column window.
                    Value::Blank if row[column] == Value::Blank => {
                        check_rollups(v.grouping.as_ref(), &key)?;
                        continue;
                    }
                    Value::Integer(n) => n,
                    _ => return Err(bad()),
                };
                let mut pos = usize::try_from(n).map_err(|_| bad())?;
                if let Some(axis) = &v.unordered {
                    pos = *axis.order.get(pos).ok_or_else(bad)?;
                }
                let extra = mapping.get(pos).ok_or_else(bad)?;
                key.extend(extra.clone());
                check_rollups(v.grouping.as_ref(), &key)?;
            }
            if key == cell.row && found.replace(i).is_some() {
                return Err(error(
                    "probe-ambiguous",
                    "More than one baseline row matches the cell.",
                ));
            }
        }
        if v.member.is_some() && found.is_none() {
            return Err(error(
                "probe-constructor",
                "No exact typed match for the expression; the constructor may have coerced it.",
            ));
        }
        found.ok_or_else(|| {
            error(
                "probe-missing",
                "The requested cell is not in the baseline result.",
            )
        })
    }
}

impl Plan<'_> {
    pub(super) fn packet_rows(&self, sets: &[ResultSet]) -> u32 {
        self.probes
            .iter()
            .filter(|p| self.analysis.source(p.at).is_some())
            .map(|p| packet_rows(sets, &p.labels[0]))
            .fold(0, u32::saturating_add)
    }

    #[cfg(test)]
    pub fn locate(&self, sets: &[ResultSet], cell: &Cell) -> Result<usize> {
        self.analysis.locate(sets, cell)
    }

    #[cfg(test)]
    pub fn compare(
        &self,
        base: &[ResultSet],
        actual: &[ResultSet],
        cell: &Cell,
        row: usize,
    ) -> Result<Answer> {
        self.single(base, actual, cell, row, None)
    }

    pub fn single(
        &self,
        base: &[ResultSet],
        actual: &[ResultSet],
        cell: &Cell,
        row: usize,
        proof: Option<&str>,
    ) -> Result<Answer> {
        let [probe] = &self.probes[..] else {
            return Err(error("probe-path", "Expected exactly one probe."));
        };
        self.compare_with(base, actual, cell, row, proof)
            .and_then(|mut samples| samples.pop().unwrap().value)
            .map_err(|mut d| {
                d.span = self.analysis.nodes[probe.at].span.clone();
                d
            })
    }

    #[cfg(test)]
    pub fn compare_all(
        &self,
        base: &[ResultSet],
        actual: &[ResultSet],
        cell: &Cell,
        row: usize,
    ) -> Result<Vec<Sample>> {
        self.compare_with(base, actual, cell, row, None)
    }

    pub fn compare_with(
        &self,
        base: &[ResultSet],
        actual: &[ResultSet],
        cell: &Cell,
        row: usize,
        proof: Option<&str>,
    ) -> Result<Vec<Sample>> {
        let bindings = self.verified(base, actual)?;
        let v = &self.analysis.visual;
        let set = &actual[v.result];
        let root = index(set, &cell.column)?;
        let values = &set.rows[row];
        self.samples(bindings, root, values, proof)
    }

    pub(super) fn verified(
        &self,
        base: &[ResultSet],
        actual: &[ResultSet],
    ) -> Result<Vec<(&Binding, Vec<usize>)>> {
        comparable(base)?;
        let v = &self.analysis.visual;
        let changed = || {
            error(
                "probe-changed",
                "Adding the probe changed an original result, column, row order or value.",
            )
        };
        if base.len() != actual.len() || !well_formed(actual) {
            return Err(changed());
        }
        let set = &actual[v.result];
        let mut extras = HashSet::new();
        let bindings = self
            .probes
            .iter()
            .map(|probe| {
                let columns = probe
                    .labels
                    .iter()
                    .map(|label| {
                        let column = index(set, label)?;
                        if !extras.insert(column) {
                            return Err(error("probe-column", "Duplicate diagnostic label."));
                        }
                        Ok(column)
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok((probe, columns))
            })
            .collect::<Result<Vec<_>>>()?;
        for (i, (a, b)) in base.iter().zip(actual).enumerate() {
            // A shared DEFINE variable can surface the same fresh columns
            // in several results. Strip only those exact diagnostic labels.
            let kept: Vec<_> = (0..b.columns.len())
                .filter(|n| {
                    if i == v.result {
                        !extras.contains(n)
                    } else {
                        !self
                            .probes
                            .iter()
                            .any(|p| p.labels.contains(&b.columns[*n].name))
                    }
                })
                .collect();
            if !a.columns.iter().eq(kept.iter().map(|&j| &b.columns[j]))
                || a.rows.len() != b.rows.len()
                || a.rows
                    .iter()
                    .zip(&b.rows)
                    .any(|(x, y)| !x.iter().eq(kept.iter().map(|&j| &y[j])))
            {
                return Err(changed());
            }
        }
        Ok(bindings)
    }

    fn samples(
        &self,
        bindings: Vec<(&Binding, Vec<usize>)>,
        root: usize,
        values: &[Value],
        proof: Option<&str>,
    ) -> Result<Vec<Sample>> {
        let v = &self.analysis.visual;
        let mut presence = None;
        bindings
            .into_iter()
            .map(|(probe, columns)| {
                if v.padded {
                    let marker = &values[columns[5]];
                    if !matches!(marker, Value::Blank | Value::Integer(1))
                        || presence
                            .replace(marker)
                            .is_some_and(|prior| prior != marker)
                    {
                        return Err(error(
                            "probe-context",
                            "Inconsistent core presence markers.",
                        ));
                    }
                }
                let checked = &columns[..5 + usize::from(v.padded)];
                let value = match checked_value(values, root, checked) {
                    Err(d) if !matches!(d.code.as_str(), "probe-padded" | "probe-unreached" | "probe-calculation-context") => {
                        return Err(d);
                    }
                    Err(d) => Err(d),
                    Ok(value) => {
                        // A caller may cancel the error or coerce its type.
                        // Check the application itself before accepting its child.
                        if let [actual, expanded, rebuilt, seed] = &columns[checked.len()..] {
                            if values[*seed] != Value::Integer(7) {
                                return Err(error(
                                    "probe-sentinel",
                                    "The item changed the fresh seed unexpectedly.",
                                ));
                            }
                            if values[*actual] != values[*expanded]
                                || values[*actual] != values[*rebuilt]
                            {
                                return Err(error(
                                    "probe-recombination",
                                    "The reconstructed item differs at its call site.",
                                ));
                            }
                        }
                        if let Some(source) = self.analysis.source(probe.at) {
                            if matches!(&value, Value::String(packet) if packet.starts_with(OVERFLOW)) {
                                return Err(error("probe-row-limit","The complete row packet exceeds the remaining budget."));
                            }
                            let node = self.analysis.nodes[probe.at].path.last().unwrap();
                            let count = &values[columns[checked.len()]];
                            let checked = self.analysis.needs_proof(probe.at);
                            let inner: Vec<_> = self.analysis.sources(probe.at).skip(1).collect();
                            let item = self.analysis.frames[probe.at].iter().any(|f|
                                matches!(f, Frame::Applied(_) | Frame::Consumed(_)));
                            if item && matches!(&value, Value::String(s) if s.contains("|X|!")) {
                                return Err(error("probe-calculation-context",
                                    "A row failed the item selection, seed, reconstruction or value encoding check."));
                            }
                            if checked {
                                rows::Proof::compare(&value, count, proof, inner.len())?;
                            }
                            let (set, info) = source.decode(
                                &value,
                                count,
                                rows::Display {
                                    limit: self.limit,
                                    checked,
                                    inner: &inner,
                                },
                                &probe.labels[0],
                                node,
                            )?;
                            if item && info.truncated {
                                return Err(error("probe-row-limit","The complete calculation-item row set exceeds the display limit."));
                            }
                            if info.truncated && (v.partial.is_some() || v.grouping.as_ref().is_some_and(|g|
                                self.analysis.sources(probe.at).take(inner.len()).any(|s| s.split_parent(g)))) {
                                return Err(error("probe-row-limit", "The complete partly grouped rows exceed the display limit."));
                            }
                            if info.truncated && (v.member.is_some() || v.unordered.is_some() || inner.len() == 2) {
                                return Err(error("probe-row-limit", "The complete constructor, unsorted matrix or third-level rows exceed the display limit."));
                            }
                            // No materialized leaf exists if every middle bag is empty.
                            // The bound leaf still distinguishes a scalar from a table.
                            let leaf = inner.last().copied().unwrap_or(source);
                            Ok(Answer::Rows(set, info, leaf.scalar().then(|| probe.labels[0].clone())))
                        } else {
                            Ok(Answer::Scalar(value))
                        }
                    }
                };
                Ok(Sample {
                    at: probe.at,
                    column: probe.labels[0].clone(),
                    value,
                })
            })
            .collect()
    }
}

fn checked_value(values: &[Value], root: usize, extras: &[usize]) -> Result<Value> {
    if extras.len() == 6 && values[extras[5]] != Value::Integer(1) {
        return Err(error(
            "probe-padded",
            "Power BI filled this gap; there is no evaluated core cell.",
        ));
    }
    if values[extras[1]] == Value::Integer(-1) {
        return Err(error(
            "probe-calculation-context",
            "An active calculation item can change the value, test measure identity or has unknown behavior.",
        ));
    }
    if values[extras[3]] != Value::Integer(7) {
        return Err(error(
            "probe-sentinel",
            "The constant measure changed in this context.",
        ));
    }
    if values[extras[2]] != values[root] {
        return Err(error(
            "probe-root",
            "The copied root differs from the original measure.",
        ));
    }
    if values[extras[1]] == Value::Blank {
        return Err(error("probe-unreached", "The selected branch did not run."));
    }
    if values[extras[1]] != Value::Integer(1) {
        return Err(error(
            "probe-context",
            "Cannot establish branch reachability.",
        ));
    }
    if values[extras[4]] != values[extras[2]] {
        return Err(error(
            "probe-recombination",
            "Putting the child back did not reconstruct the original measure.",
        ));
    }
    Ok(values[extras[0]].clone())
}
