use crate::{Body, Run, rules::unwrap};
use dax_core::{NodeId, NodeKind as N, SourceKind};
use dax_model::{DataType, Model};
use dax_semantics::{Target, bind};
use std::collections::HashSet;

impl Run<'_> {
    pub(super) fn manual_time(&mut self, body: &Body<'_>) {
        if body.kind == SourceKind::CalculatedTable
            || (body.kind == SourceKind::CalculatedColumn
                && self.model.tables.iter().any(|t| {
                    Some(t.name.as_str()) == body.table
                        && (!t.calendars.is_empty()
                            || t.columns
                                .iter()
                                .any(|c| c.is_key && c.data_type == Some(DataType::DateTime)))
                }))
        {
            return;
        }
        let tree = &body.bindings.syntax;
        let ranges = std::cell::LazyCell::new(|| body.range_inputs(self.model));
        for id in tree.descendant_nodes(tree.root().unwrap(), false) {
            let detail = match tree.nodes[id.index()].kind {
                N::BinaryExpression
                    if body.shift(id, |date, days| {
                        body.period_days(days) && body.is_date(self.model, date)
                    }) =>
                {
                    "A fixed day count may not match a calendar period."
                }
                N::CallExpression if body.function_shift(self.model, id) => {
                    "This function uses a fixed day count to shift a date."
                }
                N::CallExpression if body.rebuilt_date(id) => {
                    "Rebuilding a date can roll an invalid day into the next month."
                }
                N::BinaryExpression | N::CallExpression if body.leap_test(id) => {
                    "Review this manual leap-year test."
                }
                _ => continue,
            };
            if !ranges.contains(&id) {
                self.emit(
                    "manual-time-intelligence",
                    body.span(tree.trimmed_span(id)),
                    detail,
                    None,
                );
            }
        }
    }
}

