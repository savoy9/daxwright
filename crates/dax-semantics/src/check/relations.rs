use super::functions::unwrapped;
use super::*;

// A query table gives its columns lineage, but naming a constructor does
// not prove its rows unique. A VAR, unlike DEFINE TABLE, changes neither.
#[derive(Clone, Copy)]
enum SourceRelation {
    Constructed,
    NamedConstructor,
    Generated,
    Parameter(NodeId),
}

fn source(b: &Bindings, mut id: NodeId) -> Option<SourceRelation> {
    let tree = &b.syntax;
    let mut named = false;
    let mut distinct = false;
    // Bound forward references, including cyclic DEFINEs.
    for _ in 0..32 {
        id = unwrapped(tree, id);
        match b.target(id) {
            Some(Target::Variable(decl)) => id = tree.declaration(*decl)?.initializer?,
            Some(Target::QueryTable(decl)) if !distinct => {
                named = true;
                id = tree.declaration(*decl)?.initializer?;
            }
            Some(Target::Parameter(p)) if !named && !distinct => {
                return Some(SourceRelation::Parameter(*p));
            }
            Some(Target::Builtin("DISTINCT")) if !named => {
                distinct = true;
                id = tree.arguments(id).next()?;
            }
            Some(Target::Builtin("GENERATESERIES")) if !named => {
                return Some(SourceRelation::Generated);
            }
            _ if tree.nodes[id.index()].kind == N::TableConstructorExpression
                || matches!(b.target(id), Some(Target::Builtin("ROW" | "DATATABLE"))) =>
            {
                return Some(if named {
                    SourceRelation::NamedConstructor
                } else if distinct {
                    SourceRelation::Generated
                } else {
                    SourceRelation::Constructed
                });
            }
            _ => return None,
        }
    }
    None
}

fn relation(b: &Bindings, call: NodeId, text: &str) -> Option<(&'static str, NodeId)> {
    let tree = &b.syntax;
    let Target::Builtin(name) = b.target(call)? else {
        return None;
    };
    let mut args = tree.argument_slots(call);
    let arg = match *name {
        "ROWNUMBER" => args.next()??,
        "RANK" => match args.next()? {
            Some(first) if !matches!(b.target(first), Some(Target::Keyword)) => first,
            _ => args.next()??,
        },
        "WINDOW" => bind::window_arguments(tree, call, text)
            .get(4)
            .copied()
            .flatten()?,
        "INDEX" | "OFFSET" => args.nth(1)??,
        _ => return None,
    };
    if tree.arguments(call).any(|a| {
        matches!(
            b.target(unwrapped(tree, a)),
            Some(Target::Builtin("MATCHBY" | "PARTITIONBY"))
        )
    }) {
        return None;
    }
    Some((name, arg))
}

// A rank can disappear in a dead IF branch, an unused VAR or even an
// ignored VAL. Only inspect calls whose result is projected directly.
fn projected(b: &Bindings, expr: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let tree = &b.syntax;
    let mut work = vec![expr];
    std::iter::from_fn(move || {
        while let Some(id) = work.pop() {
            let id = unwrapped(tree, id);
            match tree.nodes[id.index()].kind {
                N::VariableExpression => work.extend(tree.return_expression(id)),
                N::TableConstructorExpression | N::RowConstructorExpression => {
                    work.extend(tree.elements(id))
                }
                N::CallExpression => match b.target(id) {
                    Some(Target::Builtin("ADDCOLUMNS")) => {
                        work.extend(tree.arguments(id).skip(2).step_by(2))
                    }
                    Some(Target::Builtin("ROW")) => {
                        work.extend(tree.arguments(id).skip(1).step_by(2))
                    }
                    Some(Target::Builtin("COUNTROWS")) => {
                        if let Some(arg) = tree.arguments(id).next() {
                            return Some(unwrapped(tree, arg));
                        }
                    }
                    _ => return Some(id),
                },
                _ => {}
            }
        }
        None
    })
}

fn rejects(name: &str, input: SourceRelation) -> bool {
    match input {
        SourceRelation::Constructed => true,
        SourceRelation::NamedConstructor => matches!(name, "WINDOW" | "INDEX" | "OFFSET"),
        SourceRelation::Generated => matches!(name, "ROWNUMBER" | "RANK" | "OFFSET"),
        SourceRelation::Parameter(_) => false,
    }
}

// Store a slot, never a node ID from the function's private syntax tree.
#[derive(Clone, Copy)]
pub(super) struct Requirement {
    name: &'static str,
    slot: usize,
}

impl Requirement {
    pub(super) fn returned(b: &Bindings, body: NodeId, list: NodeId, text: &str) -> Option<Self> {
        let tree = &b.syntax;
        projected(b, body).find_map(|call| {
            let (name, arg) = relation(b, call, text)?;
            let SourceRelation::Parameter(p) = source(b, arg)? else {
                return None;
            };
            let slot = tree.declarations(list).position(|id| id == p)?;
            Some(Self { name, slot })
        })
    }
}

impl Report {
    pub(super) fn check_relations(
        &mut self,
        model: &Model,
        b: &Bindings,
        text: &str,
        expr: NodeId,
        span: &impl Fn(TextSpan) -> SourceSpan,
    ) {
        let tree = &b.syntax;
        for call in projected(b, expr) {
            let input = relation(b, call, text).or_else(|| {
                let req = self.signatures.relation(model, b, call, text)?;
                Some((req.name, tree.argument_slots(call).nth(req.slot)??))
            });
            if let Some((name, arg)) = input
                && source(b, arg).is_some_and(|input| rejects(name, input))
            {
                let reason = if matches!(name, "ROWNUMBER" | "RANK") {
                    "contains only columns added by DAX table functions"
                } else {
                    "may have duplicate rows"
                };
                self.error(
                    "invalid-relation",
                    span(tree.trimmed_span(arg)),
                    format!("{name}'s relation {reason}."),
                );
            }
        }
    }
}
