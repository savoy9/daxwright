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
            diagnostics: Vec::new(),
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
        run.finish(load, true)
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
        run.finish(load, matches!(input, Input::Model))
    }
}

impl Run<'_> {
    fn dax(&mut self, text: &str, kind: SourceKind, file: Option<&str>) {
        let first = self.diagnostics.len();
        let bindings = bind(self.model, text, kind, None);
        self.body(&Body {
            text,
            bindings: &bindings,
            kind,
            table: None,
            object: "",
            property: "",
            expression: None,
            file,
        });
        if file.is_some() {
            dax_semantics::locate_query(&bindings.syntax, text, &mut self.diagnostics[first..]);
        }
    }

    fn finish(mut self, load: &Load, files: bool) -> CommandResult {
        let mut diagnostics = load_diagnostics(load);
        dax_semantics::locate_model(self.model, &mut diagnostics);
        if files && !load.has_errors() {
            dax_semantics::locate_model(self.model, &mut self.diagnostics);
            self.suppress();
        }
        diagnostics.extend(self.diagnostics);
        let outcome = if load.has_errors() {
            Outcome::Refused {
                engine: None,
                reason: "Cannot lint an incomplete model.".into(),
            }
        } else if diagnostics.iter().any(|d| d.severity == Severity::Error) {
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
            diagnostics,
            truncated: false,
            objects: None,
            coverage: None,
            tests: None,
        }
    }

    fn suppress(&mut self) {
        let mut matched = HashSet::new();
        self.diagnostics.retain(|d| {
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
        if self.incomplete {
            return;
        }
        for (name, rule) in &self.config.rules {
            for (i, entry) in rule.ignore.iter().enumerate() {
                if !matched.contains(&(name, i)) {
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
