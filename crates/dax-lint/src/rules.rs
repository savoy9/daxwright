use crate::{Body, Run, edits::unused_span};
use dax_analysis::bindings::{Cache, FingerprintFields};
use dax_contract::{Source, SourceSpan};
use dax_core::{
    NodeId, NodeKind as N, ParseArena, SourceKind, TextSpan, TokenKind as K,
    is_valid_bare_identifier, quote_table_name,
};
use dax_model::{ColumnRef, DataType, Model, SecurityFiltering};
use dax_semantics::{FilterEffect, Function, Iteration, Target, file_span, lookup};
use std::collections::{HashSet, hash_map::Entry};

pub(super) fn unwrap(tree: &ParseArena, mut id: NodeId) -> NodeId {
    while tree.nodes[id.index()].kind == N::ParenthesizedExpression {
        id = tree.expression(id).unwrap();
    }
    id
}

// Return the table input only for expressions evaluated exclusively per row.
pub(super) fn row_input(f: &Function, args: &[Option<NodeId>], index: usize) -> Option<NodeId> {
    let Iteration::Rows { table, expressions } = f.iteration() else {
        return None;
    };
    // Without Value, RANKX also evaluates Expression outside the row.
    if f.name == "RANKX" && args.get(2).is_none_or(Option::is_none) {
        return None;
    }
    let slot = f.argument(index, args.len())?;
    if expressions
        .iter()
        .any(|&i| f.arguments[i].name == slot.name)
    {
        return *args.get(table)?;
    }
    None
}

fn has_comment(tree: &ParseArena, span: TextSpan) -> bool {
    tree.trivia.iter().any(|t| {
        t.kind.is_comment_trivia() && t.span.start >= span.start && t.span.start < span.end()
    })
}

// A disconnected measure table's role does not constrain USERELATIONSHIP.
// Follow security directions, not report cross-filter directions.
fn security_sources<'a>(model: &'a Model, columns: &'a [ColumnRef; 2]) -> HashSet<&'a str> {
    let mut pending = vec![columns[0].table.as_str(), columns[1].table.as_str()];
    let mut seen = HashSet::new();
    while let Some(table) = pending.pop() {
        if !seen.insert(table) {
            continue;
        }
        for r in &model.relationships {
            if !r.is_active || r.security_filtering == SecurityFiltering::None {
                continue;
            }
            let (Some(from), Some(to)) = (&r.from, &r.to) else {
                continue;
            };
            if from.table == table {
                pending.push(&to.table);
            } else if to.table == table && r.security_filtering == SecurityFiltering::BothDirections
            {
                pending.push(&from.table);
            }
        }
    }
    seen
}

// Compare canonical L1 bytes, not just hashes.
pub(super) fn fingerprint(tree: &ParseArena, text: &str, kind: SourceKind) -> Option<Vec<u8>> {
    FingerprintFields {
        l1_canonical: true,
        ..Default::default()
    }
    .read(&Cache::default(), tree, text, kind)
    .ok()?
    .fingerprints
    .normalized?
    .canonical
}

