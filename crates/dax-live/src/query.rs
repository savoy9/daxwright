use crate::Edits;
use dax_analysis::{Analysis, FingerprintMode::Digest, InputError};
use dax_contract::{Diagnostic, FingerprintSource, InputFingerprint, Severity, Source, SourceSpan};
use dax_core::{LineIndex, NodeKind as N, ParseArena, ParseOptions, SourceKind, TokenKind, parse};
use dax_model::Expression;
use std::ops::Range;

#[derive(Clone, Copy)]
pub enum Dax<'a> {
    Query(&'a str),
    Expression(&'a str),
}

impl Dax<'_> {
    /// Fingerprint the complete input, never the replay with generated definitions.
    pub fn fingerprint(self) -> InputFingerprint {
        let (text, source_kind, kind) = match self {
            Self::Query(text) => (text, SourceKind::Query, FingerprintSource::Query),
            Self::Expression(text) => (text, SourceKind::Expression, FingerprintSource::Expression),
        };
        let unavailable = |reason: &str| InputFingerprint::Unavailable {
            unavailable: reason.into(),
        };
        if text.len() > u32::MAX as usize {
            return unavailable("Input exceeds the parser size limit.");
        }
        let Ok(doc) = dax_core::Document::parse(
            text.to_owned(),
            ParseOptions {
                source_kind,
                ..Default::default()
            },
        ) else {
            return unavailable("Cannot construct the DAX document.");
        };
        let analysis = match Analysis::new(&doc) {
            Ok(analysis) => analysis,
            Err(InputError::Empty) => return unavailable("Empty DAX."),
            Err(error) if error.is_limit_exceeded() => {
                return unavailable("Parser limit exceeded.");
            }
            Err(InputError::Invalid(_)) => return unavailable("Invalid DAX syntax."),
        };
        let keys = match analysis.fingerprints(Digest, Digest) {
            Ok(keys) => keys,
            Err(error) => return unavailable(&error.to_string()),
        };
        let (Some(exact), Some(shape)) = (keys.normalized, keys.parameterized) else {
            return unavailable("Incomplete fingerprint pair.");
        };
        InputFingerprint::Available {
            version: exact.version,
            source_kind: kind,
            exact: format!("{:032x}", u128::from_be_bytes(exact.digest)),
            shape: format!("{:032x}", u128::from_be_bytes(shape.digest)),
        }
    }
}

struct Segment<'a> {
    generated: Range<usize>,
    original: usize,
    body: Option<&'a Expression>,
}

/// A read-only DAX statement and its original input positions.
pub struct Query<'a> {
    pub(crate) dax: String,
    pub(crate) parameters: Vec<String>,
    pub(crate) evaluations: usize,
    pub(crate) warning: Option<String>,
    segments: Vec<Segment<'a>>,
}

pub(crate) fn syntax(text: &str, source_kind: SourceKind) -> ParseArena {
    parse(
        text,
        ParseOptions {
            source_kind,
            ..Default::default()
        },
    )
}

pub(crate) fn diagnostic(code: &str, message: String, span: SourceSpan) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code: code.into(),
        message,
        span,
        severity: Severity::Error,
        location: None,
        fix: None,
    })
}

pub(crate) fn dax_span(start: u32, end: u32) -> SourceSpan {
    SourceSpan {
        source: Source::Dax,
        start,
        end,
    }
}

fn check_definitions(
    tree: &ParseArena,
    text: &str,
    edits: &Edits<'_>,
) -> Result<(), Box<Diagnostic>> {
    let Some(root) = tree.root() else {
        return Ok(());
    };
    for section in tree
        .children(root)
        .iter()
        .filter_map(|c| c.node())
        .filter(|id| tree.nodes[id.index()].kind == N::DefineSection)
    {
        for id in tree.declarations(section) {
            let kind = tree.nodes[id.index()].kind;
            let at = tree.trimmed_span(id);
            let span = dax_span(at.start, at.end());
            if !matches!(
                kind,
                N::QueryVariableDefinition | N::MeasureDefinition | N::FunctionDefinition
            ) {
                return Err(diagnostic(
                    "define-conflict",
                    "Cannot combine table, column or other structural definitions with TMDL edits."
                        .into(),
                    span,
                ));
            }
            let decl = tree.declaration(id).unwrap();
            let name = if let Some(token) = decl.name.token() {
                tree.tokens[token.index()].value_text(text).into_owned()
            } else if let Some(node) = decl.name.node() {
                let member = tree.qualified_name(node).map_or(node, |(_, m)| m);
                let span = tree.trimmed_span(member);
                tree.tokens
                    .iter()
                    .filter(|t| t.span.start >= span.start && t.span.end() <= span.end())
                    .map(|t| t.value_text(text))
                    .collect()
            } else {
                return Err(diagnostic(
                    "define-conflict",
                    "Cannot identify query declaration.".into(),
                    span,
                ));
            };
            if name.is_empty() || edits.model_names.contains(&name.to_lowercase()) {
                return Err(diagnostic(
                    "define-conflict",
                    format!(
                        "DEFINE name '{name}' could shadow a model name in an injected expression."
                    ),
                    span,
                ));
            }
        }
    }
    Ok(())
}

