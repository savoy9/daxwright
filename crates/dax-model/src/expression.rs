use super::{Arc, Range, Source, String};
use dax_tmdl::Node;

/// Expression text with an optional mapping back to the original file. Use
/// `Expression::from(text)` for a definition supplied by a metadata reader.
#[derive(Clone, Debug)]
pub struct Expression(Body);

#[derive(Clone, Debug)]
enum Body {
    Text(String),
    Block(Arc<str>, dax_tmdl::Expression),
    Value(Source, String, bool),
}

impl From<String> for Expression {
    fn from(text: String) -> Self {
        Self(Body::Text(text))
    }
}

impl From<&str> for Expression {
    fn from(text: &str) -> Self {
        Self::from(String::from(text))
    }
}

impl Expression {
    pub(crate) fn read(file: &Arc<str>, node: &Node<'_>) -> Option<Self> {
        if let Some(expr) = node.expression() {
            return Some(Self(Body::Block(file.clone(), expr)));
        }
        // A default property may also be written explicitly, e.g. `expression: "1"`.
        let token = node.header.value?;
        let text = node.value()?.into_owned();
        let quoted = token.text != text;
        let source = Source {
            file: file.clone(),
            bytes: token.span.start..token.span.end,
        };
        Some(Self(Body::Value(source, text, quoted)))
    }

    pub fn text(&self) -> &str {
        match &self.0 {
            Body::Text(text) | Body::Value(_, text, _) => text,
            Body::Block(_, expr) => expr.text(),
        }
    }

    /// Encode a single-line replacement for the source returned by [`Self::file_span`].
    pub fn source_replacement(&self, text: String) -> String {
        if matches!(self.0, Body::Value(_, _, true)) {
            text.replace('"', "\"\"")
        } else {
            text
        }
    }

    /// UTF-8 byte offset in the original file, if any. Past the end maps to the end.
    pub fn file_offset(&self, offset: usize) -> Option<usize> {
        match &self.0 {
            Body::Text(_) => None,
            Body::Block(_, expr) => Some(expr.file_offset(offset)),
            Body::Value(at, text, quoted) => {
                let offset = offset.min(text.len());
                let extra = if *quoted {
                    1 + text.as_bytes()[..offset]
                        .iter()
                        .filter(|&&b| b == b'"')
                        .count()
                } else {
                    0
                };
                Some(at.bytes.start + offset + extra)
            }
        }
    }

    /// Map a byte range in [`Self::text`] back to its file, including intervening
    /// indentation and the original line endings.
    pub fn file_span(&self, range: Range<usize>) -> Option<Source> {
        match &self.0 {
            Body::Text(_) => None,
            Body::Block(file, expr) => {
                let span = expr.file_span(range);
                Some(Source {
                    file: file.clone(),
                    bytes: span.start..span.end,
                })
            }
            Body::Value(at, ..) => {
                let start = self.file_offset(range.start)?;
                let end = self.file_offset(range.end)?;
                Some(Source {
                    file: at.file.clone(),
                    bytes: start..end.max(start),
                })
            }
        }
    }
}