impl Run<'_> {
    pub(super) fn body(&mut self, body: &Body<'_>) {
        let b = body.bindings;
        let tree = &b.syntax;
        if !tree.diagnostics.is_empty() {
            self.incomplete = true;
            self.unknown_activation = true;
            return;
        }
        if body.kind == SourceKind::Measure && self.enabled("duplicate-measure") {
            self.duplicate(body);
        }
        if body.kind == SourceKind::Measure && self.enabled("measure-length") {
            self.measure_length(body, tree.trimmed_span(tree.root().unwrap()));
        }
        if body.kind == SourceKind::Query {
            self.query(body);
        }
        let generated = body.kind == SourceKind::CalculatedColumn
            && self
                .model
                .tables
                .iter()
                .any(|t| t.is_auto_date && Some(t.name.as_str()) == body.table);
        if !generated && self.enabled("manual-time-intelligence") {
            self.manual_time(body);
        }
        let comments = &self.config.rules["comments"];
        if comments.severity.is_some() {
            for t in &tree.trivia {
                if t.kind.is_comment_trivia()
                    && (comments.option.as_deref() == Some("all")
                        || t.span.text(body.text).to_ascii_lowercase().contains("todo"))
                {
                    let fix = body.verified(self.model, t.span, " ".into());
                    self.emit("comments", body.span(t.span), "", fix);
                }
            }
        }
        let mut used = HashSet::new();
        for reference in tree.references(body.text) {
            let id = reference.node;
            let at = tree.trimmed_span(id);
            match b.target(id) {
                Some(Target::Variable(declaration)) => {
                    used.insert(*declaration);
                }
                Some(Target::Column { table, .. })
                    if !generated
                        && reference.qualifier.is_none()
                        && self.enabled("unqualified-column") =>
                {
                    let prefix = if is_valid_bare_identifier(table)
                        && dax_semantics::lookup(table).is_none()
                    {
                        table.clone()
                    } else {
                        quote_table_name(table)
                    };
                    let fix =
                        body.verified(self.model, at, format!("{prefix}{}", at.text(body.text)));
                    self.emit("unqualified-column", body.span(at), "", fix);
                }
                Some(Target::Measure(_) | Target::QueryMeasure(_))
                    if reference.qualifier.is_some() && self.enabled("qualified-measure") =>
                {
                    let (_, member) = tree.qualified_name(id).unwrap();
                    let replacement = tree.trimmed_span(member).text(body.text);
                    if !has_comment(tree, at)
                        && let Some(fix) = body.verified(self.model, at, replacement.into())
                    {
                        self.emit("qualified-measure", body.span(at), "", Some(fix));
                    }
                }
                _ => (),
            }
        }
        for id in tree.descendant_nodes(tree.root().unwrap(), false) {
            if self.stats.enabled && tree.nodes[id.index()].kind == N::CallExpression {
                self.iterator_size(body, id);
            }
            for (name, pattern) in &self.config.patterns {
                if pattern.matches(tree, body.text, id)
                    && (!self.config.rules[name].measure_only || body.in_measure(id))
                {
                    self.emit(name, body.span(tree.trimmed_span(id)), "", None);
                }
            }
            match tree.nodes[id.index()].kind {
                N::VariableExpression if self.enabled("return-result") => {
                    self.return_result(body, id)
                }
                N::VariableDeclaration | N::QueryVariableDefinition => {
                    if self.enabled("variable-prefix") {
                        self.variable_prefix(body, id);
                    }
                    if used.contains(&id) || !self.enabled("unused-variable") {
                        continue;
                    }
                    let span = unused_span(tree, id).filter(|s| !has_comment(tree, *s));
                    let fix = span.and_then(|s| body.verified(self.model, s, String::new()));
                    self.emit(
                        "unused-variable",
                        body.span(span.unwrap_or_else(|| tree.trimmed_span(id))),
                        "",
                        fix,
                    );
                }
                N::BinaryExpression if self.enabled("divide") => {
                    let parts = tree.children(id);
                    let op = &tree.tokens[parts[1].token().unwrap().index()];
                    if op.kind == K::SlashToken
                        && (self.config.rules["divide"].option.as_deref() == Some("always")
                            || !body.safe_divisor(id, parts[2].node().unwrap()))
                    {
                        self.emit("divide", body.span(op.span), "", None);
                    }
                }
                N::CallExpression => match b.target(id) {
                    Some(Target::Builtin("CALCULATE" | "CALCULATETABLE")) => {
                        if self.enabled("calculate-depth") {
                            self.calculate_depth(body, id);
                        }
                        let mut slots = tree.argument_slots(id);
                        let Some(Some(first)) = slots.next() else {
                            continue;
                        };
                        if matches!(b.target(id), Some(Target::Builtin("CALCULATE")))
                            && matches!(b.target(unwrap(tree, first)), Some(Target::Variable(_)))
                        {
                            self.emit(
                                "calculate-variable",
                                body.span(tree.trimmed_span(id)),
                                "",
                                None,
                            );
                        }
                        for filter in slots.flatten() {
                            if self.enabled("keepfilters") {
                                self.keepfilters(body, filter);
                            }
                            if let Some(at) = body.table_filter(first, filter) {
                                self.emit("filter-table", body.span(at), "", None);
                            }
                        }
                    }
                    Some(Target::Builtin("USERELATIONSHIP")) => self.activation(body, id),
                    Some(Target::Builtin("LOOKUPVALUE")) => self.lookupvalue(body, id),
                    Some(Target::Builtin("SUMMARIZE"))
                        if body.kind == SourceKind::Query
                            && body.extensions(id).next().is_some() =>
                    {
                        self.emit(
                            "summarize-extension",
                            body.span(tree.trimmed_span(id)),
                            "",
                            None,
                        );
                    }
                    _ => (),
                },
                _ => (),
            }
        }
    }

    fn duplicate(&mut self, body: &Body<'_>) {
        let tree = &body.bindings.syntax;
        // Constant placeholders for report layout are common, not shared logic.
        if let Some(expr) = tree.expression(tree.root().unwrap())
            && tree.nodes[unwrap(tree, expr).index()].kind == N::LiteralExpression
        {
            return;
        }
        let Some(key) = fingerprint(tree, body.text, body.kind) else {
            self.incomplete = true;
            return;
        };
        match self.measures.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(body.object.into());
            }
            Entry::Occupied(entry) => {
                let detail = format!("First definition: [{}].", entry.get());
                self.emit(
                    "duplicate-measure",
                    body.span(tree.trimmed_span(tree.root().unwrap())),
                    &detail,
                    None,
                );
            }
        }
    }

    fn activation(&mut self, body: &Body<'_>, id: NodeId) {
        let tree = &body.bindings.syntax;
        let Some(columns) = body.bindings.relationship_columns(id) else {
            self.unknown_activation = true;
            return;
        };
        for (i, rel) in self.model.relationships.iter().enumerate() {
            if rel.connects(&columns) {
                self.activated.insert(i);
            }
        }
        let rule = "userelationship-rls";
        if !self.enabled(rule) {
            return;
        }
        let mut details = Vec::new();
        let sources = std::cell::LazyCell::new(|| security_sources(self.model, &columns));
        let propagated = self.config.rules[rule].option.as_deref() == Some("include-propagated");
        for role in &self.model.roles {
            for p in role.tables.iter().filter(|p| p.filter.is_some()) {
                if columns.iter().any(|c| c.table == p.table) {
                    details.push(format!(
                        "Role '{}' filters endpoint '{}'.",
                        role.name, p.table
                    ));
                } else if propagated && sources.contains(p.table.as_str()) {
                    let kind = if body.table == Some(&p.table) {
                        "home table"
                    } else {
                        "table"
                    };
                    details.push(format!("Role '{}' filters {kind} '{}'; an active security path reaches an endpoint.", role.name, p.table));
                }
            }
        }
        if !details.is_empty() {
            self.emit(
                rule,
                body.span(tree.trimmed_span(id)),
                &details.join(" "),
                None,
            );
        }
    }

    pub(super) fn relationships(&mut self) {
        let data_type = |endpoint: &ColumnRef| {
            self.model
                .tables
                .iter()
                .find(|t| t.name == endpoint.table)?
                .columns
                .iter()
                .find(|c| c.name == endpoint.column)?
                .data_type
                .filter(|t| *t != DataType::Variant)
        };
        for (i, r) in self.model.relationships.iter().enumerate() {
            let (Some(from), Some(to)) = (&r.from, &r.to) else {
                continue;
            };
            let span = || {
                r.source
                    .as_ref()
                    .map(file_span)
                    .unwrap_or_else(|| SourceSpan {
                        source: Source::Model {
                            table: None,
                            object: r.name.clone(),
                            property: "relationship".into(),
                        },
                        start: 0,
                        end: 0,
                    })
            };
            if !r.is_active && !self.unknown_activation && !self.activated.contains(&i) {
                self.emit("inactive-relationship", span(), "", None);
            }
            if let (Some(a), Some(b)) = (data_type(from), data_type(to))
                && a != b
            {
                self.emit(
                    "relationship-type",
                    span(),
                    &format!("{a:?} vs {b:?}."),
                    None,
                );
            }
        }
    }
}

