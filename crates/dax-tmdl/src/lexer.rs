//! Splits a file into lines, and an object or property line into tokens.
//!
//! Derived from DashCraft's `pbi-tmdl` crate, commit 3f1c2d4. Copyright (c) 2026 Jack Sweeney and
//! the DashCraft contributors, MIT license; see THIRD-PARTY-NOTICES.md.

use alloc::vec::Vec;

use crate::diagnostic::{Code, Span};

/// What ends a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineEnding {
    /// Nothing: the last line of the file.
    None,
    /// `\n`
    Lf,
    /// `\r\n`
    CrLf,
    /// `\r` alone
    Cr,
}

impl LineEnding {
    /// The characters themselves.
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::None => "",
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
            LineEnding::Cr => "\r",
        }
    }
}

/// A piece of a line, with its place in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token<'a> {
    /// Text exactly as written.
    pub text: &'a str,
    /// Where it is in the file.
    pub span: Span,
}

/// One line of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Line<'a> {
    /// 1-based line number.
    pub number: usize,
    /// Text without the line ending.
    pub text: &'a str,
    /// Where [`Line::text`] is in the file.
    pub span: Span,
    /// What ends the line.
    pub ending: LineEnding,
}

impl<'a> Line<'a> {
    /// `true` if the line has only tabs and spaces.
    pub fn is_blank(&self) -> bool {
        self.content().is_empty()
    }

    /// Leading tabs and spaces.
    pub fn indentation(&self) -> &'a str {
        &self.text[..indent_len(self.text)]
    }

    /// Text after the leading tabs and spaces.
    pub fn content(&self) -> &'a str {
        &self.text[indent_len(self.text)..]
    }

    /// Width of the indentation. A tab moves to the next multiple of 4, as in TOM.
    pub(crate) fn column(&self) -> usize {
        self.indentation()
            .bytes()
            .fold(0, |column, byte| match byte {
                b'\t' => (column / 4 + 1) * 4,
                _ => column + 1,
            })
    }

    /// Span of the text without surrounding tabs and spaces.
    pub(crate) fn content_span(&self) -> Span {
        let end = self.text.trim_end_matches(['\t', ' ']).len();
        self.token(indent_len(self.text), end).span
    }

    pub(crate) fn ending_span(&self) -> Span {
        Span::new(self.span.end, self.span.end + self.ending.as_str().len())
    }

    fn token(&self, start: usize, end: usize) -> Token<'a> {
        let end = end.max(start);
        Token {
            text: &self.text[start..end],
            span: Span::new(self.span.start + start, self.span.start + end),
        }
    }

    /// The rest of the line from `from`, trimmed. An empty rest sits at the end of the line.
    fn trimmed_from(&self, from: usize) -> Token<'a> {
        let rest = &self.text[from..];
        let start = self.text.len() - rest.trim_start().len();
        self.token(start, start + rest.trim().len())
    }
}

/// Between tokens TOM skips any Unicode whitespace. Only tabs and spaces indent.
fn space_len(text: &str) -> usize {
    text.len() - text.trim_start().len()
}

pub(crate) fn indent_len(text: &str) -> usize {
    text.len() - text.trim_start_matches([' ', '\t']).len()
}

/// Splits `text` into lines. `base` is the byte offset of `text` in the file.
pub(crate) fn split_lines(text: &str, base: usize) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let rest = &text[start..];
        let len = rest.find(['\n', '\r']).unwrap_or(rest.len());
        let ending = match &rest[len..] {
            "" => LineEnding::None,
            r if r.starts_with("\r\n") => LineEnding::CrLf,
            r if r.starts_with('\n') => LineEnding::Lf,
            _ => LineEnding::Cr,
        };
        lines.push(Line {
            number: lines.len() + 1,
            text: &rest[..len],
            span: Span::new(base + start, base + start + len),
            ending,
        });
        start += len + ending.as_str().len();
    }
    lines
}

/// What separates a property or object from its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operator {
    /// `property: value`
    Colon,
    /// `measure X = expression`
    Equals,
}