impl<'a> Query<'a> {
    pub fn prepare(input: Dax<'_>, edits: &Edits<'a>) -> Result<Self, Box<Diagnostic>> {
        let (text, kind) = match input {
            Dax::Query(text) => (text, SourceKind::Query),
            Dax::Expression(text) => (text, SourceKind::Expression),
        };
        if text.trim().is_empty() || text.len() > u32::MAX as usize {
            return Err(diagnostic(
                "invalid-input",
                "Expected nonempty DAX under 4 GiB.".into(),
                dax_span(0, 0),
            ));
        }
        let tree = syntax(text, kind);
        if let Some(d) = tree.diagnostics().next() {
            return Err(diagnostic(
                d.code.as_str(),
                d.code.default_message().into(),
                dax_span(d.span.start, d.span.end()),
            ));
        }
        let mut result = Self {
            dax: String::new(),
            parameters: Vec::new(),
            segments: Vec::new(),
            evaluations: 0,
            warning: edits.warning.clone(),
        };
        let mut offset = 0;
        if !edits.definitions.is_empty() {
            if let Some(token) = tree
                .tokens
                .first()
                .filter(|t| t.kind == TokenKind::DefineKeyword)
            {
                check_definitions(&tree, text, edits)?;
                offset = token.span.end() as usize;
                result.append(&text[..offset], 0, None);
            } else {
                result.dax.push_str("DEFINE");
            }
            for def in &edits.definitions {
                if let Some(table) = def.table {
                    result.dax.push_str(&format!(
                        "\nMEASURE {}{} =\n",
                        dax_core::quote_table_name(table),
                        dax_core::quote_bracketed_name(def.name)
                    ));
                } else {
                    result.dax.push_str(&format!("\nFUNCTION {} =\n", def.name));
                }
                result.append(def.body.text(), 0, Some(def.body));
            }
            result.dax.push('\n');
        }
        if kind == SourceKind::Expression {
            result.dax.push_str("EVALUATE ROW(\"value\",\n");
        }
        result.append(&text[offset..], offset, None);
        if kind == SourceKind::Expression {
            result.dax.push_str("\n)");
        }
        let generated;
        let query = if kind == SourceKind::Query && edits.definitions.is_empty() {
            &tree
        } else {
            generated = syntax(&result.dax, SourceKind::Query);
            &generated
        };
        let count = query
            .nodes
            .iter()
            .filter(|node| node.kind == N::EvaluateStatement)
            .count();
        if !query.diagnostics.is_empty()
            || !(1..=16).contains(&count)
            || query.nodes.iter().any(|n| {
                matches!(
                    n.kind,
                    N::MParameterDefinition | N::EntityDefinition | N::UnknownStatement
                )
            })
        {
            return Err(diagnostic("unsafe-query", "Expected one DAX query with 1 to 16 EVALUATE statements and only query-scoped definitions.".into(), dax_span(0,0)));
        }
        if result.dax.contains('@') {
            result.parameters = crate::parameters::references(query, &result.dax)
                .into_keys()
                .collect();
        }
        result.evaluations = count;
        Ok(result)
    }

    pub fn dax(&self) -> &str {
        &self.dax
    }

    pub(crate) fn omit_generated_spans(&mut self) {
        self.segments.retain(|s| s.body.is_some());
    }

    pub fn evaluations(&self) -> usize {
        self.evaluations
    }

    fn append(&mut self, text: &str, original: usize, body: Option<&'a Expression>) {
        let start = self.dax.len();
        self.dax.push_str(text);
        self.segments.push(Segment {
            generated: start..self.dax.len(),
            original,
            body,
        });
    }

    pub(crate) fn span(
        &self,
        line: u32,
        column: u32,
        last_line: u32,
        last_column: u32,
    ) -> Option<SourceSpan> {
        let index = LineIndex::new(&self.dax);
        let start = index.byte_offset(line, column)? as usize;
        let segment = self
            .segments
            .iter()
            .find(|s| s.generated.contains(&start))?;
        let end = index
            .byte_offset(last_line, last_column.checked_add(1)?)
            .map(|n| n as usize)
            .filter(|&end| end > start && end <= segment.generated.end)
            .unwrap_or(start + self.dax[start..].chars().next()?.len_utf8());
        let original = |byte| segment.original + byte - segment.generated.start;
        let range = original(start)..original(end);
        match segment.body {
            None => Some(dax_span(range.start as u32, range.end as u32)),
            Some(body) => {
                let at = body.file_span(range)?;
                Some(SourceSpan {
                    source: Source::Tmdl {
                        path: at.file.to_string(),
                    },
                    start: at.bytes.start as u32,
                    end: at.bytes.end as u32,
                })
            }
        }
    }
}
