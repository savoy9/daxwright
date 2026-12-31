//! Batch the linter's checked replacements against the original UTF-8 files.
use crate::edits::same_bindings;
use dax_contract::{Diagnostic, Source};
use dax_core::{NodeKind, SourceKind};
use dax_model::{Expression, Model};
use dax_semantics::{Bindings, bind, bind_model};
use serde::Serialize;
use std::{collections::BTreeMap, ops::Range};

#[derive(Clone, Serialize)]
pub struct Edit {
    code: String,
    path: String,
    start: usize,
    end: usize,
    replacement: String,
}

pub struct Plan {
    pub edits: Vec<Edit>,
    pub changed: BTreeMap<String, String>,
    pub skipped: Vec<Skipped>,
}

#[derive(Serialize)]
pub struct Skipped {
    path: String,
    start: usize,
    end: usize,
    reason: String,
}

impl Plan {
    pub fn new(
        files: &[(String, String)],
        diagnostics: &[Diagnostic],
        rule: Option<&str>,
    ) -> Result<Self, String> {
        let mut edits = Vec::new();
        for d in diagnostics {
            let Some(fix) = &d.fix else { continue };
            if rule.is_some_and(|name| name != d.code) {
                continue;
            }
            let (Source::Tmdl { path } | Source::DaxFile { path }) = &d.span.source else {
                return Err(format!("{}: no editable source file.", d.code));
            };
            edits.push(Edit {
                code: d.code.clone(),
                path: path.clone(),
                start: d.span.start as usize,
                end: d.span.end as usize,
                replacement: fix.replacement.clone(),
            });
        }
        edits.sort_by(|a, b| {
            (&a.path, a.start, std::cmp::Reverse(a.end)).cmp(&(
                &b.path,
                b.start,
                std::cmp::Reverse(b.end),
            ))
        });
        Self::build(files, edits, Vec::new())
    }

    fn build(
        files: &[(String, String)],
        edits: Vec<Edit>,
        skipped: Vec<Skipped>,
    ) -> Result<Self, String> {
        let sources: BTreeMap<_, _> = files.iter().map(|(p, s)| (p, s)).collect();
        let mut plan = Self {
            edits: Vec::new(),
            changed: BTreeMap::new(),
            skipped,
        };
        for group in edits.chunk_by(|a, b| a.path == b.path) {
            let path = &group[0].path;
            let text = sources
                .get(path)
                .ok_or_else(|| format!("{path}: missing lint source."))?;
            let mut output = String::new();
            let mut cursor = 0;
            for edit in group {
                // Deleting an unused VAR subsumes any fixes inside its value.
                if edit.start < cursor
                    && edit.end <= cursor
                    && plan
                        .edits
                        .last()
                        .is_some_and(|e| e.replacement.is_empty() && e.start < edit.start)
                {
                    continue;
                }
                let invalid =
                    || format!("{path}:{}: invalid or overlapping lint fixes.", edit.start);
                output.push_str(text.get(cursor..edit.start).ok_or_else(invalid)?);
                text.get(edit.start..edit.end).ok_or_else(invalid)?;
                output.push_str(&edit.replacement);
                cursor = edit.end;
                plan.edits.push(edit.clone());
            }
            output.push_str(&text[cursor..]);
            if output.len() > u32::MAX as usize {
                return Err(format!(
                    "{path}: edited file exceeds the parser's byte limit."
                ));
            }
            plan.changed.insert(path.clone(), output);
        }
        Ok(plan)
    }

    fn for_file(&self, path: &str) -> &[Edit] {
        let start = self.edits.partition_point(|e| e.path.as_str() < path);
        let end = self.edits.partition_point(|e| e.path.as_str() <= path);
        &self.edits[start..end]
    }

    /// Return false when the caller must reload the reduced set and check again.
    pub fn verify_model(
        &mut self,
        files: &[(String, String)],
        before: &Model,
        after: &Model,
    ) -> Result<bool, String> {
        let mut candidate = bind_model(after);
        let mut skipped = Vec::new();
        let missing = "Lint fixes changed the model's DAX expressions or their owners.";
        for a in bind_model(before) {
            let b = candidate.next().ok_or(missing)?;
            let file = |e: &Expression| e.file_span(0..0).map(|s| s.file);
            let path = file(a.expression);
            if (a.kind, a.table, a.object, a.property, &path)
                != (b.kind, b.table, b.object, b.property, &file(b.expression))
            {
                return Err(missing.into());
            }
            let path = path.as_deref().unwrap_or("");
            let original = a.expression.text();
            let edited = b.expression.text();
            if original == edited && unchanged(&a.bindings, &b.bindings, original) {
                continue;
            }
            let range = a
                .expression
                .file_span(0..original.len())
                .ok_or(missing)?
                .bytes;
            let edits = self.for_file(path);
            if !edits.iter().any(|e| range.contains(&e.start)) {
                return Err(format!(
                    "{path}: an unedited expression changed: {} ({}).",
                    a.object, a.property
                ));
            }
            if let Err(reason) = verify(
                edits,
                (&a.bindings, original, Some(a.expression)),
                (&b.bindings, edited, Some(b.expression)),
            ) {
                skipped.extend(reject(
                    path,
                    range,
                    edits,
                    &a.bindings,
                    Some(a.expression),
                    format!("{} ({}): {reason}", a.object, a.property),
                ));
            }
        }
        if candidate.next().is_some() {
            return Err(missing.into());
        }
        self.exclude(files, skipped)
    }

