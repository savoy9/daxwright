use dax_core::{NodeId, NodeKind as N, ParseArena, TokenKind as K, lex, parse};
use std::collections::HashMap;

pub(crate) struct Pattern {
    text: String,
    tree: ParseArena,
    root: NodeId,
    holes: HashMap<NodeId, String>,
    rests: HashMap<NodeId, usize>,
}

fn expression(text: &str) -> Result<ParseArena, String> {
    let tree = parse(text, Default::default());
    if let Some(d) = tree.diagnostics.first() {
        return Err(format!(
            "{} at byte {}",
            d.code.default_message(),
            d.span.start
        ));
    }
    Ok(tree)
}

impl Pattern {
    pub fn compile(source: &str) -> Result<Self, String> {
        // Only rewrite dollar tokens, never dollars inside strings, names or trivia.
        // Equal-width identifiers keep every source offset intact.
        let mut text = source.to_owned();
        let mut offsets = HashMap::new();
        for token in lex(source, Default::default()).tokens {
            if token.span.text(source) != "$" {
                continue;
            }
            let start = token.span.start as usize;
            let tail = &source[start + 1..];
            let name = if tail.starts_with("...") {
                "..."
            } else {
                tail.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap()
            };
            if name.is_empty() {
                return Err("expected $name or $...".into());
            }
            text.replace_range(start..start + 1 + name.len(), &"_".repeat(name.len() + 1));
            offsets.insert(token.span.start, name);
        }
        let tree = expression(&text)?;
        let root = tree
            .expression(tree.root().unwrap())
            .ok_or("expected a DAX expression")?;
        let mut holes = HashMap::new();
        let mut rests = HashMap::new();
        for id in tree.descendant_nodes(tree.root().unwrap(), false) {
            let node = &tree.nodes[id.index()];
            if node.kind != N::IdentifierName {
                continue;
            }
            let span = tree.trimmed_span(id);
            let Some(name) = offsets.remove(&span.start) else {
                continue;
            };
            if span.length as usize != name.len() + 1 {
                return Err("expected a separate placeholder".into());
            }
            let parent = node.parent.unwrap();
            if name == "..." {
                if tree.nodes[parent.index()].kind != N::Argument {
                    return Err("$... must occupy an argument slot".into());
                }
                let list = tree.nodes[parent.index()].parent.unwrap();
                let slot = tree
                    .argument_slots(list)
                    .position(|n| n == Some(id))
                    .unwrap();
                if rests.insert(list, slot).is_some() {
                    return Err("only one $... per argument list".into());
                }
            } else {
                holes.insert(id, name.to_owned());
            }
        }
        if !offsets.is_empty() || holes.contains_key(&root) {
            return Err(
                "use placeholders inside an expression, not as a declaration or entire pattern"
                    .into(),
            );
        }
        Ok(Self {
            text,
            tree,
            root,
            holes,
            rests,
        })
    }

    pub fn example(&self, text: &str, bad: bool) -> Result<(), String> {
        let tree = expression(text)?;
        let found = tree
            .descendant_nodes(tree.root().unwrap(), false)
            .any(|id| self.matches(&tree, text, id));
        if found != bad {
            return Err(if bad {
                "bad example did not match"
            } else {
                "good example matched"
            }
            .into());
        }
        Ok(())
    }

    pub fn matches(&self, tree: &ParseArena, text: &str, id: NodeId) -> bool {
        let node = &tree.nodes[id.index()];
        if self.tree.nodes[self.root.index()].kind != node.kind
            || node.parent.is_some_and(|p| {
                matches!(tree.nodes[p.index()].kind, N::QualifiedName | N::DottedName)
                    || tree.callee(p) == Some(id)
            })
        {
            return false;
        }
        let mut captures = HashMap::new();
        // Long left-associative chains can exceed the parser's nesting limit
        // in tree depth. Keep the comparison stack off the call stack.
        let mut stack = vec![(self.root, id, true)];
        while let Some((left, right, pattern)) = stack.pop() {
            let (a, source) = if pattern {
                (&self.tree, self.text.as_str())
            } else {
                (tree, text)
            };
            if pattern && let Some(name) = self.holes.get(&left) {
                if let Some(previous) = captures.insert(name, right) {
                    stack.push((previous, right, false));
                }
                continue;
            }
            if a.nodes[left.index()].kind != tree.nodes[right.index()].kind {
                return false;
            }
            if pattern && let Some(&rest) = self.rests.get(&left) {
                let args: Vec<_> = a.argument_slots(left).collect();
                let actual: Vec<_> = tree.argument_slots(right).collect();
                if actual.len() + 1 < args.len() {
                    return false;
                }
                let suffix = args.len() - rest - 1;
                for (x, y) in args[..rest].iter().zip(&actual[..rest]).chain(
                    args[rest + 1..]
                        .iter()
                        .zip(&actual[actual.len() - suffix..]),
                ) {
                    match (*x, *y) {
                        (Some(x), Some(y)) => stack.push((x, y, true)),
                        (None, None) => (),
                        _ => return false,
                    }
                }
                continue;
            }
            let xs = a.children(left);
            let ys = tree.children(right);
            if xs.len() != ys.len() {
                return false;
            }
            for (x, y) in xs.iter().zip(ys) {
                match (x.node(), y.node()) {
                    (Some(l), Some(r)) => stack.push((l, r, pattern)),
                    (None, None) => {
                        let l = &a.tokens[x.token().unwrap().index()];
                        let r = &tree.tokens[y.token().unwrap().index()];
                        let (s, t) = (l.span.text(source), r.span.text(text));
                        if l.kind != r.kind
                            || if l.kind == K::StringLiteralToken {
                                s != t
                            } else {
                                !s.eq_ignore_ascii_case(t)
                            }
                        {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
        }
        true
    }
}
