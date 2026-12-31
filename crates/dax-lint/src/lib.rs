//! Offline rules for DAX conventions, independent of validity checks.
mod config;
mod edits;
mod lookupvalue;
mod pattern;
mod query;
mod rules;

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

struct Run<'a> {
    config: &'a Rules,
    model: &'a Model,
    folder: &'a Path,
    diagnostics: Vec<Diagnostic>,
    measures: HashMap<Vec<u8>, String>,
    query_measures: HashMap<(String, Vec<u8>), String>,
    activated: HashSet<usize>,
    incomplete: bool,
    unknown_activation: bool,
}

impl Rules {
    fn start<'a>(&'a self, load: &'a Load, folder: &'a Path) -> Run<'a> {
        Run {
            config: self,
            model: &load.model,
            folder,
            diagnostics: load_diagnostics(load),
            measures: HashMap::new(),
            query_measures: HashMap::new(),
            activated: HashSet::new(),
            incomplete: false,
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
        run.finish(load.has_errors())
    }

    /// `folder` is the prefix of the loader's source paths for model-relative ignores.
    pub fn lint(&self, load: &Load, input: Input<'_>, folder: &Path) -> CommandResult {
        let mut run = self.start(load, folder);
        if !load.has_errors() {
            match input {
                Input::Model => {
                    for bound in bind_model(&load.model) {
                        run.body(&Body {
                            text: bound.expression.text(),
                            bindings: &bound.bindings,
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
        run.finish(load.has_errors())
    }
}

impl Run<'_> {
    fn dax(&mut self, text: &str, kind: SourceKind, file: Option<&str>) {
        self.body(&Body {
            text,
            bindings: &bind(self.model, text, kind, None),
            kind,
            table: None,
            object: "",
            property: "",
            expression: None,
            file,
        });
    }

    fn finish(self, load_errors: bool) -> CommandResult {
        let outcome = if load_errors {
            Outcome::Refused {
                engine: None,
                reason: "Cannot lint an incomplete model.".into(),
            }
        } else if self
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            Outcome::Refused {
                engine: None,
                reason: "Lint found errors.".into(),
            }
        } else if self.incomplete {
            Outcome::Degraded {engine: None, reason: "Some DAX could not be parsed or fingerprinted. Run check for validity diagnostics.".into()}
        } else {
            Outcome::Ok { engine: None }
        };
        CommandResult {
            outcome,
            diagnostics: self.diagnostics,
            truncated: false,
            objects: None,
            coverage: None,
            tests: None,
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
        if let Source::Tmdl { path } | Source::DaxFile { path } = &span.source
            && let Ok(relative) = Path::new(path).strip_prefix(self.folder)
            && rule
                .ignore
                .iter()
                .any(|i| i.start == span.start && relative == i.file)
        {
            return;
        }
        let mut message = rule.message.clone();
        if !detail.is_empty() {
            message.push(' ');
            message.push_str(detail);
        }
        self.diagnostics.push(Diagnostic {
            code: name.into(),
            severity,
            span,
            message,
            fix,
        });
    }
}
