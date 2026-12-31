//! Turns what is written after `=`, `:` or an object keyword into the text it stands for.
//!
//! Derived from DashCraft's `pbi-tmdl` crate, commit 3f1c2d4. Copyright (c) 2026 Jack Sweeney and
//! the DashCraft contributors, MIT license; see THIRD-PARTY-NOTICES.md.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::diagnostic::Span;
use crate::lexer::{Line, Token};

/// A DAX or M expression without its TMDL indentation, with a map back to the file.
///
/// Lines are joined with `\n` whatever the file uses. Offsets are UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expression {
    text: String,
    /// Never empty.
    lines: Vec<MappedLine>,
}

/// One line of the expression. Its text is a verbatim copy of the file's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MappedLine {
    text_start: usize,
    file_start: usize,
    len: usize,
    /// Empty after the last line. Whitespace left out of the text can come before it.
    ending: Span,
}

impl Expression {
    fn new() -> Self {
        Self {
            text: String::new(),
            lines: Vec::new(),
        }
    }

    pub(crate) fn inline(text: &str, file_start: usize) -> Self {
        let mut expression = Self::new();
        let end = file_start + text.len();
        expression.push(text, file_start, Span::new(end, end));
        expression
    }

    /// An indented block, after any text on the header line. That text comes with its line ending.
    /// Every line loses its trailing whitespace, as in TOM.
    pub(crate) fn indented(first: Option<(Token<'_>, Span)>, lines: &[Line<'_>]) -> Self {
        let mut expression = Self::new();
        if let Some((value, ending)) = first {
            expression.push(value.text, value.span.start, ending);
        }
        let shared = lines
            .iter()
            .filter(|l| !l.text.trim().is_empty())
            .map(Line::indentation)
            .reduce(shared_prefix)
            .unwrap_or_default()
            .len();
        for line in lines {
            let end = line.text.trim_end().len();
            let start = if end == 0 { line.text.len() } else { shared };
            let text = &line.text[start..end.max(start)];
            expression.push(text, line.span.start + start, line.ending_span());
        }
        expression.trim_end();
        expression
    }

    /// A fenced block keeps its trailing whitespace.
    pub(crate) fn fenced(lines: &[Line<'_>], closing: Option<&Line<'_>>) -> Self {
        let mut expression = Self::new();
        // Lines of only whitespace count, unless they are a part of the indentation found so far.
        let shared = lines
            .iter()
            .chain(closing)
            .fold(None, |shared: Option<&str>, line| {
                let indentation = line.indentation();
                match shared {
                    _ if indentation.is_empty() && line.is_blank() => shared,
                    Some(s) if line.is_blank() && s.starts_with(indentation) => shared,
                    Some(s) => Some(shared_prefix(s, indentation)),
                    None => Some(indentation),
                }
            })
            .map_or(0, str::len);
        for line in lines {
            let start = shared.min(line.text.len());
            expression.push(
                &line.text[start..],
                line.span.start + start,
                line.ending_span(),
            );
        }
        expression
    }

    fn push(&mut self, text: &str, file_start: usize, ending: Span) {
        if !self.lines.is_empty() {
            self.text.push('\n');
        }
        self.lines.push(MappedLine {
            text_start: self.text.len(),
            file_start,
            len: text.len(),
            ending,
        });
        self.text.push_str(text);
    }

    fn trim_end(&mut self) {
        let end = self.text.trim_end().len();
        self.text.truncate(end);
        while self.lines.len() > 1 && self.lines.last().is_some_and(|l| l.text_start > end) {
            self.lines.pop();
        }
        if let Some(last) = self.lines.last_mut() {
            last.len = end - last.text_start;
        }
    }

    /// The expression as TOM and the engine see it.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Byte offset in the file of the character at `offset` in [`Expression::text`].
    ///
    /// A line break maps to the start of the file's line ending, and the end of the text to just
    /// after its last character. Offsets past the end count as the end.
    pub fn file_offset(&self, offset: usize) -> usize {
        let offset = offset.min(self.text.len());
        if offset == self.text.len() && self.text.ends_with('\n') {
            // The last line's indentation isn't part of the expression.
            return self.line_at(offset - 1).ending.end;
        }
        let line = self.line_at(offset);
        let within = offset - line.text_start;
        if within == line.len && offset < self.text.len() {
            line.ending.start
        } else {
            line.file_start + within
        }
    }

    /// Span in the file of `range` in [`Expression::text`]. A range over several lines also covers
    /// the indentation between them.
    pub fn file_span(&self, range: Range<usize>) -> Span {
        let start = self.file_offset(range.start);
        let end = range.end.min(self.text.len());
        if end <= range.start {
            return Span::new(start, start);
        }
        let last = end - 1;
        let line = self.line_at(last);
        let within = last - line.text_start;
        let end = if within == line.len {
            line.ending.end
        } else {
            line.file_start + within + 1
        };
        Span::new(start, end)
    }

    fn line_at(&self, offset: usize) -> &MappedLine {
        let after = self.lines.partition_point(|l| l.text_start <= offset);
        &self.lines[after - 1]
    }
}

fn shared_prefix<'a>(a: &'a str, b: &'a str) -> &'a str {
    let len = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    &a[..len]
}

/// Removes the quotes from a `"…"` property value. `None` if it is quoted but a `"` inside it is
/// not doubled.
pub(crate) fn unquote_value(raw: &str) -> Option<Cow<'_, str>> {
    if !(raw.starts_with('"') && raw.ends_with('"')) {
        return Some(Cow::Borrowed(raw));
    }
    let inner = raw.get(1..raw.len() - 1)?;
    if inner.replace("\"\"", "").contains('"') {
        return None;
    }
    Some(if inner.contains('"') {
        Cow::Owned(inner.replace("\"\"", "\""))
    } else {
        Cow::Borrowed(inner)
    })
}

