use super::*;

/// How an active call affects its enclosing expression. Deferred calls have no entry.
#[derive(Clone, Copy)]
pub(crate) enum VisualUse {
    Plain,
    Inherit,
    Required,
    Axis(NodeId),
}

pub(crate) fn eager_parameter(tree: &ParseArena, p: NodeId, text: &str) -> bool {
    tree.descendant_nodes(p, false).any(|n| {
        tree.nodes[n.index()].kind == N::PassingModeHint
            && same(tree.trimmed_span(n).text(text), "VAL")
    })
}

fn eager_slots(tree: &ParseArena, lambda: NodeId, text: &str) -> Vec<bool> {
    let Some(list) = tree.children(lambda).first().and_then(|c| c.node()) else {
        return Vec::new();
    };
    tree.declarations(list)
        .map(|p| eager_parameter(tree, p, text))
        .collect()
}

impl Binder<'_> {
    // Model callers have a different syntax tree. Keep all their eager
    // defaults conditional in the signature; visit only omitted ones in a query.
    fn eager_defaults(&self, list: NodeId, call: Option<NodeId>) -> impl Iterator<Item = NodeId> {
        let tree = self.tree;
        let args = call
            .into_iter()
            .flat_map(|id| tree.argument_slots(id))
            .chain(std::iter::repeat(None));
        tree.declarations(list).zip(args).filter_map(|(p, arg)| {
            let expr = tree.declaration(p)?.initializer?;
            (arg.is_none() && eager_parameter(tree, p, self.text)).then_some(expr)
        })
    }

    fn model_eager_slots(&self, name: &str) -> Option<Vec<bool>> {
        let text = self
            .model
            .functions
            .iter()
            .find(|f| f.name == name)?
            .expression
            .as_ref()?
            .text();
        let tree = parse(text, parse_options(SourceKind::UdfBody));
        if !tree.diagnostics.is_empty() {
            return None;
        }
        let lambda = tree.children(tree.root()?).first()?.node()?;
        Some(eager_slots(&tree, lambda, text))
    }

    // Start from expressions the engine binds, not from all DEFINE declarations.
    // A variable has its own scope; a function inherits its callers' visual context.
    pub(super) fn visual_scopes(
        &self,
        root: NodeId,
        kind: SourceKind,
    ) -> HashMap<NodeId, VisualScope> {
        let tree = self.tree;
        let mut scopes = HashMap::new();
        let mut model_slots = HashMap::new();
        let mut query_slots = HashMap::new();
        let mut used = HashSet::new();
        let scope = if matches!(kind, SourceKind::UdfBody | SourceKind::VisualCalculation) {
            VisualScope::Visual
        } else {
            VisualScope::Plain
        };
        let mut work = vec![(root, scope)];
        while let Some((id, mut scope)) = work.pop() {
            match self.kind(id) {
                N::FunctionDefinition | N::QueryVariableDefinition => continue,
                N::ParameterList => {
                    if kind == SourceKind::UdfBody {
                        work.extend(
                            self.eager_defaults(id, None)
                                .map(|expr| (expr, VisualScope::Visual)),
                        );
                    }
                    continue;
                }
                N::ColumnDefinition => {
                    if !self.projected(id) {
                        continue;
                    }
                    if self.rows.get(&id).is_some_and(|row| row.visual_scope) {
                        scope = VisualScope::Visual;
                    }
                }
                N::CallExpression => {
                    scopes.insert(id, scope);
                    let Some(callee) = tree.callee(id).and_then(|n| self.refs.get(&n)) else {
                        continue;
                    };
                    let slots = match self.function(&callee.name) {
                        Some(Target::Builtin(_)) => {
                            work.extend(tree.arguments(id).map(|arg| (arg, scope)));
                            continue;
                        }
                        Some(Target::QueryFunction(decl)) => {
                            let Some(lambda) = tree.declaration(decl).and_then(|d| d.initializer)
                            else {
                                continue;
                            };
                            if used.insert(decl) {
                                work.push((lambda, VisualScope::Visual));
                            }
                            if let Some(list) = tree.children(lambda).first().and_then(|c| c.node())
                            {
                                for expr in self.eager_defaults(list, Some(id)) {
                                    if used.insert(expr) {
                                        work.push((expr, VisualScope::Visual));
                                    }
                                }
                            }
                            query_slots
                                .entry(decl)
                                .or_insert_with(|| eager_slots(tree, lambda, self.text))
                        }
                        Some(Target::Function(name)) if tree.arguments(id).next().is_some() => {
                            model_slots.entry(name).or_insert_with_key(|name| {
                                self.model_eager_slots(name).unwrap_or_default()
                            })
                        }
                        _ => continue,
                    };
                    // An EXPR or reference argument may be ignored entirely.
                    for (arg, eager) in tree.argument_slots(id).zip(slots) {
                        if let Some(arg) = arg
                            && *eager
                        {
                            work.push((arg, scope));
                        }
                    }
                    continue;
                }
                _ => {
                    if let Some(r) = self.refs.get(&id)
                        && let Some(Target::Variable(decl)) = self.variable(r)
                        && self.kind(decl) == N::QueryVariableDefinition
                        && used.insert(decl)
                        && let Some(expr) = tree.declaration(decl).and_then(|d| d.initializer)
                    {
                        work.push((expr, VisualScope::Plain));
                    }
                }
            }
            work.extend(
                tree.children(id)
                    .iter()
                    .filter_map(|c| c.node())
                    .map(|n| (n, scope)),
            );
        }
        scopes
    }
}
