//! One offline workspace per stdio connection. Process changes and requests
//! in order, so a request never observes a half-updated set of buffers.
mod navigation;
mod text;
mod workspace;

use dax_contract::{Severity, SourceSpan};
use dax_semantics::BindingCache;
use lsp_server::{Message, Notification, Request, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    process::ExitCode,
};
use text::{Encoding, Position, Text, path};
use workspace::{Analysis, Open, Workspace};

struct Buffer {
    uri: String,
    version: i64,
    text: String,
}

struct Server {
    workspace: Workspace,
    encoding: Encoding,
    open: Open,
    cache: BindingCache,
    analysis: Analysis,
}

#[derive(Deserialize)]
struct Range {
    start: Position,
    end: Position,
}

#[derive(Deserialize)]
struct Change {
    range: Option<Range>,
    text: String,
}

fn notify(method: &str, params: Value) -> Message {
    Notification::new(method.into(), params).into()
}

fn warn(message: &str) -> Message {
    notify("window/showMessage", json!({"type":2,"message":message}))
}

fn uri(params: &Value) -> Result<&str, String> {
    params["textDocument"]["uri"]
        .as_str()
        .ok_or_else(|| "Expected a document URI.".into())
}

impl Server {
    fn initialize(&mut self, params: &Value) -> Value {
        let encoding = params
            .pointer("/capabilities/general/positionEncodings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|s| matches!(*s, "utf-8" | "utf-16"))
            .unwrap_or("utf-16");
        if encoding == "utf-8" {
            self.encoding = Encoding::Utf8;
        }
        json!({
            "serverInfo":{"name":"daxwright","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{
                "positionEncoding":encoding,
                "textDocumentSync":{"openClose":true,"change":2,"save":true},
                "definitionProvider":true,"referencesProvider":true,"hoverProvider":true
            }
        })
    }

    fn update(&mut self, n: Notification) -> Result<Vec<Message>, String> {
        let mut messages = Vec::new();
        let params = n.params;
        let doc = &params["textDocument"];
        match n.method.as_str() {
            "textDocument/didOpen" | "textDocument/didChange" => {
                let uri = uri(&params)?;
                let file = path(uri)?;
                let version = doc["version"]
                    .as_i64()
                    .ok_or("Expected a document version.")?;
                let text = if n.method == "textDocument/didOpen" {
                    doc["text"]
                        .as_str()
                        .ok_or("Expected document text.")?
                        .to_owned()
                } else {
                    let old = self.open.get(&file).ok_or("Document is not open.")?;
                    if version <= old.version {
                        return Err("Ignored out-of-order document change.".into());
                    }
                    let changes: Vec<Change> =
                        serde_json::from_value(params["contentChanges"].clone())
                            .map_err(|e| e.to_string())?;
                    let mut value = old.text.clone();
                    for change in changes {
                        if let Some(range) = change.range {
                            let text = Text::new(value);
                            let offset = |p| {
                                text.offset(p, self.encoding)
                                    .ok_or("Invalid edit position.")
                            };
                            let (start, end) = (offset(range.start)?, offset(range.end)?);
                            if end < start {
                                return Err("Invalid edit range.".into());
                            }
                            value = text.value;
                            value.replace_range(start..end, &change.text);
                        } else {
                            value = change.text;
                        }
                    }
                    value
                };
                self.open.insert(
                    file,
                    Buffer {
                        uri: uri.into(),
                        version,
                        text,
                    },
                );
            }
            "textDocument/didClose" => {
                let uri = uri(&params)?;
                self.open.remove(&path(uri)?);
                messages.push(notify(
                    "textDocument/publishDiagnostics",
                    json!({"uri":uri,"diagnostics":[]}),
                ));
            }
            "textDocument/didSave" | "workspace/didChangeWatchedFiles" => (),
            _ => return Ok(messages),
        }
        self.analysis = if self.open.is_empty() {
            Analysis::default()
        } else {
            self.workspace
                .analyze(&self.open, &mut self.cache)
                .unwrap_or_else(|reason| Analysis {
                    warning: Some(reason),
                    ..Default::default()
                })
        };
        for (file, buffer) in &self.open {
            let mut diagnostics = Vec::new();
            if let Some(message) = &self.analysis.warning {
                diagnostics.push(
                    json!({"range":{"start":Position::default(),"end":Position::default()},
                    "source":"daxwright","severity":2,"code":"workspace","message":message}),
                );
            }
            for d in &self.analysis.diagnostics {
                if navigation::file(&d.span).is_some_and(|p| Path::new(p) == file)
                    && let Some(range) = self.range(&d.span)
                {
                    let severity = match d.severity {
                        Severity::Error => 1,
                        Severity::Warning => 2,
                        Severity::Info => 3,
                    };
                    diagnostics.push(json!({"range":range, "source":"daxwright","severity":severity,"code":d.code,"message":d.message}));
                }
            }
            messages.push(notify(
                "textDocument/publishDiagnostics",
                json!({
                    "uri":buffer.uri,"version":buffer.version,"diagnostics":diagnostics
                }),
            ));
        }
        Ok(messages)
    }

    fn range(&self, span: &SourceSpan) -> Option<Value> {
        let text = self
            .analysis
            .files
            .get(Path::new(navigation::file(span)?))?;
        Some(
            json!({"start":text.position(span.start,self.encoding), "end":text.position(span.end,self.encoding)}),
        )
    }

    fn location(&self, span: &SourceSpan) -> Option<Value> {
        let file = navigation::file(span)?;
        let uri = self
            .open
            .get(Path::new(file))
            .map_or_else(|| crate::findings::uri(file), |b| b.uri.clone());
        Some(json!({"uri":uri,"range":self.range(span)?}))
    }

    fn navigate(&self, request: &Request, messages: &mut Vec<Message>) -> Result<Value, String> {
        let params = &request.params;
        let file = path(uri(params)?)?;
        let position: Position =
            serde_json::from_value(params["position"].clone()).map_err(|e| e.to_string())?;
        let Some(text) = self.analysis.files.get(&file) else {
            return Ok(Value::Null);
        };
        let byte = text
            .offset(position, self.encoding)
            .ok_or("Invalid cursor position.")?;
        let Some((nav, symbol)) = self
            .analysis
            .navigation
            .iter()
            .find_map(|nav| nav.at(&file, byte).map(|s| (nav, s)))
        else {
            return Ok(Value::Null);
        };
        let definition = symbol.definition.as_ref().and_then(|s| self.location(s));
        Ok(match request.method.as_str() {
            "textDocument/definition" => definition.unwrap_or(Value::Null),
            "textDocument/hover" => symbol.hover.as_ref().map_or(
                Value::Null,
                |value| json!({"contents":{"kind":"plaintext","value":value}}),
            ),
            _ => {
                let mut locations: Vec<_> = symbol
                    .references
                    .iter()
                    .filter_map(|s| self.location(s))
                    .collect();
                if nav.partial || locations.len() != symbol.references.len() {
                    messages.push(warn("References may be partial: some DAX could not be bound, a template represents multiple uses, or only saved names are available."));
                }
                if params["context"]["includeDeclaration"] == true {
                    locations.extend(definition);
                }
                locations.sort_by_cached_key(|l| {
                    (
                        l["uri"].to_string(),
                        l["range"]["start"]["line"].as_u64(),
                        l["range"]["start"]["character"].as_u64(),
                    )
                });
                locations.dedup();
                Value::Array(locations)
            }
        })
    }
}

pub fn serve(args: &[String]) -> Result<ExitCode, String> {
    let mut server = Server {
        workspace: Workspace::new(args)?,
        encoding: Encoding::default(),
        open: Open::new(),
        cache: BindingCache::default(),
        analysis: Analysis::default(),
    };
    let (mut initialized, mut shutdown) = (false, false);
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(message) = Message::read(&mut input).map_err(|e| e.to_string())? {
        let mut messages = Vec::new();
        match message {
            Message::Request(r) => {
                let id = r.id.clone();
                let response = match r.method.as_str() {
                    "initialize" if !initialized => {
                        initialized = true;
                        Response::new_ok(id, server.initialize(&r.params))
                    }
                    _ if !initialized => Response::new_err(id, -32002, "Not initialized.".into()),
                    _ if shutdown || r.method == "initialize" => {
                        Response::new_err(id, -32600, "Invalid request.".into())
                    }
                    "shutdown" => {
                        shutdown = true;
                        Response::new_ok(id, Value::Null)
                    }
                    "textDocument/hover"
                    | "textDocument/definition"
                    | "textDocument/references" => match server.navigate(&r, &mut messages) {
                        Ok(value) => Response::new_ok(id, value),
                        Err(e) => Response::new_err(id, -32602, e),
                    },
                    _ => Response::new_err(id, -32601, "Method not supported.".into()),
                };
                messages.push(response.into());
            }
            Message::Notification(n) if n.method == "exit" => {
                return Ok(if shutdown {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            }
            Message::Notification(n) if initialized && !shutdown => {
                messages = server.update(n).unwrap_or_else(|e| vec![warn(&e)]);
            }
            _ => (),
        }
        for message in messages {
            message.write(&mut output).map_err(|e| e.to_string())?;
        }
        output.flush().map_err(|e| e.to_string())?;
    }
    Ok(ExitCode::SUCCESS)
}
