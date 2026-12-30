use super::{Formatter, replace};
use dax_model::{Model, Severity, load_tmdl};
use dax_semantics::{ModelExpression, model_expressions};
use dax_tmdl::{Node, Tree, parse};
use std::{collections::HashMap, ops::Range, path::Path};

fn load(files: &[(String, String)]) -> Result<Model, String> {
    let load = load_tmdl(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    if let Some(d) = load
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(format!("{}: {}: {}", d.source.file, d.code, d.message));
    }
    Ok(load.model)
}

fn key<'a>(body: &ModelExpression<'a>) -> (Option<&'a str>, &'a str, &'static str) {
    (body.table, body.object, body.property)
}

pub(super) fn process(
    formatter: &Formatter,
    files: &[(String, String)],
    earlier: &[(String, String)],
    check: bool,
) -> Result<bool, String> {
    let before = load(earlier).map_err(|e| format!("Earlier model: {e}"))?;
    let previous: HashMap<_, _> = model_expressions(&before)
        .map(|b| (key(&b), b.expression.text()))
        .collect();
    let model = load(files)?;
    let mut selected = HashMap::<_, Vec<_>>::new();
    for body in model_expressions(&model) {
        if previous.get(&key(&body)) == Some(&body.expression.text()) {
            continue;
        }
        let at = body
            .expression
            .file_span(0..0)
            .ok_or("Missing TMDL source.")?;
        selected
            .entry(at.file)
            .or_default()
            .push((at.bytes.start, body));
    }
    let (mut dirty, mut failed) = (false, false);
    for (path, text) in files {
        let Some(mut bodies) = selected.remove(path.as_str()) else {
            continue;
        };
        bodies.sort_by_key(|(offset, _)| *offset);
        let tree = parse(text);
        let nodes = flatten(&tree);
        let mut edits = Vec::new();
        for (offset, body) in bodies {
            let owner = match body.table {
                Some(table) => format!("{table}[{}]", body.object),
                None => body.object.to_owned(),
            };
            let name = format!("{path}: {owner} ({})", body.property);
            let output = match formatter.format(body.expression.text(), body.kind) {
                Ok(output) if output == body.expression.text() => continue,
                Ok(output) => output,
                Err(e) => {
                    eprintln!("{name}:{e}");
                    failed = true;
                    continue;
                }
            };
            let index = nodes.partition_point(|n| n.line.span.start <= offset) - 1;
            match encode(&body, text, &nodes, index, &output) {
                Ok(replacement) => edits.push(Edit {
                    index,
                    name,
                    output,
                    replacement,
                }),
                Err(e) => {
                    eprintln!("{name}: {e}");
                    failed = true;
                }
            }
        }
        if edits.is_empty() {
            continue;
        }
        let Some(output) = rewrite(text, &nodes, &edits) else {
            for edit in edits {
                eprintln!("{}: TMDL round trip failed; file unchanged", edit.name);
            }
            failed = true;
            continue;
        };
        if check {
            dirty = true;
            for edit in edits {
                eprintln!("{}: needs formatting", edit.name);
            }
        } else if let Err(e) = replace(Path::new(path), text, &output) {
            eprintln!("{path}: {e}");
            failed = true;
        }
    }
    if failed {
        return Err("Could not format all model expressions.".into());
    }
    Ok(dirty)
}

fn flatten<'a>(tree: &'a Tree<'a>) -> Vec<&'a Node<'a>> {
    fn visit<'a>(nodes: &'a [Node<'a>], out: &mut Vec<&'a Node<'a>>) {
        for node in nodes {
            out.push(node);
            visit(&node.children, out);
        }
    }
    let mut out = Vec::new();
    visit(&tree.nodes, &mut out);
    out
}

fn reads_as(node: &Node<'_>, text: &str) -> bool {
    node.expression().is_some_and(|e| e.text() == text) || node.value().as_deref() == Some(text)
}

