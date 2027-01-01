use super::*;

/// How an active call affects its enclosing expression. Deferred calls have no entry.
#[derive(Clone, Copy)]
pub(crate) enum VisualUse {
    Plain,
    Inherit,
    Required,
    Axis(NodeId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passing {
    Value,
    Expression,
    Reference,
}

pub(crate) fn passing(tree: &ParseArena, p: NodeId, text: &str) -> Passing {
    for n in tree.descendant_nodes(p, false) {
        match tree.nodes[n.index()].kind {
            N::TypeHint
                if tree
                    .trimmed_span(n)
                    .text(text)
                    .to_ascii_uppercase()
                    .ends_with("REF") =>
            {
                return Passing::Reference;
            }
            N::PassingModeHint if same(tree.trimmed_span(n).text(text), "EXPR") => {
                return Passing::Expression;
            }
            _ => {}
        }
    }
    Passing::Value
}

#[derive(Default)]
struct Demands {
    read: HashSet<NodeId>,
    waiting: HashMap<NodeId, Vec<(NodeId, VisualScope)>>,
    work: Vec<(NodeId, VisualScope)>,
}

impl Demands {
    fn supply(&mut self, parameter: NodeId, mode: Passing, value: (NodeId, VisualScope)) {
        match mode {
            Passing::Reference => {}
            Passing::Expression if !self.read.contains(&parameter) => {
                self.waiting.entry(parameter).or_default().push(value);
            }
            _ => self.work.push(value),
        }
    }
}

impl Binder<'_> {
    fn model_consumed_slots(&self, name: &str) -> Option<Vec<bool>> {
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
        let list = tree.children(lambda).first()?.node()?;
        let mut slots = Vec::new();
        let mut deferred = HashMap::new();
        for p in tree.declarations(list) {
            let mode = passing(&tree, p, text);
            if mode == Passing::Expression {
                deferred.insert(p, slots.len());
            }
            slots.push(mode == Passing::Value);
        }
        if deferred.is_empty() {
            return Some(slots);
        }
        // Only count direct reads. A further user function can discard
        // its argument; do not recursively reparse model call graphs here.
        for r in tree.references(text) {
            let Some(&slot) = r.declaration.and_then(|p| deferred.get(&p)) else {
                continue;
            };
            if tree
                .ancestors(r.node)
                .all(|id| match tree.nodes[id.index()].kind {
                    N::ParameterList => false,
                    N::CallExpression => tree.callee(id).is_some_and(|callee| {
                        let name = node_value(&tree, text, callee);
                        lookup(&name).is_some()
                            && !self.model.functions.iter().any(|f| same(&f.name, &name))
                    }),
                    _ => true,
                })
            {
                slots[slot] = true;
            }
        }
        Some(slots)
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
        let mut demands = Demands::default();
        demands.work.push((root, scope));
        while let Some((id, mut scope)) = demands.work.pop() {
            match self.kind(id) {
                N::FunctionDefinition | N::QueryVariableDefinition => continue,
                N::ParameterList => {
                    if kind == SourceKind::UdfBody {
                        // Model callers live in another tree. The signature
                        // applies these defaults only to omitted arguments.
                        for p in tree.declarations(id) {
                            if let Some(expr) = tree.declaration(p).and_then(|d| d.initializer) {
                                demands.supply(
                                    p,
                                    passing(tree, p, self.text),
                                    (expr, VisualScope::Visual),
                                );
                            }
                        }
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
                    match self.function(&callee.name) {
                        Some(Target::Builtin(_)) => {
                            demands
                                .work
                                .extend(tree.arguments(id).map(|arg| (arg, scope)));
                        }
                        Some(Target::QueryFunction(decl)) => {
                            let Some(lambda) = tree.declaration(decl).and_then(|d| d.initializer)
                            else {
                                continue;
                            };
                            if used.insert(decl) {
                                demands.work.push((lambda, VisualScope::Visual));
                            }
                            let Some(list) = tree.children(lambda).first().and_then(|c| c.node())
                            else {
                                continue;
                            };
                            let slots = query_slots.entry(decl).or_insert_with(|| {
                                tree.declarations(list)
                                    .map(|p| (p, passing(tree, p, self.text)))
                                    .collect::<Vec<_>>()
                            });
                            let mut args = tree.argument_slots(id);
                            for &(p, mode) in slots.iter() {
                                if let Some(arg) = args.next().flatten() {
                                    demands.supply(p, mode, (arg, scope));
                                } else if let Some(expr) =
                                    tree.declaration(p).and_then(|d| d.initializer)
                                    && used.insert(expr)
                                {
                                    demands.supply(p, mode, (expr, VisualScope::Visual));
                                }
                            }
                        }
                        Some(Target::Function(name)) if tree.arguments(id).next().is_some() => {
                            let slots = model_slots.entry(name).or_insert_with_key(|name| {
                                self.model_consumed_slots(name).unwrap_or_default()
                            });
                            for (arg, consumed) in tree.argument_slots(id).zip(slots) {
                                if let Some(arg) = arg
                                    && *consumed
                                {
                                    demands.work.push((arg, scope));
                                }
                            }
                        }
                        _ => continue,
                    }
                    continue;
                }
                _ => match self.refs.get(&id).and_then(|r| self.variable(r)) {
                    Some(Target::Parameter(p)) if demands.read.insert(p) => {
                        if let Some(values) = demands.waiting.remove(&p) {
                            demands.work.extend(values);
                        }
                    }
                    Some(Target::Variable(decl))
                        if self.kind(decl) == N::QueryVariableDefinition
                            && used.insert(decl)
                            && let Some(expr) =
                                tree.declaration(decl).and_then(|d| d.initializer) =>
                    {
                        demands.work.push((expr, VisualScope::Plain));
                    }
                    _ => {}
                },
            }
            demands.work.extend(
                tree.children(id)
                    .iter()
                    .filter_map(|c| c.node())
                    .map(|n| (n, scope)),
            );
        }
        scopes
    }
}