/// The tokens of an object or property line: `[ref] keyword [name] [(: | =) value]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Header<'a> {
    /// The word `ref`, which points at an object declared elsewhere.
    pub reference: Option<Token<'a>>,
    /// Object type or property name, such as `table` or `dataType`.
    pub keyword: Token<'a>,
    /// Object name as written, with any quotes.
    pub name: Option<Token<'a>>,
    /// The `:` or `=`.
    pub operator: Option<(Operator, Span)>,
    /// Text after the operator, trimmed. Empty if nothing follows it.
    pub value: Option<Token<'a>>,
}

impl Header<'_> {
    pub(crate) fn has_operator(&self, operator: Operator) -> bool {
        self.operator.is_some_and(|(o, _)| o == operator)
    }

    pub(crate) fn has_is_prefix(&self) -> bool {
        self.keyword
            .text
            .get(..2)
            .is_some_and(|p| p.eq_ignore_ascii_case("is"))
    }

    /// A property that takes a plain value. TOM keeps these apart from objects and expressions: they
    /// come first, and take no description. A bare word can be either, but only flags start with
    /// `is`.
    pub(crate) fn is_plain_property(&self) -> bool {
        self.has_operator(Operator::Colon)
            || self.name.is_none() && self.operator.is_none() && self.has_is_prefix()
    }

    pub(crate) fn opens_fence(&self) -> bool {
        self.has_operator(Operator::Equals) && self.value.is_some_and(|v| v.text == "```")
    }
}

fn keyword_len(text: &str) -> usize {
    if !text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return 0;
    }
    text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len())
}

/// Whether the entire property value is a well-formed object reference.
pub fn is_reference(text: &str) -> bool {
    !text.is_empty() && scan_name(text) == (text.len(), None)
}

/// End of the name at the start of `text`, and what is wrong with it.
fn scan_name(text: &str) -> (usize, Option<Code>) {
    let mut at = 0;
    let mut quoted;
    loop {
        quoted = text[at..].starts_with('\'');
        if quoted {
            at += 1;
            loop {
                let Some(quote) = text[at..].find('\'') else {
                    return (text.len(), Some(Code::UnterminatedName));
                };
                at += quote + 1;
                if !text[at..].starts_with('\'') {
                    break;
                }
                at += 1;
            }
        } else {
            at += text[at..]
                .find(|c: char| c.is_whitespace() || matches!(c, '=' | '\'' | '.'))
                .unwrap_or(text.len() - at);
        }
        if !text[at..].starts_with('.') {
            break;
        }
        at += 1;
    }
    let error = match text[at..].chars().next() {
        None | Some('=') => None,
        Some(c) if !c.is_whitespace() => Some(Code::InvalidName),
        // TOM takes a tab right after an unquoted name as a part of it.
        Some(c) if c.is_control() && !quoted && !text[at..].trim_start().is_empty() => {
            Some(Code::InvalidName)
        }
        Some(_) => None,
    };
    (at, error)
}