/// Splits a name or an object path at its dots and removes the quotes: `'Fact Sales'.Id` is
/// `Fact Sales` and `Id`. A dot inside quotes does not split.
pub fn split_path(raw: &str) -> Vec<Cow<'_, str>> {
    path_parts(raw)
        .into_iter()
        .map(|r| unquote_name(&raw[r]))
        .collect()
}

/// Byte ranges of the individual spellings of a path, including quotes but not
/// surrounding whitespace, for edits that leave the separators untouched.
pub fn path_parts(raw: &str) -> Vec<Range<usize>> {
    let part = |start: usize, end: usize| {
        let s = &raw[start..end];
        let left = start + s.len() - s.trim_start().len();
        left..left + s.trim().len()
    };
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, c) in raw.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '.' if !quoted => {
                parts.push(part(start, i));
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(part(start, raw.len()));
    parts
}

fn unquote_name(raw: &str) -> Cow<'_, str> {
    let raw = raw.trim();
    let Some(name) = raw.strip_prefix('\'') else {
        return Cow::Borrowed(raw);
    };
    let name = name.strip_suffix('\'').unwrap_or(name);
    if name.contains("''") {
        Cow::Owned(name.replace("''", "'"))
    } else {
        Cow::Borrowed(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::split_lines;

    #[test]
    fn indented_blocks_lose_shared_indentation() {
        let text = |s| Expression::indented(None, &split_lines(s, 0)).text;
        assert_eq!(
            text("\t\tlet\n\t\t    Source = 1\n\t\t\n\n\t\tin\n\t\t    Source  "),
            "let\n    Source = 1\n\n\nin\n    Source"
        );
        assert_eq!(text("\n\t\t\n\t\tx"), "\n\nx");
        assert_eq!(text("\t\t\tx\n            y"), "\t\t\tx\n            y");
    }

    #[test]
    fn fenced_blocks_keep_trailing_whitespace() {
        let text = |s| {
            let mut lines = split_lines(s, 0);
            let closing = lines.pop();
            Expression::fenced(&lines, closing.as_ref()).text
        };
        assert_eq!(
            text("\t\t\tx  \n\t\t\t\t \n\t\n\t\t\ty\n\n\t\t\t```"),
            "x  \n\t \n\ny\n"
        );
        assert_eq!(text("\t\t\t\tx\n\t\ty\n\t\t\t```"), "\t\tx\ny");
        assert_eq!(text("\t\t\tx\n\t```"), "\t\tx");
    }

    #[test]
    fn spans_map_across_line_endings_and_indentation() {
        let file = "\t\ta +\r\n\t\t  \u{fc}\r\n";
        let e = Expression::indented(None, &split_lines(file, 0));
        assert_eq!(e.text(), "a +\n  \u{fc}");
        let source = |range| {
            let span = e.file_span(range);
            &file[span.start..span.end]
        };
        assert_eq!(source(0..1), "a");
        assert_eq!(source(3..4), "\r\n");
        assert_eq!(source(6..8), "\u{fc}");
        assert_eq!(source(2..8), "+\r\n\t\t  \u{fc}");
        assert_eq!(source(8..8), "");
        assert_eq!(source(8..12), "");
        assert_eq!(&file[e.file_offset(8)..], "\r\n");
        assert_eq!(e.file_offset(8), e.file_offset(99));

        let lines = split_lines("a  \r\n\tb", 0);
        let value = Token {
            text: "a",
            span: Span::new(0, 1),
        };
        let e = Expression::indented(Some((value, lines[0].ending_span())), &lines[1..]);
        assert_eq!(e.text(), "a\nb");
        assert_eq!(e.file_span(1..2), Span::new(3, 5));
    }

    #[test]
    fn values_and_paths_lose_their_quotes() {
        for (raw, value) in [
            ("0.0%;-0.0%", Some("0.0%;-0.0%")),
            ("\" My \"\"Amazing\"\" \"", Some(" My \"Amazing\" ")),
            ("\"$\"#,0", Some("\"$\"#,0")),
            ("\"\"", Some("")),
            ("\"", None),
            ("\"\"\"", None),
            ("\"a\"b\"", None),
        ] {
            assert_eq!(unquote_value(raw).as_deref(), value, "{raw}");
        }
        assert_eq!(split_path("'Fact Sales'.Id"), ["Fact Sales", "Id"]);
        assert_eq!(split_path("'It''s a.b'"), ["It's a.b"]);
        assert_eq!(split_path("''"), [""]);
    }
}
