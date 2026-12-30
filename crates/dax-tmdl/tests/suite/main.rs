//! Tests that need `fixtures/`. Its README explains where they come from.

mod facts;
mod recovery;
mod tom;

use std::fs;
use std::path::{Path, PathBuf};

use dax_tmdl::{Line, Node, Tree};
use serde::Deserialize;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn json<T: for<'de> Deserialize<'de>>(path: &str) -> T {
    let path = fixtures().join(path);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// Every TMDL file below `folder`, in the order TOM reads them.
fn sources(folder: &Path) -> Vec<String> {
    let mut entries: Vec<_> = fs::read_dir(folder)
        .unwrap_or_else(|e| panic!("{}: {e}", folder.display()))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    let (folders, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|p| p.is_dir());
    files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "tmdl"))
        .map(|f| fs::read_to_string(f).unwrap())
        .chain(folders.iter().flat_map(|f| sources(f)))
        .collect()
}

/// The hand-written cases: name and files.
fn hand_cases() -> Vec<(String, Vec<String>)> {
    fs::read_dir(fixtures().join("hand"))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let id = entry.file_name().into_string().unwrap();
            (id, sources(&entry.path()))
        })
        .collect()
}

/// What must hold for any input: the tree prints as the file, its parts cover the file without gaps
/// or overlap, and every expression position maps to its own source bytes.
fn check_tree(tree: &Tree<'_>) {
    assert_eq!(tree.to_string(), tree.source);
    let mut lines = Vec::new();
    for node in &tree.nodes {
        check_node(tree.source, node, &mut lines);
    }
    lines.extend(tree.trailing.iter().map(|t| t.line));
    let mut at = if tree.has_bom { 3 } else { 0 };
    for (i, line) in lines.iter().enumerate() {
        assert_eq!((line.number, line.span.start), (i + 1, at));
        assert_eq!(&tree.source[at..line.span.end], line.text);
        at = line.span.end + line.ending.as_str().len();
    }
    assert_eq!(at, tree.source.len());
    for d in &tree.diagnostics {
        assert!(
            !tree.source[d.span.start..d.span.end].is_empty(),
            "{d:?} in {:?}",
            tree.source
        );
    }
}

fn check_node<'a>(source: &str, node: &Node<'a>, lines: &mut Vec<Line<'a>>) {
    lines.extend(node.leading.iter().map(|t| t.line));
    lines.push(node.line);
    let header = &node.header;
    let keyword = Some(header.keyword);
    for token in [header.reference, keyword, header.name, header.value]
        .into_iter()
        .flatten()
    {
        assert_eq!(&source[token.span.start..token.span.end], token.text);
    }
    if let Some(block) = &node.block {
        lines.extend(block.lines.iter().chain(&block.closing));
    }

    if let Some(expression) = node.expression() {
        let text = expression.text();
        let start = expression.file_offset(0);
        assert!(start >= header.value.unwrap().span.start);
        let mut end = start;
        for (i, c) in text.char_indices() {
            let span = expression.file_span(i..i + c.len_utf8());
            assert_eq!(span.start, expression.file_offset(i));
            // Only indentation, or the content of a blank line, may be left out in between.
            let skipped = &source[end..span.start];
            assert!(skipped.chars().all(char::is_whitespace), "{skipped:?}");
            let found = &source[span.start..span.end];
            if c == '\n' {
                assert!(["\n", "\r\n", "\r"].contains(&found), "{found:?}");
            } else {
                assert_eq!(found, c.to_string());
            }
            end = span.end;
        }
        assert!(end <= node.span().end);
        assert_eq!(expression.file_span(0..text.len()).end, end);
        assert_eq!(expression.file_offset(text.len()), end);
    }
    for child in &node.children {
        check_node(source, child, lines);
    }
}
