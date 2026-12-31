use super::*;
use dax_contract::ProbeBinding;

pub(crate) struct Invocation {
    parameters: String,
    arguments: String,
    pub(super) bindings: Vec<ProbeBinding>,
    pub(super) gap: Option<&'static str>,
}

impl Invocation {
    // A VAR or textual substitution cannot reproduce both passing modes or
    // the engine's type conversions. Change only what the lambda returns.
    pub(crate) fn project(&self, defs: &mut String, name: &str, body: &str) -> String {
        defs.push_str(&format!(
            "\nFUNCTION {name} = {} =>\n{body}\n",
            self.parameters
        ));
        format!("{name}{}", self.arguments)
    }
}

impl Collector<'_> {
    pub(super) fn function(
        &mut self,
        caller: &Body<'_>,
        id: Id,
        handle: &dyn Fn(Id) -> NodeId,
        path: &mut Path,
        out: &mut Analysis,
        depth: usize,
    ) -> Result<()> {
        let at = path.parent.unwrap();
        let gap = |message: &str| caller.reject(id, "probe-function", message);
        let unavailable = || gap("Cannot read the called function's lambda and parameters.");
        let model_body;
        let (body, lambda, key) = match caller.target(id) {
            Some(Target::QueryFunction(decl)) => {
                let lambda = self
                    .query
                    .bindings
                    .syntax
                    .declaration(*decl)
                    .and_then(|d| d.initializer)
                    .ok_or_else(unavailable)?;
                (
                    self.query,
                    lambda,
                    format!("query-function:{}", decl.index()),
                )
            }
            Some(Target::Function(name)) => {
                let Some(e) = self
                    .model
                    .functions
                    .iter()
                    .find(|f| f.name == *name)
                    .and_then(|f| f.expression.as_ref())
                else {
                    out.nodes[at].refusal = Some(*unavailable());
                    return Ok(());
                };
                model_body = Body {
                    text: e.text(),
                    bindings: bind(self.model, e.text(), SourceKind::UdfBody, None),
                    source: Source::Model {
                        table: None,
                        object: name.clone(),
                        property: "function.expression".into(),
                    },
                    expression: Some(e),
                };
                let root = model_body.root()?;
                let lambda = model_body.children(root).next().ok_or_else(unavailable)?;
                (&model_body, lambda, format!("model-function:{name}"))
            }
            _ => unreachable!(),
        };
        let mut parts = body.children(lambda);
        let parameters = parts.next().ok_or_else(unavailable)?;
        let root = parts.next().ok_or_else(unavailable)?;
        let params: Vec<_> = body.bindings.syntax.declarations(parameters).collect();
        let syntax = &caller.bindings.syntax;
        let args: Vec<_> = syntax.argument_slots(id).collect();
        let mut bindings = vec![];
        for (i, &p) in params.iter().enumerate() {
            let argument = args
                .get(i)
                .copied()
                .flatten()
                .map(|a| caller.raw(a))
                .or_else(|| {
                    body.bindings
                        .syntax
                        .declaration(p)?
                        .initializer
                        .map(|a| body.raw(a))
                });
            let Some(argument) = argument else {
                out.nodes[at].refusal =
                    Some(*gap("No bound argument or default for this parameter."));
                return Ok(());
            };
            bindings.push(ProbeBinding {
                parameter: body.raw(p).into(),
                argument: argument.into(),
            });
        }
        out.nodes[at].bindings = bindings.clone();
        if args.len() > params.len() || self.active.len() >= 24 || !self.active.insert(key.clone())
        {
            out.nodes[at].refusal = Some(*gap(
                "Invalid arity, cyclic call or too deep a function path.",
            ));
            return Ok(());
        }
        let unsupported = if body
            .preorder(parameters)
            .any(|n| body.kind(n) == N::TypeHint && !body.raw(n).eq_ignore_ascii_case("SCALAR"))
        {
            Some("Only scalar parameter bindings are verified, not table or reference parameters.")
        } else if self.function_override(body, lambda)
            || (body.expression.is_some() && body.preorder(lambda).any(|n| {
                matches!(body.target(n), Some(Target::Measure(m)) if self.overrides.contains(&m.name.to_lowercase()))
            }))
        {
            Some("A query override would change a reference in this model function.")
        } else {
            None
        };
        let invocation = Invocation {
            bindings,
            gap: unsupported,
            parameters: body.raw(parameters).into(),
            arguments: caller
                .raw(syntax.argument_list(id).ok_or_else(unavailable)?)
                .into(),
        };
        let stability = path.stability;
        path.stability = stability.max(self.volatility(caller, id, 0));
        let keep = path.keep_filter.take();
        let table = std::mem::take(&mut path.table_input);
        path.frames.push(Frame::Function(Rc::new(invocation)));
        self.expression(body, root, None, path, out)?;
        path.frames.pop();
        self.active.remove(&key);

        // A VAL argument can still be undemanded. Only follow a nested
        // argument call from a use with no intervening guard or transition.
        // In that case both VAL and EXPR use the caller's context.
        let end = out.nodes.len();
        for (&param, arg) in params.iter().zip(args) {
            let Some(arg) = arg else { continue };
            if !caller.preorder(arg).any(|n| {
                caller.kind(n) == N::CallExpression
                    && matches!(
                        caller.target(n),
                        Some(Target::Function(_) | Target::QueryFunction(_))
                    )
            }) {
                continue;
            }
            let mut demanded = false;
            for i in at + 1..end {
                if out.operations[i] == Operation::Parameter(param)
                    && out.frames[i].len() == path.frames.len() + 2
                    && out.nodes[i].refusal.is_none()
                {
                    out.operations[i] = Operation::Argument(handle(arg));
                    demanded = true;
                }
            }
            let unsupported = path.unsupported;
            path.unsupported |= !demanded;
            self.walk(caller, arg, handle, path, out, depth + 1)?;
            path.unsupported = unsupported;
        }
        path.table_input = table;
        path.keep_filter = keep;
        path.stability = stability;
        Ok(())
    }

    pub(super) fn function_override(&self, body: &Body<'_>, root: Id) -> bool {
        body.expression.is_some()
            && !self.query_functions.is_empty()
            && body.preorder(root).any(|n| {
                matches!(body.target(n), Some(Target::Function(name)) if self.query_functions.contains(&name.to_lowercase()))
            })
    }
}
