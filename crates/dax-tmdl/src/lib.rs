//! Lossless syntax layer for TMDL, the text format for Power BI semantic models.
//!
//! [`parse`] reads one file and always returns a [`Tree`]: every byte of the file is in it, and
//! what is wrong with the file is in [`Tree::diagnostics`]. The rules follow Microsoft's TOM
//! library, which the tests compare against.
//!
//! ```
//! let source = "table Sales\n\tmeasure Total =\n\t\t\tSUM(\n\t\t\t    Sales[Amount])\n\t\tformatString: 0\n";
//! let tree = dax_tmdl::parse(source);
//! assert!(tree.diagnostics.is_empty());
//! assert_eq!(tree.to_string(), source);
//!
//! let measure = tree.nodes[0].child("measure").unwrap();
//! assert_eq!(measure.name().unwrap(), "Total");
//! assert_eq!(measure.child("formatString").unwrap().value().unwrap(), "0");
//!
//! // The expression without its indentation, and where a part of it is in the file.
//! let expression = measure.expression().unwrap();
//! assert_eq!(expression.text(), "SUM(\n    Sales[Amount])");
//! let span = expression.file_span(9..22);
//! assert_eq!(&source[span.start..span.end], "Sales[Amount]");
//! assert_eq!(tree.position(span.start).line, 4);
//! ```
//!
//! This layer knows how a file is laid out, not what each property means. An unknown keyword, a
//! value of the wrong type, a duplicate or a reference to a missing object is left to the code that
//! builds a model from the tree.
//!
//! The crate does no I/O: callers pass in file contents, so it also builds for WebAssembly.

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

mod diagnostic;
mod expr;
mod lexer;
mod parser;
mod tree;

pub use diagnostic::{Code, Diagnostic, Severity, Span};
pub use expr::{Expression, path_parts, split_path};
pub use lexer::{Header, Line, LineEnding, Operator, Token, is_reference};
pub use parser::{MAX_DEPTH, parse};
pub use tree::{Block, Node, Position, Tree, Trivia, TriviaKind};