/// Reads an object or property line. `None` if it does not start with a keyword. A damaged name is
/// reported and kept, with everything up to the `=` as the name.
pub(crate) fn lex_header<'a>(line: &Line<'a>) -> Option<(Header<'a>, Option<(Code, Span)>)> {
    let text = line.text;
    let mut start = indent_len(text);
    let mut reference = None;
    if let Some((word, rest)) = text[start..].split_at_checked(3)
        && word.eq_ignore_ascii_case("ref")
        && indent_len(rest) > 0
        && keyword_len(rest.trim_start()) > 0
    {
        reference = Some(line.token(start, start + 3));
        start += 3 + space_len(rest);
    }
    let end = start + keyword_len(&text[start..]);
    if end == start {
        return None;
    }
    let mut header = Header {
        reference,
        keyword: line.token(start, end),
        name: None,
        operator: None,
        value: None,
    };
    let mut at = end + space_len(&text[end..]);
    let mut error = None;
    if !text[at..].is_empty() && !text[at..].starts_with([':', '=']) {
        if at == end {
            return None;
        }
        let (len, mut code) = scan_name(&text[at..]);
        let mut name_end = at + len;
        let next = name_end + space_len(&text[name_end..]);
        if code.is_none() && !matches!(text.as_bytes().get(next), None | Some(b'=')) {
            code = Some(Code::UnquotedName);
        }
        if code.is_some() {
            let rest = &text[at..];
            let len = rest.find('=').unwrap_or(rest.len());
            name_end = at + rest[..len].trim_end().len();
        } else if text[at..name_end].contains(char::is_control) {
            code = Some(Code::InvalidName);
        }
        let name = line.token(at, name_end);
        error = code.map(|code| (code, name.span));
        header.name = Some(name);
        at = name_end + space_len(&text[name_end..]);
    }
    let operator = match text.as_bytes().get(at) {
        Some(b':') => Operator::Colon,
        Some(b'=') => Operator::Equals,
        _ => return Some((header, error)),
    };
    header.operator = Some((operator, line.token(at, at + 1).span));
    header.value = Some(line.trimmed_from(at + 1));
    Some((header, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Parts<'a> = (&'a str, &'a str, Option<Operator>, &'a str, Option<Code>);

    fn lex(text: &str) -> Option<Parts<'_>> {
        let line = split_lines(text, 0)[0];
        let (h, error) = lex_header(&line)?;
        Some((
            h.keyword.text,
            h.name.map_or("", |t| t.text),
            h.operator.map(|(o, _)| o),
            h.value.map_or("", |t| t.text),
            error.map(|(code, _)| code),
        ))
    }

    #[test]
    fn lines_keep_every_kind_of_ending() {
        let lines = split_lines("a\r\nb\n\nc\rd\r\r\ne", 3);
        let parts: Vec<_> = lines
            .iter()
            .map(|l| (l.number, l.span.start, l.text, l.ending))
            .collect();
        assert_eq!(
            parts,
            [
                (1, 3, "a", LineEnding::CrLf),
                (2, 6, "b", LineEnding::Lf),
                (3, 8, "", LineEnding::Lf),
                (4, 9, "c", LineEnding::Cr),
                (5, 11, "d", LineEnding::Cr),
                (6, 13, "", LineEnding::CrLf),
                (7, 15, "e", LineEnding::None),
            ]
        );
        assert!(split_lines("", 0).is_empty());
        assert_eq!(split_lines("x\n", 0).len(), 1);
    }

    #[test]
    fn headers_split_into_tokens() {
        let eq = Some(Operator::Equals);
        let colon = Some(Operator::Colon);
        for (text, keyword, name, operator, value) in [
            (
                "\tmeasure 'Margin %' = DIVIDE([a], [b], 0)",
                "measure",
                "'Margin %'",
                eq,
                "DIVIDE([a], [b], 0)",
            ),
            (
                "\t\tformatString: yyyy-mm-dd hh:nn ",
                "formatString",
                "",
                colon,
                "yyyy-mm-dd hh:nn",
            ),
            ("ref table 'A B'", "table", "'A B'", None, ""),
            ("\t\tisHidden", "isHidden", "", None, ""),
            ("\t\tsource =", "source", "", eq, ""),
            ("measure A=1", "measure", "A", eq, "1"),
            ("annotation A:B = x", "annotation", "A:B", eq, "x"),
            (
                "measure 'It''s'.'a b' = 1",
                "measure",
                "'It''s'.'a b'",
                eq,
                "1",
            ),
            ("\tcolumn: Category", "column", "", colon, "Category"),
        ] {
            assert_eq!(lex(text), Some((keyword, name, operator, value, None)));
        }
    }

    #[test]
    fn damaged_names_are_reported_and_kept() {
        let eq = Some(Operator::Equals);
        for (text, name, code) in [
            ("measure Bad Name = 1", "Bad Name", Code::UnquotedName),
            ("measure 'Bad = 1", "'Bad", Code::UnterminatedName),
            ("measure 'A'B = 1", "'A'B", Code::InvalidName),
            ("measure A'B = 1", "A'B", Code::InvalidName),
            ("measure 'a\tb' = 1", "'a\tb'", Code::InvalidName),
            ("measure A\t= 1", "A", Code::InvalidName),
        ] {
            assert_eq!(lex(text), Some(("measure", name, eq, "1", Some(code))));
        }
        for text in [")", "```", "SUM(x)", "measure'A' = 1", "1a = 1"] {
            assert_eq!(lex(text), None, "{text}");
        }
    }

    #[test]
    fn tabs_move_to_the_next_multiple_of_four() {
        for (text, column) in [("\t\tx", 8), ("    x", 4), ("  \tx", 4), ("  \t  x", 6)] {
            assert_eq!(split_lines(text, 0)[0].column(), column, "{text:?}");
        }
    }
}