fn encode(
    body: &ModelExpression<'_>,
    text: &str,
    nodes: &[&Node<'_>],
    index: usize,
    output: &str,
) -> Result<String, &'static str> {
    let original = body.expression.text();
    let node = nodes[index];
    if !reads_as(node, original) {
        return Err("cannot identify this TMDL expression");
    }
    if let Some(value) = node.value() {
        if output.contains('\n') {
            let (_, operator) = node.header.operator.ok_or("missing TMDL operator")?;
            let space = &text[declaration_end(node)..operator.start];
            let space = if space.is_empty() { " " } else { space };
            let gap = &text[operator.end..node.header.value.unwrap().span.start];
            let block = promote(text, node, nodes, output);
            return Ok(format!("{space}={gap}{block}"));
        }
        if node.header.value.unwrap().text != value {
            return Ok(format!(
                "\"{}\"",
                body.expression.source_replacement(output.into())
            ));
        }
    } else if let Some(block) = &node.block {
        // Fenced expressions can start with blank lines or DAX indentation.
        // Only put back the common prefix stripped by the TMDL reader.
        let first = block
            .lines
            .iter()
            .position(|l| !l.is_blank())
            .ok_or("empty TMDL block")?;
        let offset = original.split('\n').take(first).map(|l| l.len() + 1).sum();
        let start = body
            .expression
            .file_offset(offset)
            .ok_or("missing TMDL offset")?;
        let indent = &text[block.lines[first].span.start..start];
        let mut encoded = String::new();
        for (i, line) in output.split('\n').enumerate() {
            if i > 0 {
                let ending = block
                    .lines
                    .get(i - 1)
                    .map(|l| l.ending.as_str())
                    .filter(|e| !e.is_empty())
                    .unwrap_or(node.line.ending.as_str());
                encoded.push_str(ending);
            }
            encoded.push_str(indent);
            encoded.push_str(line);
        }
        return Ok(encoded);
    } else if output.contains('\n') {
        return Ok(promote(text, node, nodes, output));
    }
    Ok(output.into())
}

fn promote(text: &str, node: &Node<'_>, nodes: &[&Node<'_>], output: &str) -> String {
    let ending = match node.line.ending.as_str() {
        "" if text.contains("\r\n") => "\r\n",
        "" if text.contains('\r') => "\r",
        "" => "\n",
        e => e,
    };
    // A fence keeps child properties outside the new block, even when
    // their indentation is deeper than the surrounding file's convention.
    let parent = node.line.indentation();
    let unit = node
        .children
        .first()
        .and_then(|c| c.line.indentation().strip_prefix(parent))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            nodes
                .iter()
                .map(|n| n.line.indentation())
                .find(|s| !s.is_empty())
        })
        .unwrap_or("\t");
    let prefix = format!("{ending}{parent}{unit}{unit}");
    format!("```{prefix}{}{prefix}```", output.replace('\n', &prefix))
}

struct Edit {
    index: usize,
    name: String,
    output: String,
    replacement: String,
}

fn declaration_end(node: &Node<'_>) -> usize {
    node.header.name.unwrap_or(node.header.keyword).span.end
}

fn range(node: &Node<'_>, output: &str) -> Option<Range<usize>> {
    if let Some(block) = &node.block {
        let last = block.lines.last()?;
        let end = if block.fenced {
            last.span.end
        } else {
            last.span.start + last.text.trim_end().len()
        };
        return Some(block.lines.first()?.span.start..end);
    }
    let span = node.header.value?.span;
    let start = if node.value().is_some() && output.contains('\n') {
        declaration_end(node)
    } else {
        span.start
    };
    Some(start..span.end)
}

fn rewrite(text: &str, nodes: &[&Node<'_>], edits: &[Edit]) -> Option<String> {
    let mut output = String::new();
    let mut start = 0;
    for edit in edits {
        let node = nodes[edit.index];
        let span = range(node, &edit.output)?;
        output.push_str(text.get(start..span.start)?);
        output.push_str(&edit.replacement);
        start = span.end;
    }
    output.push_str(&text[start..]);

    // Re-identify the edited slots from the new syntax, not from the
    // replacement lengths. In particular, a new block must not eat a sibling.
    let tree = parse(&output);
    let after = flatten(&tree);
    if tree.has_errors()
        || after.len() != nodes.len()
        || nodes
            .iter()
            .zip(&after)
            .any(|(a, b)| a.children.len() != b.children.len())
    {
        return None;
    }
    let (mut old, mut new) = (0, 0);
    for edit in edits {
        let before = nodes[edit.index];
        let node = after[edit.index];
        let a = range(before, &edit.output)?;
        let mut b = range(node, &edit.output)?;
        if before.block.is_none()
            && let Some(block) = &node.block
        {
            let closing = block.closing?;
            let start = if before.value().is_some() {
                declaration_end(node)
            } else {
                node.header.value?.span.start
            };
            b = start..closing.span.start + closing.text.trim_end().len();
        }
        if !reads_as(node, &edit.output) || text.get(old..a.start)? != output.get(new..b.start)? {
            return None;
        }
        (old, new) = (a.end, b.end);
    }
    (text[old..] == output[new..]).then_some(output)
}

#[test]
fn rejects_lossy_indentation_and_changes_outside_the_read_back_expression() {
    let text = "table T\n\tmeasure M =\n\t\t\t1+2\n\t\tformatString: 0\n";
    let tree = parse(text);
    let nodes = flatten(&tree);
    let attempt = |output: &str, replacement: &str| {
        let edit = Edit {
            index: 1,
            name: "M".into(),
            output: output.into(),
            replacement: replacement.into(),
        };
        rewrite(text, &nodes, &[edit])
    };
    assert!(attempt("1 + 2  ", "\t\t\t1 + 2  ").is_none());
    assert!(attempt("1 + 2", "\t\t\t1 + 2\n\n").is_none());
}
