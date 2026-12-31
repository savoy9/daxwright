//! Plan a rename against complete in-memory documents. No edit escapes until
//! the candidate model and queries have been loaded and bound again.

use crate::{
    Bindings, NodeId, SourceKind, Target,
    bind::{bind_with_outputs, same},
    bind_model,
    impact::{QueryShape, compare_outputs, select},
    lookup,
};
use dax_contract::impact::{Object, QueryOutput, RenameEdit};
use dax_core::{NodeKind, is_valid_bare_identifier, quote_bracketed_name, quote_table_name};
use dax_model::{Expression, Load, Model, load_tmdl};
use std::{collections::BTreeMap, ops::Range};

mod metadata;

pub struct Plan {
    pub selected: Object,
    pub edits: Vec<RenameEdit>,
    /// Only changed files, ready to write without reconstructing any formatting.
    pub changed: BTreeMap<String, String>,
    pub query_outputs: Vec<QueryOutput>,
    pub original: Load,
}

type Files = [(String, String)];

pub fn plan(tmdl: &Files, queries: &Files, selector: &str, new: &str) -> Result<Plan, String> {
    let mut sources = BTreeMap::new();
    for (path, text) in tmdl.iter().chain(queries) {
        if sources.insert(path, text).is_some() {
            return Err(format!("Duplicate input file: {path}"));
        }
    }
    let load = |changed: &BTreeMap<String, String>| {
        let load = load_tmdl(
            tmdl.iter()
                .map(|(path, text)| (path.as_str(), changed.get(path).unwrap_or(text).as_str())),
        );
        if let Some(d) = load.diagnostics.first() {
            return Err(format!(
                "{}:{}: {}",
                d.source.file, d.source.bytes.start, d.message
            ));
        }
        Ok(load)
    };
    let original = load(&BTreeMap::new())?;
    let selected = select(&original.model, selector)?;
    let rename = Rename {
        old: &selected,
        new,
    };
    rename.validate(&original.model)?;
    let mut edits = Vec::new();
    let metadata = metadata::collect(
        &original.model,
        tmdl,
        &BTreeMap::new(),
        Some(&rename),
        &mut edits,
    )?;
    let before = analyse(
        &original.model,
        queries,
        &BTreeMap::new(),
        Some(&rename),
        &mut edits,
    )?;
    edits.sort_by(|a, b| (&a.path, a.start).cmp(&(&b.path, b.start)));
    let mut changed = BTreeMap::new();
    for group in edits.chunk_by_mut(|a, b| a.path == b.path) {
        let path = group[0].path.clone();
        let text = sources[&path];
        let mut result = String::new();
        let mut cursor = 0;
        for edit in group {
            let invalid = || {
                format!(
                    "{}:{}: invalid or overlapping rename edits.",
                    edit.path, edit.start
                )
            };
            result.push_str(text.get(cursor..edit.start).ok_or_else(invalid)?);
            edit.original = text.get(edit.start..edit.end).ok_or_else(invalid)?.into();
            result.push_str(&edit.replacement);
            cursor = edit.end;
        }
        result.push_str(&text[cursor..]);
        if result.len() > u32::MAX as usize {
            return Err("Edited file exceeds the parser's byte limit.".into());
        }
        changed.insert(path, result);
    }
    let candidate = load(&changed)?;
    let actual = metadata::collect(&candidate.model, tmdl, &changed, None, &mut Vec::new())?;
    if metadata != actual {
        return Err("Rename changed a TMDL binding.".into());
    }
    let after = analyse(&candidate.model, queries, &changed, None, &mut Vec::new())?;
    if before.bodies.len() != after.bodies.len() {
        return Err("Rename changed the number of DAX expressions.".into());
    }
    for (a, b) in before.bodies.iter().zip(&after.bodies) {
        if a.property != b.property || a.path != b.path || a.targets != b.targets {
            return Err(format!(
                "{}:{}: rename would change a binding in {}.",
                a.path, a.start, a.property
            ));
        }
    }
    let mut query_outputs = Vec::new();
    for (path, old) in before.outputs {
        query_outputs.extend(compare_outputs(&path, Some(&old), after.outputs.get(&path)));
    }
    Ok(Plan {
        selected,
        edits,
        changed,
        query_outputs,
        original,
    })
}

struct Rename<'a> {
    old: &'a Object,
    new: &'a str,
}

