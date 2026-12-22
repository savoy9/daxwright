//! What can be wrong with a file, and where.

use core::fmt;

/// Byte range in the source file. A byte-order mark counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    /// First byte.
    pub start: usize,
    /// One past the last byte.
    pub end: usize,
}

impl Span {
    /// A span from `start` up to, but not including, `end`.
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// Number of bytes.
    pub const fn len(self) -> usize {
        self.end - self.start
    }

    /// `true` if the span covers no bytes.
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// How serious a [`Diagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The file loads, but probably not as its author meant.
    Warning,
    /// The file is not valid TMDL.
    Error,
}

/// One problem in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    /// What is wrong.
    pub code: Code,
    /// Where it is.
    pub span: Span,
}

impl Diagnostic {
    /// Severity of [`Diagnostic::code`].
    pub fn severity(&self) -> Severity {
        self.code.severity()
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.message())
    }
}

macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident => $severity:ident, $code:literal, $message:literal;)+) => {
        /// Kind of problem. [`Code::as_str`] is stable; more kinds may be added.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Code { $($(#[$doc])* $name,)+ }

        impl Code {
            /// Stable identifier, such as `unterminated-fence`.
            pub fn as_str(self) -> &'static str {
                match self { $(Code::$name => $code,)+ }
            }

            /// One-sentence explanation for people.
            pub fn message(self) -> &'static str {
                match self { $(Code::$name => $message,)+ }
            }

            /// How serious this kind of problem is.
            pub fn severity(self) -> Severity {
                match self { $(Code::$name => Severity::$severity,)+ }
            }
        }
    };
}

codes! {
    /// Lines that are neither an object nor a property.
    UnreadableLine => Error, "unreadable-line",
        "this is not an object, a property or part of an expression";
    /// `<<<<<<<`, `=======` and similar lines left by a merge.
    MergeConflict => Error, "merge-conflict",
        "unresolved merge conflict marker";
    /// A `//` line that is not inside an expression.
    CommentOutsideExpression => Error, "comment-outside-expression",
        "TMDL has no comments outside expressions; use /// above an object for a description";
    /// A `///` line that is not directly above an object at the same indentation.
    MisplacedDescription => Error, "misplaced-description",
        "a /// description must be directly above an object, with the same indentation";
    /// Text between the name and the `=` or line end.
    UnquotedName => Error, "unquoted-name",
        "unexpected text after the name; a name with spaces needs single quotes";
    /// A name with no closing `'`.
    UnterminatedName => Error, "unterminated-name",
        "the quoted name has no closing single quote";
    /// A stray `'` or a control character in a name.
    InvalidName => Error, "invalid-name",
        "a name cannot contain control characters, and a single quote inside it must be doubled within quotes";
    /// An object such as a measure without a name.
    MissingName => Error, "missing-name",
        "this object needs a name";
    /// `property:` with nothing after the colon.
    MissingValue => Error, "missing-value",
        "the property has no value";
    /// A `"…"` value with a lone `"` inside.
    InvalidQuotedValue => Error, "invalid-quoted-value",
        "a double quote inside a quoted value must be doubled";
    /// A line indented deeper than anything that could contain it.
    UnexpectedIndentation => Error, "unexpected-indentation",
        "this line is indented deeper than its place in the file allows";
    /// A line that lines up with none of the levels above it.
    InconsistentIndentation => Error, "inconsistent-indentation",
        "this line's indentation matches none of the lines above it";
    /// An object at the top of the file that belongs inside a table.
    MisplacedObject => Error, "misplaced-object",
        "this object must be indented inside a table";
    /// `name: value` after a child object.
    PropertyAfterObject => Error, "property-after-object",
        "properties must come before child objects";
    /// `=` with nothing after it and no indented expression below.
    EmptyExpression => Error, "empty-expression",
        "nothing follows the =";
    /// Text after `=` that continues on the next line.
    ExpressionStartsOnHeader => Error, "expression-starts-on-header",
        "a multi-line expression must start on the line after the =";
    /// A line of an expression that is indented less than its first line.
    UnderindentedExpression => Error, "underindented-expression",
        "every line of an expression must be indented at least as far as its first line";
    /// An opening ```` ``` ```` with no closing one.
    UnterminatedFence => Error, "unterminated-fence",
        "the expression has no closing ``` line";
    /// More than [`MAX_DEPTH`](crate::MAX_DEPTH) nested levels.
    TooDeep => Error, "too-deep",
        "objects are nested too deeply";
    /// A property that the indentation makes part of an expression.
    PropertyInExpression => Warning, "property-in-expression",
        "this looks like a property but its indentation makes it part of the expression above; indent the expression further";
    /// `=` with nothing after it at the end of the file.
    EmptyExpressionAtEnd => Warning, "empty-expression-at-end",
        "nothing follows the = before the end of the file";
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
