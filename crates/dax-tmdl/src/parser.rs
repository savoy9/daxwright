//! Builds the tree and recovers from errors.
//!
//! Nesting follows TOM: a line belongs to the nearest line above it that is indented less, and
//! siblings share one indentation. There is no fixed indentation unit.
//!
//! Derived in part from DashCraft's `pbi-tmdl` crate, commit 3f1c2d4. Copyright (c) 2026 Jack
//! Sweeney and the DashCraft contributors, MIT license; see THIRD-PARTY-NOTICES.md.

use alloc::vec::Vec;

use crate::diagnostic::{Code, Diagnostic, Span};
use crate::expr::unquote_value;
use crate::lexer::{Header, Line, Operator, lex_header, split_lines};
use crate::tree::{Block, Node, Tree, Trivia, TriviaKind};

/// Deepest nesting the parser follows. Real models use about six levels.
pub const MAX_DEPTH: usize = 32;

/// Objects that TOM rejects without a name.
const NAMED: &[&str] = &[
    "annotation",
    "calculationItem",
    "calendar",
    "column",
    "culture",
    "cultureInfo",
    "expression",
    "extendedProperty",
    "function",
    "hierarchy",
    "level",
    "measure",
    "partition",
    "perspective",
    "perspectiveTable",
    "relationship",
    "role",
    "table",
    "tablePermission",
];

/// Named objects that live directly in a table, so never inside each other or at the top level.
const IN_TABLE: &[&str] = &["calendar", "column", "hierarchy", "measure", "partition"];

/// What can stand at the top level without a name. Other nameless lines are properties.
const NAMELESS_TOP_LEVEL: &[&str] = &["createOrReplace", "database", "model"];

/// Nameless properties that TOM treats as child objects.
const NAMELESS_OBJECTS: &[&str] = &[
    "changedProperty",
    "detailRowsDefinition",
    "formatStringDefinition",
    "kpi",
    "source",
];

/// Properties that are true without a value, apart from those that start with `is`.
const FLAGS: &[&str] = &[
    "discourageCompositeModels",
    "discourageImplicitMeasures",
    "discourageReportMeasures",
    "excludeFromAutomaticAggregations",
    "excludeFromModelRefresh",
    "fastCombine",
    "forceUniqueNames",
    "includeAll",
    "keepUniqueRows",
    "legacyRedirects",
    "relyOnReferentialIntegrity",
    "retainDataTillForceCalculate",
    "returnErrorValuesAsNull",
    "showAsVariationsOnly",
    "systemManaged",
    "visible",
];

/// What commonly follows an expression. Only used to decide where a damaged expression ends and to
/// warn about a property inside one, so a missing entry never causes an error.
const AFTER_EXPRESSION: &[&str] = &[
    "annotation",
    "changedProperty",
    "dataCategory",
    "dataType",
    "description",
    "detailRowsDefinition",
    "displayFolder",
    "extendedProperty",
    "formatString",
    "formatStringDefinition",
    "isAvailableInMdx",
    "isDataTypeInferred",
    "isHidden",
    "isKey",
    "isNullable",
    "isSimpleMeasure",
    "isUnique",
    "kpi",
    "lineageTag",
    "queryGroup",
    "sortByColumn",
    "sourceColumn",
    "sourceLineageTag",
    "summarizeBy",
];

/// Words that start a line of DAX or M but would also read as a property.
const EXPRESSION_WORDS: &[&str] = &["each", "in", "let", "return", "var"];

fn is_any(keyword: &str, list: &[&str]) -> bool {
    list.iter().any(|k| k.eq_ignore_ascii_case(keyword))
}

fn is_flag(header: &Header<'_>) -> bool {
    header.name.is_none() && (header.has_is_prefix() || is_any(header.keyword.text, FLAGS))
}

fn is_conflict_marker(line: &Line<'_>) -> bool {
    ["<<<<<<<", "|||||||", "=======", ">>>>>>>"]
        .iter()
        .filter_map(|marker| line.text.strip_prefix(marker))
        .any(|rest| rest.is_empty() || rest.starts_with(' '))
}

fn is_after_expression(line: &Line<'_>) -> bool {
    lex_header(line).is_some_and(|(h, _)| is_any(h.keyword.text, AFTER_EXPRESSION))
}

/// Only for recovery: a second opening header can be literal text spanning lines.
/// A standalone closing fence always belongs to TMDL, even in damaged expressions.
#[derive(Default)]
enum FenceContext {
    #[default]
    Plain,
    Comment,
    Quoted(char),
}