impl Rename<'_> {
    fn matches(&self, kind: &str, table: Option<&str>, name: &str) -> bool {
        self.old.kind == kind
            && same(name, &self.old.name)
            && match (self.old.table.as_deref(), table) {
                (None, None) => true,
                (Some(a), Some(b)) => same(a, b),
                _ => false,
            }
    }

    fn validate(&self, model: &Model) -> Result<(), String> {
        let name = self.new;
        if name.trim() != name
            || name.is_empty()
            || name.chars().any(char::is_control)
            || name.encode_utf16().count() > 100
            || name == self.old.name
        {
            return Err("Expected a different, nonempty name of at most 100 UTF-16 units without surrounding whitespace or control characters.".into());
        }
        let collision = |other: &str| same(other, name) && !same(other, &self.old.name);
        let conflict = match self.old.kind.as_str() {
            "table" => model
                .tables
                .iter()
                .any(|t| collision(&t.name) || t.calendars.iter().any(|c| same(&c.name, name))),
            "function" => {
                if !name.split('.').all(is_valid_bare_identifier) || lookup(name).is_some() {
                    return Err(format!("Invalid or built-in function name: {name}."));
                }
                model.functions.iter().any(|f| collision(&f.name))
            }
            "column" | "measure" => self.member_collision(model),
            _ => {
                return Err(
                    "Only measures, columns, tables and model functions can be renamed.".into(),
                );
            }
        };
        if conflict {
            return Err(format!(
                "The new name collides with an existing object: {name}."
            ));
        }
        Ok(())
    }

    fn member_collision(&self, model: &Model) -> bool {
        let mut introduced = vec![self.new.to_lowercase()];
        let mut existing = std::collections::HashSet::new();
        for t in &model.tables {
            let home = self.old.table.as_ref() == Some(&t.name);
            if home {
                for c in &t.columns {
                    if !self.matches("column", Some(&t.name), &c.name) {
                        existing.insert(c.name.to_lowercase());
                    }
                }
                existing.extend(t.hierarchies.iter().map(|h| h.name.to_lowercase()));
            }
            if !home && self.old.kind != "measure" {
                continue;
            }
            for m in &t.measures {
                let selected = self.matches("measure", Some(&t.name), &m.name);
                if !selected {
                    existing.insert(m.name.to_lowercase());
                }
                for (suffix, expr) in [
                    ("goal", &m.kpi_target),
                    ("status", &m.kpi_status),
                    ("trend", &m.kpi_trend),
                ] {
                    if expr.is_some() {
                        if selected {
                            introduced.push(format!("_{} {suffix}", self.new.to_lowercase()));
                        } else {
                            existing.insert(format!("_{} {suffix}", m.name.to_lowercase()));
                        }
                    }
                }
            }
        }
        introduced.iter().any(|name| existing.contains(name))
    }

    // Return the spelling to edit, but also map the entire binding to its
    // expected identity after the rename (including implicit table owners).
    fn map(&self, target: &mut Target) -> Option<String> {
        let table = |home: &mut String| {
            if self.matches("table", None, home) {
                *home = self.new.into();
                true
            } else {
                false
            }
        };
        let suffix = match target {
            Target::KpiGoal(_) => Some("Goal"),
            Target::KpiStatus(_) => Some("Status"),
            Target::KpiTrend(_) => Some("Trend"),
            _ => None,
        };
        match target {
            Target::Table(t) => table(t).then(|| quote_table_name(self.new)),
            Target::Calendar { table: t, .. } => {
                table(t);
                None
            }
            Target::Column { table: t, name } => {
                table(t);
                self.matches("column", Some(t), name).then(|| {
                    *name = self.new.into();
                    quote_bracketed_name(name)
                })
            }
            Target::Measure(m)
            | Target::KpiGoal(m)
            | Target::KpiStatus(m)
            | Target::KpiTrend(m) => {
                table(&mut m.table);
                self.matches("measure", Some(&m.table), &m.name).then(|| {
                    m.name = self.new.into();
                    match suffix {
                        Some(s) => quote_bracketed_name(&format!("_{} {s}", self.new)),
                        None => quote_bracketed_name(self.new),
                    }
                })
            }
            Target::Function(f) if self.matches("function", None, f) => {
                *f = self.new.into();
                Some(f.clone())
            }
            _ => None,
        }
    }
}

fn edit(path: &str, range: Range<usize>, replacement: String) -> RenameEdit {
    RenameEdit {
        path: path.into(),
        start: range.start,
        end: range.end,
        original: String::new(),
        replacement,
    }
}

#[derive(Default)]
struct Analysis {
    bodies: Vec<Body>,
    outputs: BTreeMap<String, QueryShape>,
}

struct Body {
    path: String,
    property: &'static str,
    start: usize,
    targets: Vec<Target>,
}