    pub fn verify_queries(
        &mut self,
        model: &Model,
        files: &[(String, String)],
    ) -> Result<bool, String> {
        let mut skipped = Vec::new();
        for (path, original) in files {
            let Some(edited) = self.changed.get(path) else {
                continue;
            };
            let before = bind(model, original, SourceKind::Query, None);
            let after = bind(model, edited, SourceKind::Query, None);
            let edits = self.for_file(path);
            if let Err(reason) = verify(edits, (&before, original, None), (&after, edited, None)) {
                skipped.extend(reject(
                    path,
                    0..original.len(),
                    edits,
                    &before,
                    None,
                    reason,
                ));
            }
        }
        self.exclude(files, skipped)
    }

    fn exclude(
        &mut self,
        files: &[(String, String)],
        skipped: Vec<Skipped>,
    ) -> Result<bool, String> {
        if skipped.is_empty() {
            return Ok(true);
        }
        let mut edits = std::mem::take(&mut self.edits);
        let count = edits.len();
        edits.retain(|e| {
            !skipped
                .iter()
                .any(|s| s.path == e.path && (s.start..s.end).contains(&e.start))
        });
        if count == edits.len() {
            return Err("Could not isolate failed lint fixes.".into());
        }
        self.skipped.extend(skipped);
        *self = Self::build(files, edits, std::mem::take(&mut self.skipped))?;
        Ok(false)
    }
}

fn unchanged(before: &Bindings, after: &Bindings, text: &str) -> bool {
    // Identical source gives identical node IDs, even with parser recovery.
    before.diagnostics == after.diagnostics
        && before
            .syntax
            .references(text)
            .all(|r| before.target(r.node) == after.target(r.node))
}

fn reject(
    path: &str,
    range: Range<usize>,
    edits: &[Edit],
    before: &Bindings,
    expression: Option<&Expression>,
    reason: String,
) -> Vec<Skipped> {
    let tree = &before.syntax;
    let mut deferred = Vec::new();
    // Each VAR deletion is valid alone, but removing every declaration leaves
    // a bare RETURN (or DEFINE). Keep the last one and recheck the subset.
    if let Some(root) = tree.root() {
        for scope in tree.descendant_nodes(root, true) {
            if !matches!(
                tree.nodes[scope.index()].kind,
                NodeKind::VariableExpression | NodeKind::DefineSection
            ) {
                continue;
            }
            let deletion = |id| {
                let start = tree.trimmed_span(id).start as usize;
                let start = expression
                    .and_then(|e| e.file_offset(start))
                    .unwrap_or(start);
                edits
                    .iter()
                    .find(|e| e.start == start && e.code == "unused-variable")
            };
            if let Some(all) = tree
                .declarations(scope)
                .map(deletion)
                .collect::<Option<Vec<_>>>()
                && let [_, .., last] = all.as_slice()
            {
                deferred.push(Skipped {
                    path: path.into(),
                    start: last.start,
                    end: last.end,
                    reason: "Kept the final VAR to preserve its scope.".into(),
                });
            }
        }
    }
    if deferred.is_empty() {
        deferred.push(Skipped {
            path: path.into(),
            start: range.start,
            end: range.end,
            reason,
        });
    }
    deferred
}

fn verify(
    edits: &[Edit],
    (before, original, a): (&Bindings, &str, Option<&Expression>),
    (after, edited, b): (&Bindings, &str, Option<&Expression>),
) -> Result<(), String> {
    // The parser accepts an empty DEFINE, but a query needs a definition there.
    let tree = &after.syntax;
    if b.is_none()
        && let Some(root) = tree.root()
        && tree
            .children(root)
            .iter()
            .filter_map(|c| c.node())
            .any(|id| {
                tree.nodes[id.index()].kind == NodeKind::DefineSection
                    && tree.declarations(id).next().is_none()
            })
    {
        return Err("Lint fixes would leave an empty DEFINE.".into());
    }
    // A TMDL span includes indentation, CRLFs and doubled quotes that aren't
    // in the parsed DAX. Translate both declaration offsets to file bytes.
    let offset = |expr: Option<&Expression>, i: u32| {
        expr.and_then(|e| e.file_offset(i as usize))
            .unwrap_or(i as usize)
    };
    same_bindings(
        before,
        original,
        after,
        edited,
        |span| {
            let start = offset(a, span.start);
            let end = offset(a, span.end());
            edits
                .iter()
                .any(|e| e.replacement.is_empty() && e.start <= start && end <= e.end)
        },
        |old, new| {
            let start = offset(a, old);
            let expected = edits
                .iter()
                .take_while(|e| e.end <= start)
                .fold(start, |n, e| n - (e.end - e.start) + e.replacement.len());
            expected == offset(b, new)
        },
    )
}