impl FenceContext {
    fn advance(&mut self, line: &str) {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match *self {
                Self::Plain => match c {
                    '/' if chars.next_if_eq(&'/').is_some() => break,
                    '-' if chars.next_if_eq(&'-').is_some() => break,
                    '/' if chars.next_if_eq(&'*').is_some() => *self = Self::Comment,
                    '"' | '\'' => *self = Self::Quoted(c),
                    '[' => *self = Self::Quoted(']'),
                    _ => {}
                },
                Self::Comment if c == '*' && chars.next_if_eq(&'/').is_some() => {
                    *self = Self::Plain;
                }
                Self::Quoted(end) if c == end && chars.next_if_eq(&end).is_none() => {
                    *self = Self::Plain;
                }
                _ => {}
            }
        }
    }
}

/// The line reads as an object or property rather than as DAX or M.
fn is_plausible_child(line: &Line<'_>) -> bool {
    lex_header(line).is_some_and(|(h, error)| {
        is_any(h.keyword.text, AFTER_EXPRESSION)
            || error.is_none() && !is_any(h.keyword.text, EXPRESSION_WORDS)
    })
}

/// The line is a property that nobody would write as DAX or M.
fn is_property_in_expression(line: &Line<'_>) -> bool {
    lex_header(line).is_some_and(|(h, error)| {
        error.is_none()
            && is_any(h.keyword.text, AFTER_EXPRESSION)
            && (h.has_operator(Operator::Colon)
                || h.name.is_some() && h.has_operator(Operator::Equals))
    })
}

/// Parses one TMDL file. Always returns a tree for the whole file; what is wrong with it is in
/// [`Tree::diagnostics`].
pub fn parse(source: &str) -> Tree<'_> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut parser = Parser {
        lines: split_lines(body, source.len() - body.len()),
        pos: 0,
        diagnostics: Vec::new(),
    };
    let nodes = parser.children(None, 0);
    let trailing = parser.trivia(parser.lines.len(), None);
    let mut diagnostics = parser.diagnostics;
    diagnostics.sort_by_key(|d| d.span.start);
    Tree {
        source,
        has_bom: body.len() != source.len(),
        nodes,
        trailing,
        diagnostics,
    }
}