fn analyse(
    model: &Model,
    queries: &Files,
    changed: &BTreeMap<String, String>,
    rename: Option<&Rename>,
    edits: &mut Vec<RenameEdit>,
) -> Result<Analysis, String> {
    let mut result = Analysis::default();
    for b in bind_model(model) {
        let source = b
            .expression
            .file_span(0..0)
            .ok_or("No TMDL source for expression.")?;
        let mut body = Body {
            path: source.file.to_string(),
            start: source.bytes.start,
            property: b.property,
            targets: Vec::new(),
        };
        body.collect(
            &b.bindings,
            b.expression.text(),
            Some(b.expression),
            rename,
            edits,
        )?;
        result.bodies.push(body);
    }
    for (path, original) in queries {
        let text = changed.get(path).unwrap_or(original);
        let dax = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut sets = Vec::new();
        let bindings = bind_with_outputs(model, dax, SourceKind::Query, None, Some(&mut sets));
        let mut body = Body {
            path: path.clone(),
            start: text.len() - dax.len(),
            property: "query",
            targets: Vec::new(),
        };
        body.collect(&bindings, dax, None, rename, edits)?;
        result.outputs.insert(path.clone(), QueryShape(sets));
        result.bodies.push(body);
    }
    Ok(result)
}

impl Body {
    fn collect(
        &mut self,
        bindings: &Bindings,
        text: &str,
        expr: Option<&Expression>,
        rename: Option<&Rename>,
        edits: &mut Vec<RenameEdit>,
    ) -> Result<(), String> {
        let tree = &bindings.syntax;
        let offset = |i| {
            expr.and_then(|e| e.file_offset(i))
                .unwrap_or(self.start + i)
        };
        let error =
            |i, msg: &str| format!("{}:{} ({}): {msg}", self.path, offset(i), self.property);
        if let Some(d) = tree.diagnostics.first() {
            return Err(error(d.span.start as usize, d.code.default_message()));
        }
        if let Some(d) = bindings.diagnostics.first() {
            return Err(error(d.span.start, &d.message));
        }
        if expr.is_none()
            && let Some(d) = crate::check::query_error(bindings, text)
        {
            return Err(error(d.span.start as usize, &d.message));
        }
        let mut nodes = Vec::new();
        let mut counts = std::collections::HashMap::new();
        // Dotted function names can add syntax nodes. Compare local producers
        // by ordinal within their kind, not by raw arena index.
        let mut ordinals = Vec::new();
        for (i, node) in tree.nodes.iter().enumerate() {
            let id = NodeId::new(i as u32).unwrap();
            let count = counts.entry(node.kind).or_insert(0);
            ordinals.push(NodeId::new(*count).unwrap());
            *count += 1;
            if let Some(r) = rename
                && r.old.kind == "table"
                && !same(&r.old.name, r.new)
                && let Some(token) = tree.declaration(id).and_then(|d| d.name.token())
                && same(&tree.tokens[token.index()].value_text(text), r.new)
            {
                return Err(error(
                    tree.tokens[token.index()].span.start as usize,
                    "The table name collides with a local declaration.",
                ));
            }
            if matches!(
                node.kind,
                NodeKind::MeasureDefinition | NodeKind::ColumnDefinition
            ) && let Some(name) = tree.declaration(id).and_then(|d| d.name.node())
                && let Some((q, _)) = tree.qualified_name(name)
            {
                nodes.push(q);
            }
        }
        for r in tree.references(text) {
            if let Some((q, m)) = tree.qualified_name(r.node) {
                nodes.push(q);
                nodes.push(m);
            } else {
                nodes.push(r.node);
            }
        }
        for id in nodes {
            let at = tree.trimmed_span(id);
            let start = at.start as usize;
            let mut target = bindings.target(id).cloned().unwrap_or(Target::Unresolved);
            match &mut target {
                Target::Variable(id)
                | Target::Parameter(id)
                | Target::QueryMeasure(id)
                | Target::QueryFunction(id)
                | Target::QueryColumn(id)
                | Target::QueryTable(id) => *id = ordinals[id.index()],
                Target::Unknown | Target::Unresolved | Target::Ambiguous => {
                    return Err(error(start, "Cannot bind this name uniquely."));
                }
                Target::QueryParameter(_) if expr.is_some() => {
                    return Err(error(start, "Unexpected query parameter."));
                }
                _ => {}
            }
            if let Some(replacement) = rename.and_then(|r| r.map(&mut target)) {
                if matches!(target, Target::Function(_))
                    && (at.text(text).contains(['/', '\r', '\n']) || at.text(text).contains("--"))
                {
                    return Err(error(
                        start,
                        "Cannot preserve trivia inside this function name.",
                    ));
                }
                let replacement = match expr {
                    Some(e) => e.source_replacement(replacement),
                    None => replacement,
                };
                edits.push(edit(
                    &self.path,
                    offset(start)..offset(at.end() as usize),
                    replacement,
                ));
            }
            self.targets.push(target);
        }
        Ok(())
    }
}
