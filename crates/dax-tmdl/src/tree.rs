//! The lossless syntax tree.
//!
//! Derived from DashCraft's `pbi-tmdl` crate, commit 3f1c2d4. Copyright (c) 2026 Jack Sweeney and
//! the DashCraft contributors, MIT license; see THIRD-PARTY-NOTICES.md.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::diagnostic::{Diagnostic, Severity, Span};
use crate::expr::{Expression, split_path, unquote_value};
use crate::lexer::{Header, Line, Operator};

/// A parsed file. Every byte of the input is in exactly one part of the tree, so formatting the
/// tree with `{}` gives back the input.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tree<'a> {
    /// The text the tree was parsed from.
    pub source: &'a str,
    /// The file starts with a byte-order mark.
    pub has_bom: bool,
    /// Top-level objects.
    pub nodes: Vec<Node<'a>>,
    /// Lines after the last object.
    pub trailing: Vec<Trivia<'a>>,
    /// Problems, in file order.
    pub diagnostics: Vec<Diagnostic>,
}

/// An object or property: its own line, its expression and everything nested in it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Node<'a> {
    /// Lines between the previous node and this one, including this node's description.
    pub leading: Vec<Trivia<'a>>,
    /// The line that declares the object or property.
    pub line: Line<'a>,
    /// The tokens of [`Node::line`].
    pub header: Header<'a>,
    /// Expression lines below [`Node::line`].
    pub block: Option<Block<'a>>,
    /// Properties and objects nested in this one.
    pub children: Vec<Node<'a>>,
}

/// A line that is not part of an object, property or expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Trivia<'a> {
    /// What the line is.
    pub kind: TriviaKind,
    /// The line.
    pub line: Line<'a>,
}

/// Kind of [`Trivia`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriviaKind {
    /// Only tabs and spaces.
    Blank,
    /// A `///` line.
    Description,
    /// A `//` line, which TMDL does not allow here.
    Comment,
    /// A line that could not be read.
    Skipped,
}

/// The lines of a multi-line expression.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Block<'a> {
    /// The expression was opened with ```` ``` ````.
    pub fenced: bool,
    /// The lines between the header and the closing fence, if there is one.
    pub lines: Vec<Line<'a>>,
    /// The closing ```` ``` ```` line. `None` for an indented block or a missing fence.
    pub closing: Option<Line<'a>>,
}

/// A place in a file as editors count it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    /// 1-based line.
    pub line: usize,
    /// 1-based column in UTF-16 code units.
    pub column: usize,
}

impl Tree<'_> {
    /// `true` if any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity() == Severity::Error)
    }

    /// Line and column of a byte offset in the file. A byte-order mark takes no column. Each call
    /// scans the file up to `offset`.
    pub fn position(&self, offset: usize) -> Position {
        let offset = self.source.floor_char_boundary(offset);
        let (mut before, after) = self.source.split_at(offset);
        before = before.strip_prefix('\u{feff}').unwrap_or(before);
        if after.starts_with('\n') {
            before = before.strip_suffix('\r').unwrap_or(before);
        }
        let start = before.rfind(['\n', '\r']).map_or(0, |i| i + 1);
        let endings = before.matches(['\n', '\r']).count() - before.matches("\r\n").count();
        Position {
            line: endings + 1,
            column: before[start..].encode_utf16().count() + 1,
        }
    }
}

impl<'a> Node<'a> {
    /// Object type or property name as written, such as `table`. TMDL ignores its case.
    pub fn keyword(&self) -> &'a str {
        self.header.keyword.text
    }

    /// `true` if the keyword is `keyword`, ignoring case.
    pub fn is(&self, keyword: &str) -> bool {
        self.keyword().eq_ignore_ascii_case(keyword)
    }

    /// `true` for a `ref` line.
    pub fn is_ref(&self) -> bool {
        self.header.reference.is_some()
    }

    /// The object's name without quotes. For a dotted name this is the last part, as in TOM;
    /// [`split_path`] gives them all.
    pub fn name(&self) -> Option<Cow<'a, str>> {
        self.header.name.and_then(|n| split_path(n.text).pop())
    }

    /// Value of a `property: value` line, without quotes.
    pub fn value(&self) -> Option<Cow<'a, str>> {
        let value = self.header.value?.text;
        self.header
            .has_operator(Operator::Colon)
            .then(|| unquote_value(value).unwrap_or(Cow::Borrowed(value)))
    }

    /// The expression after `=`, without its TMDL indentation.
    pub fn expression(&self) -> Option<Expression> {
        if !self.header.has_operator(Operator::Equals) {
            return None;
        }
        let value = self.header.value?;
        Some(match &self.block {
            None => Expression::inline(value.text, value.span.start),
            Some(block) if block.fenced && block.lines.is_empty() => {
                Expression::inline("", value.span.end)
            }
            Some(block) if block.fenced => Expression::fenced(&block.lines, block.closing.as_ref()),
            Some(block) => {
                let first = (value, self.line.ending_span());
                Expression::indented((!value.text.is_empty()).then_some(first), &block.lines)
            }
        })
    }

    /// Text of the `///` lines directly above the object, joined with `\n`.
    pub fn description(&self) -> Option<String> {
        let above = self
            .leading
            .iter()
            .rposition(|t| t.kind != TriviaKind::Description)
            .map_or(0, |i| i + 1);
        let mut lines = self.leading[above..].iter().map(|t| {
            let text = &t.line.content()[3..];
            text.strip_prefix([' ', '\t']).unwrap_or(text)
        });
        let mut description = String::from(lines.next()?);
        for line in lines {
            description.push('\n');
            description.push_str(line);
        }
        Some(description)
    }

    /// First child with this keyword, ignoring case.
    pub fn child(&self, keyword: &str) -> Option<&Node<'a>> {
        self.children.iter().find(|c| c.is(keyword))
    }

    /// From the node's own line to the end of the last line nested in it. Excludes
    /// [`Node::leading`] and the last line ending.
    pub fn span(&self) -> Span {
        let block = self.block.as_ref();
        let end = if let Some(child) = self.children.last() {
            child.span().end
        } else if let Some(line) = block.and_then(|b| b.closing.as_ref().or(b.lines.last())) {
            line.span.end
        } else {
            self.line.span.end
        };
        Span::new(self.line.span.start, end)
    }
}

fn write_line(f: &mut fmt::Formatter<'_>, line: &Line<'_>) -> fmt::Result {
    f.write_str(line.text)?;
    f.write_str(line.ending.as_str())
}

impl fmt::Display for Node<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for trivia in &self.leading {
            write_line(f, &trivia.line)?;
        }
        write_line(f, &self.line)?;
        if let Some(block) = &self.block {
            for line in block.lines.iter().chain(&block.closing) {
                write_line(f, line)?;
            }
        }
        self.children.iter().try_for_each(|c| c.fmt(f))
    }
}

impl fmt::Display for Tree<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.has_bom {
            f.write_str("\u{feff}")?;
        }
        self.nodes.iter().try_for_each(|n| n.fmt(f))?;
        self.trailing
            .iter()
            .try_for_each(|t| write_line(f, &t.line))
    }
}
