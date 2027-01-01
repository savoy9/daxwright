//! Reverse references for a single model version. Keep the two graphs separate:
//! joining their edges can invent a path that never existed in either version.

use crate::{
    Bindings, External, Iteration, Target, bind_model, bind_query, file_span, lookup,
    model_lookup::member,
};
use dax_contract::impact::{
    Analysis, Dependent, Evidence, Gap, Object, Reference, SuggestedTest, TestReference,
};
use dax_contract::{Source, SourceSpan};
use dax_core::{NodeKind, TextSpan};
use dax_model::{CrossFiltering, Expression, Model};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod changes;
pub use changes::changes;
mod outputs;
pub use outputs::{QueryShape, compare_outputs};
mod storage;
pub use storage::{growth, sizes};

fn object(kind: &str, table: Option<&str>, name: &str) -> Object {
    Object {
        kind: kind.into(),
        table: table.map(Into::into),
        name: name.into(),
    }
}

fn table(name: &str) -> Object {
    object("table", None, name)
}

/// Accept DAX member references and exact names, never substring matches.
pub fn select(model: &Model, selector: &str) -> Result<Object, String> {
    let (kind, text) = match selector.split_once(':') {
        Some((kind @ ("column" | "measure" | "table" | "function" | "relationship"), text)) => {
            (Some(kind), text)
        }
        _ => (None, selector),
    };
    let reference = member(text);
    let needle = text.to_lowercase();
    let mut matches = Vec::new();
    let mut consider = |candidate: Object| {
        if kind.is_some_and(|k| k != candidate.kind) {
            return;
        }
        let found = match &reference {
            Some((home, name)) => {
                candidate
                    .table
                    .as_ref()
                    .is_some_and(|t| home.as_ref().is_none_or(|h| *h == t.to_lowercase()))
                    && *name == candidate.name.to_lowercase()
            }
            None => needle == candidate.name.to_lowercase(),
        };
        if found {
            matches.push(candidate);
        }
    };
    for t in &model.tables {
        consider(table(&t.name));
        for c in &t.columns {
            consider(object("column", Some(&t.name), &c.name));
        }
        for m in &t.measures {
            consider(object("measure", Some(&t.name), &m.name));
        }
    }
    for f in &model.functions {
        consider(object("function", None, &f.name));
    }
    for r in &model.relationships {
        consider(object("relationship", None, &r.name));
    }
    if matches.is_empty() {
        if kind.is_none_or(|k| k == "table")
            && reference.is_none()
            && crate::external::matches(&model.external.tables, text)
        {
            matches.push(object("externalTable", None, text));
        }
        let spelling = crate::model_lookup::member_spelling(text);
        let name = spelling.as_ref().map_or(text, |(_, name)| name);
        if kind.is_none_or(|k| k == "measure")
            && reference.as_ref().is_none_or(|(home, _)| home.is_none())
            && crate::external::matches(&model.external.measures, name)
        {
            matches.push(object("externalMeasure", None, name));
        }
    }
    match matches.len() {
        1 => Ok(matches.pop().unwrap()),
        0 => Err(format!("No model object matches {selector}.")),
        _ => Err(format!(
            "Ambiguous object {selector}. Qualify the table or use a kind: prefix."
        )),
    }
}

struct Site {
    owner: Object,
    property: String,
    span: SourceSpan,
    via: Evidence,
    reads_rows: bool,
}

struct Body<'a> {
    owner: Object,
    property: &'a str,
    expression: Option<&'a Expression>,
}

impl Body<'_> {
    fn span(&self, at: TextSpan) -> SourceSpan {
        if let Some(expression) = self.expression
            && let Some(source) = expression.file_span(at.start as usize..at.end() as usize)
        {
            return file_span(&source);
        }
        SourceSpan {
            source: if self.expression.is_none() {
                Source::DaxFile {
                    path: self.owner.name.clone(),
                }
            } else {
                Source::Model {
                    table: self.owner.table.clone(),
                    object: self.owner.name.clone(),
                    property: self.property.into(),
                }
            },
            start: at.start,
            end: at.end(),
        }
    }

    fn gap(&self, at: TextSpan, reason: &str) -> Gap {
        Gap {
            object: self.owner.clone(),
            property: self.property.into(),
            span: self.span(at),
            reason: reason.into(),
        }
    }

    fn site(&self, at: TextSpan, via: Evidence) -> Site {
        Site {
            owner: self.owner.clone(),
            property: self.property.into(),
            span: self.span(at),
            via,
            reads_rows: true,
        }
    }

    fn qualifier(&self, at: TextSpan) -> Site {
        Site {
            reads_rows: false,
            ..self.site(at, Evidence::Binding)
        }
    }
}

