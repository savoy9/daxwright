//! Offline rules for DAX conventions, independent of validity checks.
mod config;
mod conventions;
mod edits;
pub mod fix;
mod lookupvalue;
mod pattern;
mod query;
mod rules;
mod stats;
mod time;

pub use config::Rules;
use dax_contract::{CommandResult, Diagnostic, Fix, Outcome, Severity, Source, SourceSpan};
use dax_core::{SourceKind, TextSpan};
use dax_model::{Expression, Load, Model};
use dax_semantics::{Bindings, Input, bind, bind_model, file_span, load_diagnostics};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

struct Body<'a> {
    text: &'a str,
    bindings: &'a Bindings,
    kind: SourceKind,
    table: Option<&'a str>,
    object: &'a str,
    property: &'a str,
    expression: Option<&'a Expression>,
    file: Option<&'a str>,
}

impl Body<'_> {
    fn span(&self, at: TextSpan) -> SourceSpan {
        if let Some(expr) = self.expression
            && let Some(source) = expr.file_span(at.start as usize..at.end() as usize)
        {
            return file_span(&source);
        }
        SourceSpan {
            source: if let Some(path) = self.file {
                Source::DaxFile { path: path.into() }
            } else if self.expression.is_some() {
                Source::Model {
                    table: self.table.map(Into::into),
                    object: self.object.into(),
                    property: self.property.into(),
                }
            } else {
                Source::Dax
            },
            start: at.start,
            end: at.end(),
        }
    }
}

enum Scope<'a> {
    Model,
    Queries(HashSet<&'a Path>),
    Inline,
}

struct Run<'a> {
    config: &'a Rules,
    model: &'a Model,
    folder: &'a Path,
    diagnostics: Vec<Diagnostic>,
    measures: HashMap<Vec<u8>, String>,
    query_measures: HashMap<(String, Vec<u8>), String>,
    query_owners: HashSet<dax_contract::Owner>,
    activated: HashSet<usize>,
    stats: stats::Stats,
    incomplete: bool,
    external_references: usize,
    unknown_activation: bool,
}

impl Rules {
    fn start<'a>(&'a self, load: &'a Load, folder: &'a Path) -> Run<'a> {
        Run {
            config: self,
            model: &load.model,
            folder,
            diagnostics: Vec::new(),
            measures: HashMap::new(),
            query_measures: HashMap::new(),
            query_owners: HashSet::new(),
            activated: HashSet::new(),
            stats: stats::Stats::new(self, &load.model),
            incomplete: false,
            external_references: 0,
            unknown_activation: false,
        }
    }

    /// Query declarations are local to a file. Only repeated definitions
    /// are compared across files, in caller-supplied order.
    pub fn lint_files(
        &self,
        load: &Load,
        files: &[(String, String)],
        folder: &Path,
    ) -> CommandResult {
        let mut run = self.start(load, folder);
        if !load.has_errors() {
            for (path, text) in files {
                run.dax(text, SourceKind::Query, Some(path));
            }
        }
        let selected = files
            .iter()
            .filter_map(|(path, _)| Path::new(path).strip_prefix(folder).ok())
            .collect();
        run.finish(load, Scope::Queries(selected))
    }

    /// `folder` is the prefix of the loader's source paths for model-relative ignores.
    pub fn lint(&self, load: &Load, input: Input<'_>, folder: &Path) -> CommandResult {
        self.lint_bodies(load, input, folder, || bind_model(&load.model))
    }

    pub fn lint_bound<'a>(
        &self,
        load: &Load,
        folder: &Path,
        bodies: &'a [dax_semantics::BoundExpression<'a, &'a Bindings>],
    ) -> CommandResult {
        self.lint_bodies(load, Input::Model, folder, || bodies.iter().cloned())
    }

    fn lint_bodies<
        'a,
        B: std::borrow::Borrow<Bindings> + 'a,
        I: Iterator<Item = dax_semantics::BoundExpression<'a, B>>,
    >(
        &self,
        load: &Load,
        input: Input<'_>,
        folder: &Path,
        bodies: impl FnOnce() -> I,
    ) -> CommandResult {
        let mut run = self.start(load, folder);
        if !load.has_errors() {
            match input {
                Input::Model => {
                    for bound in bodies() {
                        run.lint_body(&Body {
                            text: bound.expression.text(),
                            bindings: bound.bindings.borrow(),
                            kind: bound.kind,
                            table: bound.table,
                            object: bound.object,
                            property: bound.property,
                            expression: Some(bound.expression),
                            file: None,
                        });
                    }
                    run.relationships();
                }
                Input::Query(text) => run.dax(text, SourceKind::Query, None),
                Input::Expression(text) => run.dax(text, SourceKind::Expression, None),
            }
        }
        run.finish(
            load,
            if matches!(input, Input::Model) {
                Scope::Model
            } else {
                Scope::Inline
            },
        )
    }
}