struct Parser<'a> {
    lines: Vec<Line<'a>>,
    pos: usize,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Parser<'a> {
    fn report(&mut self, code: Code, span: Span) {
        self.diagnostics.push(Diagnostic { code, span });
    }

    /// Index of the first line from `from` on that `skip` rejects.
    fn skip_while(&self, from: usize, skip: impl Fn(&Line<'a>) -> bool) -> usize {
        self.lines[from..]
            .iter()
            .position(|l| !skip(l))
            .map_or(self.lines.len(), |i| from + i)
    }

    /// Takes the lines before `end`, which declare nothing. `node` is the column and header of the
    /// node that follows them.
    fn trivia(&mut self, end: usize, node: Option<(usize, &Header<'a>)>) -> Vec<Trivia<'a>> {
        let trivia: Vec<Trivia<'a>> = self.lines[self.pos..end]
            .iter()
            .map(|&line| {
                let content = line.content();
                let kind = if content.is_empty() {
                    TriviaKind::Blank
                } else if content.starts_with("///") {
                    TriviaKind::Description
                } else if content.starts_with("//") {
                    TriviaKind::Comment
                } else {
                    TriviaKind::Skipped
                };
                Trivia { kind, line }
            })
            .collect();
        self.pos = end;

        let mut seen = 0;
        for run in trivia.chunk_by(|a, b| {
            a.kind == b.kind && !is_conflict_marker(&a.line) && !is_conflict_marker(&b.line)
        }) {
            seen += run.len();
            let (first, last) = (run[0], run[run.len() - 1]);
            let code = match first.kind {
                TriviaKind::Blank => continue,
                TriviaKind::Comment => Code::CommentOutsideExpression,
                TriviaKind::Skipped if is_conflict_marker(&first.line) => Code::MergeConflict,
                TriviaKind::Skipped => Code::UnreadableLine,
                TriviaKind::Description => {
                    let attached = seen == trivia.len()
                        && node.is_some_and(|(column, header)| {
                            !header.is_plain_property()
                                && run.iter().all(|t| t.line.column() == column)
                        });
                    if attached {
                        continue;
                    }
                    Code::MisplacedDescription
                }
            };
            let start = first.line.content_span().start;
            self.report(code, Span::new(start, last.line.content_span().end));
        }
        trivia
    }

    /// Parses the nodes nested in `parent` (its keyword and column), or the whole file. Leaves a
    /// line that `parent` cannot contain for the caller, which takes it as a sibling.
    fn children(&mut self, parent: Option<(&str, usize)>, depth: usize) -> Vec<Node<'a>> {
        let mut nodes: Vec<Node<'a>> = Vec::new();
        let mut level = None;
        let mut reported_column = None;
        let mut objects_started = false;
        let mut order_reported = false;
        loop {
            let next = self.skip_while(self.pos, |l| lex_header(l).is_none());
            let Some(line) = self.lines.get(next).copied() else {
                break;
            };
            let Some((header, name_error)) = lex_header(&line) else {
                break;
            };
            let column = line.column();
            let keyword = header.keyword;
            let in_table = header.name.is_some() && is_any(keyword.text, IN_TABLE);
            // A line that cannot stand at the top level lost its indentation. Keep it here, or the
            // rest of the table would go with it.
            let outdented = depth == 1
                && column == 0
                && (header.name.is_none()
                    && !is_any(keyword.text, NAMED)
                    && !is_any(keyword.text, NAMELESS_TOP_LEVEL)
                    || in_table && parent.is_some_and(|(p, _)| p.eq_ignore_ascii_case("table")));
            if parent.is_some_and(|(parent, parent_column)| {
                column <= parent_column && !outdented || in_table && is_any(parent, IN_TABLE)
            }) {
                break;
            }

            if level.is_none() && !outdented {
                level = Some(if parent.is_none() { 0 } else { column });
            }
            if level == Some(column) {
                reported_column = None;
            } else if reported_column != Some(column) {
                // Lines that share a wrong indentation share one error.
                reported_column = Some(column);
                let code = if depth == MAX_DEPTH {
                    Code::TooDeep
                } else if level.is_some_and(|level| column > level) {
                    Code::UnexpectedIndentation
                } else {
                    Code::InconsistentIndentation
                };
                self.report(code, keyword.span);
            }

            if parent.is_none() && in_table && header.reference.is_none() {
                self.report(Code::MisplacedObject, keyword.span);
            }
            if objects_started && !order_reported && header.is_plain_property() {
                self.report(Code::PropertyAfterObject, keyword.span);
                order_reported = true;
            }

            let leading = self.trivia(next, Some((column, &header)));
            if let Some((code, span)) = name_error {
                self.report(code, span);
            }
            // `expression` declares a named model object, but inside a measure
            // (and other expression owners) `expression = ...` sets a property.
            let expression_property = keyword.text.eq_ignore_ascii_case("expression")
                && header.has_operator(Operator::Equals)
                && parent.is_some_and(|(p, _)| !p.eq_ignore_ascii_case("model"));
            if header.name.is_none()
                && !header.has_operator(Operator::Colon)
                && !expression_property
                && is_any(keyword.text, NAMED)
            {
                self.report(Code::MissingName, keyword.span);
            }
            // An outdented object still holds only what is indented further than its siblings, unless
            // it has a name and the lines right below it moved with it.
            let below = self.skip_while(next + 1, Line::is_blank);
            let own_level = level
                .or_else(|| {
                    // The siblings' indentation is not known yet: take the smallest one below.
                    let below = self.lines[next + 1..].iter().filter(|l| !l.is_blank());
                    below.map(Line::column).take_while(|c| *c > column).min()
                })
                .unwrap_or(column)
                .max(column);
            let moved = header.name.is_some()
                && below == next + 1
                && self
                    .lines
                    .get(below)
                    .is_some_and(|l| l.column() <= own_level);
            let column = if moved { column } else { own_level };
            let node = self.node(leading, line, header, column, depth);
            objects_started |= node.header.name.is_some()
                || !node.children.is_empty()
                || is_any(keyword.text, NAMELESS_OBJECTS);
            nodes.push(node);
        }
        nodes
    }

    fn node(
        &mut self,
        leading: Vec<Trivia<'a>>,
        line: Line<'a>,
        header: Header<'a>,
        column: usize,
        depth: usize,
    ) -> Node<'a> {
        self.pos += 1;
        let keyword = header.keyword;
        let mut block = None;
        let takes_children = depth < MAX_DEPTH && !header.is_plain_property();
        if let (Some((operator, operator_span)), Some(value)) = (header.operator, header.value) {
            match operator {
                Operator::Colon => {
                    if value.text.is_empty() {
                        if !is_flag(&header) {
                            let span = Span::new(keyword.span.start, operator_span.end);
                            self.report(Code::MissingValue, span);
                        }
                    } else if unquote_value(value.text).is_none() {
                        self.report(Code::InvalidQuotedValue, value.span);
                    }
                }
                Operator::Equals if header.opens_fence() => {
                    block = Some(self.fenced_block(column, value.span));
                }
                Operator::Equals if value.text.is_empty() => {
                    block = self.indented_block(column, operator_span, is_flag(&header));
                }
                Operator::Equals => {
                    block = self.damaged_lines(column, Code::ExpressionStartsOnHeader);
                }
            }
        }
        let children = if takes_children {
            self.children(Some((keyword.text, column)), depth + 1)
        } else {
            Vec::new()
        };
        Node {
            leading,
            line,
            header,
            block,
            children,
        }
    }

    /// Reads the lines up to the closing fence. Without one, the expression ends at the next line
    /// that could be a sibling of its owner, one of its properties, or opens another fence.
    fn fenced_block(&mut self, column: usize, opening: Span) -> Block<'a> {
        let start = self.pos;
        let first = self.skip_while(start, Line::is_blank);
        let level = self.lines.get(first).map_or(0, Line::column);
        let is_outside = |l: &Line<'a>| !l.is_blank() && l.column() <= column;
        let is_fence = |l: &Line<'a>| l.content().trim_end() == "```";
        // A following opening can be nested in a sibling, e.g. a KPI expression.
        // Stop interpreting text as expression syntax once back in declarations.
        let mut context = FenceContext::default();
        let mut next = start;
        while let Some(line) = self.lines.get(next) {
            if is_fence(line) {
                break;
            }
            if matches!(context, FenceContext::Plain)
                && (line.content().starts_with("```")
                    || lex_header(line).is_some_and(|(h, _)| {
                        (line.column() <= column || line.column() < level || h.opens_fence())
                            && (is_any(h.keyword.text, AFTER_EXPRESSION)
                                || is_any(h.keyword.text, NAMELESS_OBJECTS)
                                || h.name.is_some() && is_any(h.keyword.text, NAMED))
                    }))
            {
                break;
            }
            context.advance(line.content());
            next += 1;
        }
        let stop = self.skip_while(next, |l| {
            !is_fence(l) && !lex_header(l).is_some_and(|(h, _)| h.opens_fence())
        });
        if let Some(closing) = self.lines.get(stop).copied().filter(is_fence) {
            self.pos = stop + 1;
            return Block {
                fenced: true,
                lines: self.lines[start..stop].to_vec(),
                closing: Some(closing),
            };
        }
        self.report(Code::UnterminatedFence, opening);
        let end = self
            .skip_while(start, |l| {
                !is_outside(l) && !(l.column() < level && is_after_expression(l))
            })
            .min(stop);
        Block {
            fenced: true,
            lines: self.take_block(end),
            closing: None,
        }
    }

    /// Reads the expression below an `=` with nothing after it: every line indented at least as far
    /// as the first. Reports a missing expression unless it is `optional`.
    fn indented_block(&mut self, column: usize, equals: Span, optional: bool) -> Option<Block<'a>> {
        let first = self.skip_while(self.pos, Line::is_blank);
        let Some(level) = self.lines.get(first).map(Line::column) else {
            if !optional {
                self.report(Code::EmptyExpressionAtEnd, equals);
            }
            return None;
        };
        if level <= column {
            if !optional {
                self.report(Code::EmptyExpression, equals);
            }
            return None;
        }
        let end = self.skip_while(first, |l| {
            l.is_blank() || l.column() >= level || is_conflict_marker(l)
        });
        let mut lines = self.take_block(end);
        for line in lines.iter().filter(|l| is_conflict_marker(l)) {
            self.report(Code::MergeConflict, line.content_span());
        }
        if let Some(line) = lines
            .iter()
            .find(|l| l.column() == level && is_property_in_expression(l))
        {
            self.report(Code::PropertyInExpression, line.content_span());
        }
        if let Some(rest) = self.damaged_lines(column, Code::UnderindentedExpression) {
            lines.extend(rest.lines);
        }
        Some(Block {
            fenced: false,
            lines,
            closing: None,
        })
    }

    /// Takes lines that belong to an expression although TMDL does not allow them there, so that
    /// together they give one error.
    fn damaged_lines(&mut self, column: usize, code: Code) -> Option<Block<'a>> {
        let first = self.skip_while(self.pos, |l| l.is_blank() || l.content().starts_with("//"));
        let line = *self.lines.get(first)?;
        if line.column() <= column || is_plausible_child(&line) {
            return None;
        }
        self.report(code, line.content_span());
        let end = self.skip_while(first, |l| {
            l.is_blank() || l.column() > column && !is_after_expression(l)
        });
        Some(Block {
            fenced: false,
            lines: self.take_block(end),
            closing: None,
        })
    }

    /// Takes the lines before `end`, leaving blank lines and conflict markers at the end for the
    /// next node.
    fn take_block(&mut self, end: usize) -> Vec<Line<'a>> {
        let lines = &self.lines[self.pos..end];
        let len = lines
            .iter()
            .rposition(|l| !l.is_blank() && !is_conflict_marker(l))
            .map_or(0, |i| i + 1);
        let block = lines[..len].to_vec();
        self.pos += len;
        block
    }
}
