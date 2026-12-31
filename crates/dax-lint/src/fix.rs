//! Batch the linter's checked replacements against the original UTF-8 files.
use crate::edits::same_bindings;
use dax_contract::{Diagnostic, Source};
use dax_core::SourceKind;
use dax_model::{Expression, Model};
use dax_semantics::{Bindings, bind, bind_model};
use serde::Serialize;
use std::collections::BTreeMap;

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
        let sources: BTreeMap<_, _> = files.iter().map(|(p, s)| (p, s)).collect();
        let mut plan = Self {
            edits: Vec::new(),
            changed: BTreeMap::new(),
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

    pub fn verify_model(&self, before: &Model, after: &Model) -> Result<(), String> {
        let mut candidate = bind_model(after);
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
            verify(
                self.for_file(path),
                (&a.bindings, a.expression.text(), Some(a.expression)),
                (&b.bindings, b.expression.text(), Some(b.expression)),
            )
            .map_err(|e| format!("{path}: {} ({}): {e}", a.object, a.property))?;
        }
        if candidate.next().is_some() {
            return Err(missing.into());
        }
        Ok(())
    }

    pub fn verify_queries(&self, model: &Model, files: &[(String, String)]) -> Result<(), String> {
        for (path, original) in files {
            let edited = self.changed.get(path).unwrap_or(original);
            let before = bind(model, original, SourceKind::Query, None);
            let after = bind(model, edited, SourceKind::Query, None);
            verify(
                self.for_file(path),
                (&before, original, None),
                (&after, edited, None),
            )
            .map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(())
    }
}

fn verify(
    edits: &[Edit],
    (before, original, a): (&Bindings, &str, Option<&Expression>),
    (after, edited, b): (&Bindings, &str, Option<&Expression>),
) -> Result<(), String> {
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