impl Run<'_> {
    fn lint_body(&mut self, body: &Body<'_>) {
        let first = self.diagnostics.len();
        self.body(body);
        let external = &body.bindings.external;
        self.external_references += external.len();
        self.diagnostics.extend(
            external
                .iter()
                .map(|r| r.diagnostic(body.text, body.span(r.span))),
        );
        // Some rules only report a finding after verifying the suggestion.
        // Protect the source without suppressing those diagnostics.
        if !external.is_empty()
            || body.bindings.syntax.trivia.iter().any(|t| {
                t.kind.is_comment_trivia()
                    && t.span
                        .text(body.text)
                        .to_ascii_lowercase()
                        .contains("lint-ignore")
            })
        {
            for d in &mut self.diagnostics[first..] {
                d.fix = None;
            }
        }
    }

    fn dax(&mut self, text: &str, kind: SourceKind, file: Option<&str>) {
        let first = self.diagnostics.len();
        let bindings = bind(self.model, text, kind, None);
        self.lint_body(&Body {
            text,
            bindings: &bindings,
            kind,
            table: None,
            object: "",
            property: "",
            expression: None,
            file,
        });
        if kind == SourceKind::Query {
            self.query_owners.extend(dax_semantics::locate_query(
                &bindings.syntax,
                text,
                &mut self.diagnostics[first..],
            ));
        }
    }

    fn finish(mut self, load: &Load, scope: Scope<'_>) -> CommandResult {
        let mut diagnostics = load_diagnostics(load);
        dax_semantics::locate_model(self.model, &mut diagnostics);
        if !load.has_errors() {
            dax_semantics::locate_model(self.model, &mut self.diagnostics);
            self.stats.rank(&mut self.diagnostics);
            self.suppress(scope);
            self.diagnostics.extend(self.stats.notices());
        }
        diagnostics.extend(self.diagnostics);
        let errors = diagnostics.iter().any(|d| d.severity == Severity::Error);
        let external = (self.external_references > 0).then(|| {
            format!(
                "References to deploy-time names: {}. Definitions not checked.",
                self.external_references
            )
        });
        let reason = [
            errors.then_some("Lint found errors."),
            self.model.partial_reason(),
            external.as_deref(),
            self.incomplete.then_some("Some DAX could not be parsed or fingerprinted. Run check for validity diagnostics."),
        ].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let outcome = if load.has_errors() {
            Outcome::Refused {
                engine: None,
                reason: "Cannot lint an incomplete model.".into(),
            }
        } else if errors {
            Outcome::Refused {
                engine: None,
                reason,
            }
        } else if !reason.is_empty() {
            Outcome::Degraded {
                engine: None,
                reason,
            }
        } else {
            Outcome::Ok { engine: None }
        };
        CommandResult {
            outcome,
            diagnostics,
            truncated: false,
            objects: None,
            coverage: None,
            tests: None,
        }
    }

    fn suppress(&mut self, scope: Scope<'_>) {
        let mut matched = HashSet::new();
        self.diagnostics.retain(|d| {
            if d.code == "external-reference" {
                return true;
            }
            let (name, rule) = self.config.rules.get_key_value(&d.code).unwrap();
            let mut keep = true;
            for (i, entry) in rule.ignore.iter().enumerate() {
                if entry.matches(d, self.folder) {
                    matched.insert((name, i));
                    keep = false;
                }
            }
            keep
        });
        if self.incomplete || self.external_references > 0 {
            return;
        }
        for (name, rule) in &self.config.rules {
            if self.stats.missing.contains_key(name.as_str()) {
                continue;
            }
            for (i, entry) in rule.ignore.iter().enumerate() {
                let in_scope = match (&scope, entry) {
                    (Scope::Inline, _) => return,
                    (Scope::Model, config::Ignore::Offset { file, .. }) => file
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("tmdl")),
                    (Scope::Queries(selected), config::Ignore::Offset { file, .. }) => {
                        selected.contains(file.as_path())
                    }
                    (Scope::Model, config::Ignore::Object { object }) => {
                        !matches!(object.kind.as_str(), "query" | "variable")
                    }
                    (Scope::Queries(_), config::Ignore::Object { object }) => {
                        object.kind == "query" || self.query_owners.contains(object)
                    }
                };
                if in_scope && !matched.contains(&(name, i)) {
                    self.diagnostics.push(Diagnostic {
                        code: "unused-ignore".into(),
                        severity: Severity::Warning,
                        span: SourceSpan {
                            source: Source::LintConfig,
                            start: 0,
                            end: 0,
                        },
                        location: None,
                        message: format!(
                            "rules.{name}.ignore[{i}] matched no findings: {}.",
                            entry.description()
                        ),
                        fix: None,
                    });
                }
            }
        }
    }

    fn enabled(&self, name: &str) -> bool {
        self.config.rules[name].severity.is_some()
    }

    fn emit(&mut self, name: &str, span: SourceSpan, detail: &str, fix: Option<Fix>) {
        let rule = &self.config.rules[name];
        let Some(severity) = rule.severity else {
            return;
        };
        let mut message = rule.message.clone();
        if !detail.is_empty() {
            message.push(' ');
            message.push_str(detail);
        }
        self.diagnostics.push(Diagnostic {
            code: name.into(),
            severity,
            span,
            location: None,
            message,
            fix,
        });
    }
}