pub struct ReferenceIndex<'a> {
    model: &'a Model,
    uses: BTreeMap<Object, Vec<Site>>,
    gaps: Vec<Gap>,
    external_references: usize,
    expression_gaps: Vec<std::ops::Range<usize>>,
    tests: BTreeMap<Object, SuggestedTest>,
}

impl<'a> ReferenceIndex<'a> {
    pub fn new(model: &'a Model) -> Self {
        Self::from_bodies(model, bind_model(model))
    }

    pub fn from_bodies<B: std::borrow::Borrow<Bindings> + 'a>(
        model: &'a Model,
        bodies: impl IntoIterator<Item = crate::BoundExpression<'a, B>>,
    ) -> Self {
        let mut index = Self {
            model,
            uses: BTreeMap::new(),
            gaps: Vec::new(),
            external_references: 0,
            expression_gaps: Vec::new(),
            tests: BTreeMap::new(),
        };
        for b in bodies {
            let kind = b.property.split_once('.').unwrap().0;
            let owner = match kind {
                "table" | "partition" | "calculationGroup" => table(b.table.unwrap()),
                _ => object(kind, b.table, b.object),
            };
            let body = Body {
                owner,
                property: b.property,
                expression: Some(b.expression),
            };
            index.bind(body, b.expression.text(), b.bindings.borrow());
        }
        for r in &model.relationships {
            let owner = object("relationship", None, &r.name);
            for (endpoint, source, property) in [
                (&r.from, &r.from_source, "relationship.fromColumn"),
                (&r.to, &r.to_source, "relationship.toColumn"),
            ] {
                let Some(column) = endpoint else {
                    if let Some(source) = source.as_ref().or(r.source.as_ref()) {
                        index.gaps.push(Gap {
                            object: owner.clone(),
                            property: property.into(),
                            span: file_span(source),
                            reason: "Missing or unresolved relationship endpoint.".into(),
                        });
                    }
                    continue;
                };
                let span = source
                    .as_ref()
                    .map(file_span)
                    .unwrap_or_else(|| SourceSpan {
                        source: Source::Model {
                            table: None,
                            object: r.name.clone(),
                            property: property.into(),
                        },
                        start: 0,
                        end: 0,
                    });
                for target in [
                    table(&column.table),
                    object("column", Some(&column.table), &column.column),
                ] {
                    index.uses.entry(target).or_default().push(Site {
                        owner: owner.clone(),
                        property: property.into(),
                        span: span.clone(),
                        via: Evidence::Endpoint,
                        reads_rows: false,
                    });
                }
            }
        }
        index
    }

    pub fn add_query(&mut self, path: &str, text: &str) -> Bindings {
        self.add_statement(object("query", None, path), text)
    }

    pub fn has_gaps(&self) -> bool {
        !self.gaps.is_empty()
    }

    /// Direct occurrences only, without transitive or possible filter paths.
    pub fn occurrences(&self) -> impl Iterator<Item = (&Object, &SourceSpan, Evidence)> {
        self.uses.iter().flat_map(|(target, sites)| {
            sites
                .iter()
                .filter(|s| s.via != Evidence::PossibleFilter)
                .map(move |s| (target, &s.span, s.via))
        })
    }

    /// Follow bound reads forward from each query. A measure's home table
    /// qualifier does not read its rows. Unlike impact, don't speculate about
    /// possible filter paths or changes to relationship definitions.
    pub fn query_reads(&self) -> BTreeMap<&str, BTreeSet<Object>> {
        let mut reads = BTreeMap::<_, Vec<_>>::new();
        for (target, sites) in &self.uses {
            for site in sites.iter().filter(|s| s.reads_rows) {
                reads
                    .entry(&site.owner)
                    .or_default()
                    .push((target, site.via));
            }
        }
        let mut queries = BTreeMap::new();
        for &query in reads.keys().filter(|o| o.kind == "query") {
            let mut found = BTreeSet::new();
            let mut pending = vec![query.clone()];
            while let Some(owner) = pending.pop() {
                if owner.kind == "calendar"
                    && let Some(home) = &owner.table
                {
                    let key = dax_model::facts::path(&["calendar", home, &owner.name]);
                    let groups = self
                        .model
                        .preview
                        .as_ref()
                        .and_then(|p| p.calendar_groups.get(&key));
                    let columns = groups
                        .into_iter()
                        .flatten()
                        .flat_map(|g| std::iter::once(&g.primary).chain(&g.associated));
                    for target in std::iter::once(table(home))
                        .chain(columns.map(|c| object("column", Some(home), c)))
                    {
                        if found.insert(target.clone()) {
                            pending.push(target);
                        }
                    }
                }
                for &(target, via) in reads.get(&owner).into_iter().flatten() {
                    if found.insert(target.clone()) {
                        pending.push(target.clone());
                    }
                    if via == Evidence::WholeTable
                        && let Some(t) = self.model.tables.iter().find(|t| t.name == target.name)
                    {
                        for c in &t.columns {
                            let column = object("column", Some(&t.name), &c.name);
                            if found.insert(column.clone()) {
                                pending.push(column);
                            }
                        }
                    }
                }
            }
            queries.insert(query.name.as_str(), found);
        }
        queries
    }

    /// Suite queries can be generated from a measure and filters. Their byte
    /// offsets are not locations in the suite file.
    pub fn add_test(
        &mut self,
        suite: &str,
        id: &str,
        query: Result<&str, String>,
        changed_file: Option<String>,
        input_error: Option<String>,
    ) {
        let key = object("test", Some(suite), id);
        let not_analysed = match query {
            Ok(text) => {
                let start = self.gaps.len();
                self.add_statement(key.clone(), text);
                self.gaps.drain(start..).next().map(|g| g.reason)
            }
            Err(reason) => Some(reason),
        };
        // An answer query and its performance baseline share one suggestion.
        let test = self.tests.entry(key).or_insert_with(|| SuggestedTest {
            suite: suite.into(),
            id: id.into(),
            direct: false,
            references: Vec::new(),
            not_analysed: None,
            changed_file: None,
        });
        if let Some(reason) = not_analysed.or(input_error) {
            match &mut test.not_analysed {
                Some(previous) => previous.push_str(&format!("; {reason}")),
                None => test.not_analysed = Some(reason),
            }
        }
        if changed_file.is_some() {
            test.changed_file = changed_file;
        }
    }

    fn add_statement(&mut self, owner: Object, text: &str) -> Bindings {
        let body = Body {
            owner,
            property: "query",
            expression: None,
        };
        let bindings = bind_query(self.model, text);
        self.bind(body, text, &bindings);
        bindings
    }

    /// One group per incomplete model expression or app query. A single body
    /// can have several diagnostics, and partitions can share an owner and property.
    pub fn expression_gaps(&self) -> impl Iterator<Item = &[Gap]> {
        self.expression_gaps.iter().map(|r| &self.gaps[r.clone()])
    }

    fn bind(&mut self, body: Body<'_>, text: &str, bindings: &Bindings) {
        let start = self.gaps.len();
        let test = body.owner.kind == "test";
        self.index_body(body, text, bindings);
        if !test && self.gaps.len() > start {
            self.expression_gaps.push(start..self.gaps.len());
        }
    }

    fn index_body(&mut self, body: Body<'_>, text: &str, bindings: &Bindings) {
        let tree = &bindings.syntax;
        if let Some(d) = tree.diagnostics.first() {
            self.gaps.push(body.gap(d.span, d.code.default_message()));
            return;
        }
        self.external_references += bindings.external.len();
        for r in &bindings.external {
            let (kind, name) = match &r.target {
                External::Table(name) => ("externalTable", name),
                External::Measure(name) => ("externalMeasure", name),
            };
            self.uses
                .entry(object(kind, None, &name.to_lowercase()))
                .or_default()
                .push(body.site(r.span, Evidence::External));
            self.gaps.push(body.gap(r.span, &r.message(text)));
        }
        for d in &bindings.diagnostics {
            self.gaps.push(body.gap(
                TextSpan {
                    start: d.span.start as u32,
                    length: d.span.len() as u32,
                },
                &d.message,
            ));
        }
        if body.expression.is_none()
            && bindings.diagnostics.is_empty()
            && let Some(d) = crate::check::query_error(self.model, bindings, text)
        {
            self.gaps.push(body.gap(
                TextSpan {
                    start: d.span.start,
                    length: d.span.end - d.span.start,
                },
                &d.message,
            ));
        }
        // DEFINE MEASURE/COLUMN names are declarations, not references.
        // Their qualifier still binds to an existing table.
        if body.expression.is_none()
            && let Some(root) = tree.root()
        {
            for id in tree.descendant_nodes(root, false) {
                if matches!(
                    tree.nodes[id.index()].kind,
                    NodeKind::MeasureDefinition | NodeKind::ColumnDefinition
                ) && let Some(name) = tree.declaration(id).and_then(|d| d.name.node())
                    && let Some((q, _)) = tree.qualified_name(name)
                    && let Some(Target::Table(home)) = bindings.target(q)
                {
                    self.uses
                        .entry(table(home))
                        .or_default()
                        .push(body.qualifier(tree.trimmed_span(q)));
                }
            }
        }
        for r in tree.references(text) {
            let at = tree.trimmed_span(r.node);
            let target = match bindings.target(r.node) {
                Some(
                    Target::QueryMeasure(_)
                    | Target::QueryColumn(_)
                    | Target::External(External::Measure(_)),
                ) => {
                    if let Some((q, _)) = tree.qualified_name(r.node)
                        && let Some(Target::Table(home)) = bindings.target(q)
                    {
                        self.uses
                            .entry(table(home))
                            .or_default()
                            .push(body.qualifier(tree.trimmed_span(q)));
                    }
                    continue;
                }
                Some(Target::Column { table: home, name }) => {
                    let qualifier = tree
                        .qualified_name(r.node)
                        .map_or(at, |(q, _)| tree.trimmed_span(q));
                    self.uses
                        .entry(table(home))
                        .or_default()
                        .push(body.site(qualifier, Evidence::Binding));
                    object("column", Some(home), name)
                }
                Some(
                    Target::Measure(m)
                    | Target::KpiGoal(m)
                    | Target::KpiStatus(m)
                    | Target::KpiTrend(m),
                ) => {
                    if let Some((q, _)) = tree.qualified_name(r.node) {
                        self.uses
                            .entry(table(&m.table))
                            .or_default()
                            .push(body.qualifier(tree.trimmed_span(q)));
                    }
                    object("measure", Some(&m.table), &m.name)
                }
                Some(Target::Table(name)) => {
                    let consumer = tree
                        .ancestors(r.node)
                        .find(|p| tree.nodes[p.index()].kind == NodeKind::CallExpression)
                        .and_then(|p| bindings.target(p));
                    let via = match consumer {
                        Some(Target::Builtin(
                            "SELECTCOLUMNS" | "SUMMARIZE" | "GROUPBY" | "COUNTROWS" | "ISEMPTY",
                        )) => Evidence::Binding,
                        _ => Evidence::WholeTable,
                    };
                    self.uses
                        .entry(table(name))
                        .or_default()
                        .push(body.site(at, via));
                    continue;
                }
                Some(Target::Builtin("RELATED")) => {
                    let call = tree.nodes[r.node.index()].parent.unwrap();
                    let span = tree.trimmed_span(call);
                    let Some(Target::Column { table, .. }) = tree
                        .arguments(call)
                        .next()
                        .and_then(|arg| bindings.target(arg))
                    else {
                        self.gaps
                            .push(body.gap(span, "Cannot identify the RELATED column."));
                        continue;
                    };
                    // A calculated column or role supplies the row unless an
                    // enclosing call introduces another one.
                    let home = body.owner.table.as_deref().filter(|_| {
                        matches!(body.owner.kind.as_str(), "column" | "role")
                            && tree.ancestors(call).all(|p| {
                                tree.nodes[p.index()].kind != NodeKind::CallExpression
                                    || matches!(bindings.target(p), Some(Target::Builtin(name))
                                        if lookup(name).is_some_and(|f| f.iteration() == Iteration::None))
                            })
                    });
                    let candidates: Vec<_> = self
                        .model
                        .relationships
                        .iter()
                        .filter(|rel| {
                            rel.is_active
                                && rel.to.as_ref().is_some_and(|c| c.table == *table)
                                && home
                                    .is_none_or(|t| rel.from.as_ref().is_some_and(|c| c.table == t))
                        })
                        .collect();
                    let via = if home.is_some() && candidates.len() == 1 {
                        Evidence::Binding
                    } else {
                        self.gaps
                            .push(body.gap(span, "Cannot establish a unique direct RELATED path."));
                        Evidence::PossibleFilter
                    };
                    for rel in candidates {
                        self.uses
                            .entry(object("relationship", None, &rel.name))
                            .or_default()
                            .push(body.site(span, via));
                    }
                    continue;
                }
                Some(Target::Calendar { table, name }) => object("calendar", Some(table), name),
                Some(Target::Function(name)) => object("function", None, name),
                Some(Target::Builtin("USERELATIONSHIP" | "CROSSFILTER")) => {
                    let call = tree.nodes[r.node.index()].parent.unwrap();
                    let columns = bindings.relationship_columns(call);
                    let mut found = self
                        .model
                        .relationships
                        .iter()
                        .filter(|rel| columns.as_ref().is_some_and(|c| rel.connects(c)));
                    let span = tree.trimmed_span(call);
                    if let (Some(rel), None) = (found.next(), found.next()) {
                        self.uses
                            .entry(object("relationship", None, &rel.name))
                            .or_default()
                            .push(body.site(span, Evidence::Binding));
                    } else {
                        self.gaps
                            .push(body.gap(span, "No unique relationship for these endpoints."));
                    }
                    continue;
                }
                Some(Target::QueryParameter(_)) if body.expression.is_none() => continue,
                None
                | Some(
                    Target::Unknown
                    | Target::Ambiguous
                    | Target::Unresolved
                    | Target::QueryParameter(_),
                ) => {
                    if !bindings.diagnostics.iter().any(|d| {
                        d.span.start >= at.start as usize && d.span.end <= at.end() as usize
                    }) {
                        self.gaps
                            .push(body.gap(at, &format!("Cannot bind {} uniquely.", r.name)));
                    }
                    continue;
                }
                _ => continue,
            };
            self.uses
                .entry(target)
                .or_default()
                .push(body.site(at, Evidence::Binding));
        }
    }

    // Changes supply one set of roots for both versions. A missing definition
    // may still have callers under a deploy-time name on this side.
    fn local_root(&self, root: &Object) -> Object {
        let kind = match root.kind.as_str() {
            "table" if crate::external::matches(&self.model.external.tables, &root.name) => "table",
            "measure" if crate::external::matches(&self.model.external.measures, &root.name) => {
                "measure"
            }
            "externalMeasure" => "measure",
            "externalTable" => "table",
            _ => return root.clone(),
        };
        select(self.model, &format!("{kind}:{}", root.name)).unwrap_or_else(|_| root.clone())
    }

    /// Retain all occurrences, including alternate paths. Visit each target at
    /// most once, even with cycles or multiple changed roots.
    pub fn dependents(&self, roots: &[Object]) -> Analysis {
        let roots: Vec<_> = roots.iter().map(|root| self.local_root(root)).collect();
        let mut found = self.trace(&roots);
        let mut suggested_tests = Vec::new();
        if !self.tests.is_empty() {
            // A case can bind cleanly but reach a model body we couldn't read.
            let unknown = self.trace(
                &self
                    .gaps
                    .iter()
                    .filter(|g| g.object.kind != "query")
                    .map(|g| g.object.clone())
                    .collect::<Vec<_>>(),
            );
            for (key, test) in &self.tests {
                let mut test = test.clone();
                if let Some(d) = found.remove(key) {
                    test.direct = d.direct;
                    for r in d.references {
                        let reference = TestReference {
                            target: r.target,
                            via: r.via,
                        };
                        if !test.references.contains(&reference) {
                            test.references.push(reference);
                        }
                    }
                }
                if test.not_analysed.is_none() && unknown.contains_key(key) {
                    test.not_analysed =
                        Some("Depends on an incompletely analysed model expression.".into());
                }
                if test.not_analysed.is_some()
                    || test.changed_file.is_some()
                    || !test.references.is_empty()
                {
                    suggested_tests.push(test);
                }
            }
        }
        let dependents: Vec<_> = found.into_values().collect();
        let sizes = self
            .model
            .vpax
            .as_ref()
            .map(|export| sizes(self.model, export, &roots, &dependents));
        Analysis {
            dependents,
            external_references: self.external_references,
            not_analysed: self.gaps.clone(),
            suggested_tests,
            sizes,
        }
    }

    fn trace(&self, roots: &[Object]) -> BTreeMap<Object, Dependent> {
        let mut pending = VecDeque::from(roots.to_vec());
        let roots: BTreeSet<_> = roots.iter().collect();
        let mut visited = BTreeSet::new();
        let mut found = BTreeMap::new();
        while let Some(target) = pending.pop_front() {
            if !visited.insert(target.clone()) {
                continue;
            }
            let direct = roots.contains(&target);
            let mut record = |site: &Site, via| {
                if roots.contains(&site.owner) || site.owner == target {
                    return;
                }
                let dependent = found.entry(site.owner.clone()).or_insert_with(|| {
                    pending.push_back(site.owner.clone());
                    Dependent {
                        object: site.owner.clone(),
                        direct: false,
                        references: Vec::new(),
                    }
                });
                dependent.direct |= direct && via != Evidence::PossibleFilter;
                dependent.references.push(Reference {
                    target: target.clone(),
                    property: site.property.clone(),
                    span: site.span.clone(),
                    via,
                });
            };
            let key = if matches!(target.kind.as_str(), "externalTable" | "externalMeasure") {
                &object(&target.kind, None, &target.name.to_lowercase())
            } else {
                &target
            };
            for site in self.uses.get(key).into_iter().flatten() {
                record(site, site.via);
            }
            if target.kind == "column"
                && let Some(home) = &target.table
            {
                for site in self.uses.get(&table(home)).into_iter().flatten() {
                    if site.via == Evidence::WholeTable {
                        record(site, Evidence::WholeTable);
                    }
                }
            }
            // A group's selection expressions can apply without a reference
            // to the group, even when its table is disconnected.
            if target.kind == "table"
                && self
                    .model
                    .tables
                    .iter()
                    .any(|t| t.name == target.name && t.calculation_group.is_some())
            {
                for (key, sites) in &self.uses {
                    if key.kind == "measure" {
                        for site in sites {
                            record(site, Evidence::PossibleFilter);
                        }
                    }
                }
            }
            for affected in filter_tables(self.model, &target) {
                for site in self.uses.get(&table(affected)).into_iter().flatten() {
                    if site.reads_rows {
                        record(site, Evidence::PossibleFilter);
                    }
                }
            }
        }
        found
    }
}

/// Active relationships can change reads downstream even without a reference
/// to either key. These tables are possible filter effects, not bindings.
pub fn filter_tables<'a>(model: &'a Model, target: &'a Object) -> BTreeSet<&'a str> {
    let mut affected = BTreeSet::new();
    match target.kind.as_str() {
        "role" | "calculationItem" => affected.extend(target.table.as_deref()),
        "relationship" => (),
        _ => return affected,
    }
    loop {
        let count = affected.len();
        for r in model.relationships.iter().filter(|r| r.is_active) {
            let (Some(from), Some(to)) = (&r.from, &r.to) else {
                continue;
            };
            let selected = target.kind == "relationship" && r.name == target.name;
            if selected || affected.contains(to.table.as_str()) {
                affected.insert(&from.table);
            }
            if r.cross_filtering != CrossFiltering::OneDirection
                && (selected || affected.contains(from.table.as_str()))
            {
                affected.insert(&to.table);
            }
        }
        if affected.len() == count {
            return affected;
        }
    }
}