impl Body<'_> {
    fn binary(&self, id: NodeId) -> Option<(NodeId, &str, NodeId)> {
        let tree = &self.bindings.syntax;
        let id = unwrap(tree, id);
        if tree.nodes[id.index()].kind != N::BinaryExpression {
            return None;
        }
        let parts = tree.children(id);
        let op = tree.tokens[parts[1].token()?.index()].span.text(self.text);
        Some((parts[0].node()?, op, parts[2].node()?))
    }

    fn builtin(&self, id: NodeId) -> Option<&'static str> {
        let tree = &self.bindings.syntax;
        let id = unwrap(tree, id);
        match self.bindings.target(id)? {
            Target::Builtin(name) if tree.nodes[id.index()].kind == N::CallExpression => Some(name),
            _ => None,
        }
    }

    // Only a comparison involving dates suggests a window. A numeric test
    // like MOD(YEAR(x), 4) > 0 is still evidence of manual leap-year logic.
    fn date_range(&self, model: &Model, id: NodeId) -> bool {
        let Some((a, "<" | "<=" | ">" | ">=", b)) = self.binary(id) else {
            return false;
        };
        [a, b].into_iter().any(|n| {
            self.is_date(model, n)
                || self
                    .result(n)
                    .is_some_and(|value| self.shift(value, |date, _| self.is_date(model, date)))
        })
    }

    // Range boundaries often mean precisely N days. Follow query-local
    // declarations and inclusive windows such as end - 30 + 1.
    fn range_inputs(&self, model: &Model) -> HashSet<NodeId> {
        let tree = &self.bindings.syntax;
        let mut pending = Vec::new();
        for id in tree.descendant_nodes(tree.root().unwrap(), false) {
            match self.builtin(id) {
                Some("DATESBETWEEN" | "DATESINPERIOD" | "CALENDAR") => pending.push(id),
                Some("ADDCOLUMNS" | "SELECTCOLUMNS" | "GENERATE")
                    if matches!(
                        tree.arguments(id)
                            .next()
                            .and_then(|n| self.result(n))
                            .and_then(|n| self.builtin(n)),
                        Some("CALENDAR" | "CALENDARAUTO")
                    ) =>
                {
                    pending.push(id)
                }
                _ if self.date_range(model, id) => pending.push(id),
                _ => (),
            }
        }
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id) {
                if matches!(
                    self.bindings.target(id),
                    Some(Target::Variable(_) | Target::QueryMeasure(_))
                ) {
                    pending.extend(self.result(id));
                }
                pending.extend(tree.children(id).iter().filter_map(|c| c.node()));
            }
        }
        seen
    }

    fn is_date(&self, model: &Model, id: NodeId) -> bool {
        let tree = &self.bindings.syntax;
        let mut next = Some(id);
        let mut seen = HashSet::new();
        while let Some(id) = next.and_then(|n| self.result(n)) {
            if !seen.insert(id) {
                return false;
            }
            match self.bindings.target(id) {
                Some(Target::Column { table, name }) => {
                    return model
                        .tables
                        .iter()
                        .find(|t| t.name == *table)
                        .and_then(|t| t.columns.iter().find(|c| c.name == *name))
                        .is_some_and(|c| c.data_type == Some(DataType::DateTime));
                }
                Some(Target::Measure(m)) => {
                    return model
                        .tables
                        .iter()
                        .find(|t| t.name == m.table)
                        .and_then(|t| t.measures.iter().find(|v| v.name == m.name))
                        .is_some_and(|v| v.data_type == Some(DataType::DateTime));
                }
                Some(Target::Builtin(
                    "TODAY" | "NOW" | "UTCTODAY" | "UTCNOW" | "DATE" | "DATEVALUE" | "EDATE"
                    | "EOMONTH",
                )) => return true,
                Some(Target::Builtin(
                    "MIN" | "MAX" | "SELECTEDVALUE" | "CALCULATE" | "RELATED",
                )) => {
                    next = tree.arguments(id).next();
                }
                _ => {
                    return tree.nodes[id.index()].kind == N::LiteralExpression
                        && tree
                            .trimmed_span(id)
                            .text(self.text)
                            .get(..3)
                            .is_some_and(|s| s.eq_ignore_ascii_case("dt\""));
                }
            }
        }
        false
    }

    fn period_days(&self, id: NodeId) -> bool {
        // 28, 91 and 364 are whole weeks. A 29-day shift is too ambiguous
        // to treat as an approximation of a month.
        matches!(
            self.result(id).and_then(|n| self.number(n)).map(f64::abs),
            Some(30.0 | 31.0 | 90.0 | 92.0 | 365.0 | 366.0)
        )
    }

    fn shift(&self, id: NodeId, matches: impl Fn(NodeId, NodeId) -> bool) -> bool {
        matches!(self.binary(id), Some((a, op @ ("+" | "-"), b))
            if matches(a, b) || (op == "+" && matches(b, a)))
    }

    // A model function's parameter names are not evidence of their types.
    // Match by declaration slot, with date and constant evidence at the call.
    fn function_shift(&self, model: &Model, id: NodeId) -> bool {
        let Some(Target::Function(name)) = self.bindings.target(id) else {
            return false;
        };
        let args: Vec<_> = self.bindings.syntax.argument_slots(id).collect();
        if !args.iter().flatten().any(|&n| self.period_days(n)) {
            return false;
        }
        let Some(expr) = model
            .functions
            .iter()
            .find(|f| f.name == *name)
            .and_then(|f| f.expression.as_ref())
        else {
            return false;
        };
        let bindings = bind(model, expr.text(), SourceKind::UdfBody, None);
        let tree = &bindings.syntax;
        if !tree.diagnostics.is_empty() {
            return false;
        }
        let fun = Body {
            bindings: &bindings,
            text: expr.text(),
            kind: SourceKind::UdfBody,
            table: None,
            object: name,
            property: "function.expression",
            expression: Some(expr),
            file: None,
        };
        let root = tree.root().unwrap();
        let Some(list) = tree
            .descendant_nodes(root, false)
            .find(|n| tree.nodes[n.index()].kind == N::ParameterList)
        else {
            return false;
        };
        let argument = |n| {
            let Target::Parameter(p) = bindings.target(fun.result(n)?)? else {
                return None;
            };
            let slot = tree.declarations(list).position(|d| d == *p)?;
            args.get(slot).copied().flatten()
        };
        let ranges = std::cell::LazyCell::new(|| fun.range_inputs(model));
        tree.descendant_nodes(root, false).any(|n| {
            tree.nodes[n.index()].kind == N::BinaryExpression
                && fun.shift(n, |date, days| {
                    argument(days).is_some_and(|a| self.period_days(a))
                        && (fun.is_date(model, date)
                            || argument(date).is_some_and(|a| self.is_date(model, a)))
                })
                && !ranges.contains(&n)
        })
    }

    fn component(&self, id: NodeId, name: &str) -> Option<NodeId> {
        let id = self.result(id)?;
        if self.builtin(id)? != name {
            return None;
        }
        self.result(self.bindings.syntax.arguments(id).next()?)
    }

    fn same_date(&self, a: NodeId, b: NodeId) -> bool {
        let tree = &self.bindings.syntax;
        a == b
            || (self.bindings.target(a) == self.bindings.target(b)
                && tree
                    .trimmed_span(a)
                    .text(self.text)
                    .eq_ignore_ascii_case(tree.trimmed_span(b).text(self.text)))
    }

    fn rebuilt_date(&self, id: NodeId) -> bool {
        if self.builtin(id) != Some("DATE") {
            return false;
        }
        let mut args = self.bindings.syntax.arguments(id);
        let (Some(y), Some(m), Some(d)) = (args.next(), args.next(), args.next()) else {
            return false;
        };
        let Some(date) = self.component(d, "DAY") else {
            return false;
        };
        let mut shifted = false;
        for (arg, name) in [(y, "YEAR"), (m, "MONTH")] {
            let part = match self.result(arg).and_then(|n| self.binary(n)) {
                Some((part, "+" | "-", delta)) if self.number(delta).is_some_and(|v| v != 0.0) => {
                    shifted = true;
                    part
                }
                _ => arg,
            };
            if !self
                .component(part, name)
                .is_some_and(|x| self.same_date(x, date))
            {
                return false;
            }
        }
        shifted
    }

    fn february_end(&self, id: NodeId) -> bool {
        let tree = &self.bindings.syntax;
        let Some(id) = self.result(id) else {
            return false;
        };
        // Filtering to one specific day is not a leap-year calculation.
        if self.builtin(id) != Some("DATE") {
            return false;
        }
        let mut args = tree.arguments(id);
        let Some(year) = args.next().and_then(|y| self.result(y)) else {
            return false;
        };
        let year = match self.binary(year) {
            Some((base, "+" | "-", _)) => base,
            _ => year,
        };
        self.component(year, "YEAR").is_some()
            && args.next().and_then(|m| self.number(m)) == Some(2.0)
            && matches!(args.next().and_then(|d| self.number(d)), Some(28.0 | 29.0))
    }

    fn leap_test(&self, id: NodeId) -> bool {
        let tree = &self.bindings.syntax;
        let pair = match self.builtin(id) {
            Some("MOD") => {
                let mut args = tree.arguments(id);
                return args
                    .next()
                    .and_then(|n| self.component(n, "YEAR"))
                    .is_some()
                    && matches!(
                        args.next().and_then(|n| self.number(n)),
                        Some(4.0 | 100.0 | 400.0)
                    );
            }
            Some("AND") => {
                let mut args = tree.arguments(id);
                args.next().zip(args.next())
            }
            _ => match self.binary(id) {
                Some((a, "&&", b)) => Some((a, b)),
                Some((a, "=" | "==", b)) => {
                    return self.february_end(a) || self.february_end(b);
                }
                _ => None,
            },
        };
        let Some((a, b)) = pair else { return false };
        let test = |n, name, values: &[f64]| {
            let (a, "=" | "==", b) = self.binary(n)? else {
                return None;
            };
            [(a, b), (b, a)].into_iter().find_map(|(part, value)| {
                if values.contains(&self.number(value)?) {
                    self.component(part, name)
                } else {
                    None
                }
            })
        };
        [(a, b), (b, a)].into_iter().any(|(month, day)| {
            test(month, "MONTH", &[2.0])
                .zip(test(day, "DAY", &[28.0, 29.0]))
                .is_some_and(|(m, d)| self.same_date(m, d))
        })
    }
}