impl Body<'_> {
    pub(super) fn number(&self, id: NodeId) -> Option<f64> {
        let tree = &self.bindings.syntax;
        let mut id = unwrap(tree, id);
        let mut sign = 1.0;
        while tree.nodes[id.index()].kind == N::PrefixUnaryExpression {
            let parts = tree.children(id);
            match tree.tokens[parts[0].token()?.index()].kind {
                K::MinusToken => sign = -sign,
                K::PlusToken => (),
                _ => return None,
            }
            id = unwrap(tree, parts[1].node()?);
        }
        if tree.nodes[id.index()].kind != N::LiteralExpression {
            return None;
        }
        let value = tree.trimmed_span(id).text(self.text).parse::<f64>().ok()?;
        value.is_finite().then_some(sign * value)
    }

    fn safe_divisor(&self, division: NodeId, id: NodeId) -> bool {
        let b = self.bindings;
        let tree = &b.syntax;
        let divisor = unwrap(tree, id);
        let mut value = divisor;
        if let Some(Target::Variable(decl)) = b.target(value)
            && let Some(init) = tree.declaration(*decl).and_then(|d| d.initializer)
        {
            value = unwrap(tree, init);
        }
        let nonzero = |n| self.number(n).is_some_and(|v| v != 0.0);
        if nonzero(value) {
            return true;
        }
        let args: Option<Vec<_>> = tree.argument_slots(value).collect();
        match (b.target(value), args.as_deref()) {
            (Some(Target::Builtin("MAX")), Some([a, b]))
                if [a, b]
                    .iter()
                    .any(|&&n| self.number(n).is_some_and(|v| v > 0.0)) =>
            {
                return true;
            }
            (Some(Target::Builtin("IF")), Some([_, a, b])) if nonzero(*a) && nonzero(*b) => {
                return true;
            }
            (Some(Target::Builtin("SWITCH")), Some([_, cases @ .., fallback]))
                if let (pairs, []) = cases.as_chunks::<2>()
                    && nonzero(*fallback)
                    && pairs.iter().all(|[_, result]| nonzero(*result)) =>
            {
                return true;
            }
            _ => (),
        }
        // A guard must protect this branch, not just appear somewhere above it.
        for branch in tree
            .ancestors(division)
            .filter(|n| tree.nodes[n.index()].kind == N::Argument)
        {
            let Some(call) = tree.ancestors(branch).nth(1) else {
                continue;
            };
            let target = b.target(call);
            if !matches!(target, Some(Target::Builtin("IF"))) {
                // Only variables retain their value across a context transition.
                if !matches!(b.target(divisor), Some(Target::Variable(_)))
                    && !matches!(target, Some(Target::Builtin(name)) if lookup(name).is_some_and(|f|
                        f.iteration() == Iteration::None && f.filter_effect() == FilterEffect::Unchanged))
                {
                    break;
                }
                continue;
            }
            let mut slots = tree.argument_slots(call);
            let Some(Some(test)) = slots.next() else {
                continue;
            };
            let test = unwrap(tree, test);
            if tree.nodes[test.index()].kind != N::BinaryExpression {
                continue;
            }
            let parts = tree.children(test);
            let op = tree.tokens[parts[1].token().unwrap().index()].kind;
            let in_true = slots.next() == Some(tree.expression(branch));
            let protected = match op {
                K::GreaterThanToken | K::LessThanToken | K::NotEqualsToken => in_true,
                K::EqualsToken => !in_true && slots.next() == Some(tree.expression(branch)),
                _ => false,
            };
            let left = unwrap(tree, parts[0].node().unwrap());
            let right = unwrap(tree, parts[2].node().unwrap());
            let same = |n| {
                tree.trimmed_span(n)
                    .text(self.text)
                    .eq_ignore_ascii_case(tree.trimmed_span(divisor).text(self.text))
                    && b.target(n) == b.target(divisor)
            };
            if protected
                && ((same(left) && self.number(right) == Some(0.0))
                    || (same(right) && self.number(left) == Some(0.0)))
            {
                return true;
            }
        }
        false
    }

    // Only a direct table and a simple same-table comparison. A measure,
    // context transition or arbitrary iterator in the predicate needs FILTER.
    fn table_filter(&self, calculation: NodeId, id: NodeId) -> Option<TextSpan> {
        let b = self.bindings;
        let tree = &b.syntax;
        let mut call = unwrap(tree, id);
        if matches!(b.target(call), Some(Target::Builtin("KEEPFILTERS"))) {
            call = unwrap(tree, tree.arguments(call).next()?);
        }
        if !matches!(b.target(call), Some(Target::Builtin("FILTER"))) {
            return None;
        }
        let mut args = tree.arguments(call);
        let input = unwrap(tree, args.next()?);
        let Target::Table(table) = b.target(input)? else {
            return None;
        };
        // Filtering an expanded table can intentionally reach a related table.
        if std::iter::once(calculation).chain(tree.descendant_nodes(calculation, false)).any(|n| {
            matches!(b.target(n), Some(Target::Table(t) | Target::Column { table: t, .. }) if t != table)
        }) {
            return None;
        }
        let predicate = unwrap(tree, args.next()?);
        if tree.nodes[predicate.index()].kind != N::BinaryExpression {
            return None;
        }
        let parts = tree.children(predicate);
        if !matches!(
            tree.tokens[parts[1].token()?.index()].kind,
            K::EqualsToken
                | K::StrictEqualsToken
                | K::NotEqualsToken
                | K::LessThanToken
                | K::GreaterThanToken
                | K::LessThanOrEqualsToken
                | K::GreaterThanOrEqualsToken
        ) {
            return None;
        }
        let mut column = false;
        for arg in [parts[0].node()?, parts[2].node()?] {
            let arg = unwrap(tree, arg);
            match b.target(arg) {
                Some(Target::Column { table: t, .. }) if t == table => column = true,
                Some(
                    Target::Variable(_)
                    | Target::Parameter(_)
                    | Target::Builtin("TRUE" | "FALSE" | "BLANK"),
                ) => (),
                _ if tree.nodes[arg.index()].kind == N::LiteralExpression => (),
                _ => return None,
            }
        }
        column.then(|| tree.trimmed_span(call))
    }
}
