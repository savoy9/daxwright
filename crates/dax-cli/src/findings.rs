use dax_contract::{CommandResult, Diagnostic, Outcome, Severity, Source};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fmt::Write, path::Path};

pub enum Format {
    Json,
    Summary,
    Sarif,
    Azure,
}

impl Format {
    pub fn take(args: &mut Vec<String>) -> Result<Self, String> {
        if !matches!(args.first().map(String::as_str), Some("check" | "lint")) {
            return Ok(Self::Json);
        }
        let mut format = None;
        let mut settings = false;
        let mut fix = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--expression" | "--query" => i += 2, // DAX itself can start with "--".
                "--format" => {
                    if format.is_some() {
                        return Err("Specify --format only once.".into());
                    }
                    format = Some(match args.get(i + 1).map(String::as_str) {
                        Some("json") => Self::Json,
                        Some("summary") => Self::Summary,
                        Some("sarif") => Self::Sarif,
                        Some("azure") => Self::Azure,
                        _ => return Err("Expected --format json, summary, sarif or azure.".into()),
                    });
                    args.drain(i..i + 2);
                }
                flag => {
                    settings |= matches!(flag, "--rule" | "--init");
                    fix |= flag == "--fix";
                    i += 1;
                }
            }
        }
        if fix && !matches!(format, None | Some(Self::Json)) {
            return Err("--fix reports edits in JSON only.".into());
        }
        if settings && !fix && format.is_some() {
            return Err("--format is for findings, not --rule or --init.".into());
        }
        Ok(format.unwrap_or(Self::Json))
    }

    pub fn print(&self, result: &CommandResult) {
        let message = match &result.outcome {
            Outcome::Ok { .. } => None,
            Outcome::Degraded { reason, .. } => Some(("warning", reason.as_str())),
            Outcome::Refused { reason, .. } => match reason.as_str() {
                "DAX check found errors." | "Lint found errors." => None,
                reason => match reason
                    .strip_prefix("DAX check found errors. ")
                    .or_else(|| reason.strip_prefix("Lint found errors. "))
                {
                    Some(note) => Some(("warning", note)),
                    None => Some(("error", reason)),
                },
            },
        };
        match self {
            Self::Json => print_json(result),
            Self::Sarif => print_json(&sarif(result, message)),
            Self::Summary | Self::Azure => {
                for d in &result.diagnostics {
                    let level = match d.severity {
                        Severity::Info => "info",
                        Severity::Warning => "warning",
                        Severity::Error => "error",
                    };
                    let at = path(d)
                        .zip(d.location.as_deref())
                        .map(|(path, l)| (path, l.line, l.column));
                    self.line(level, &d.code, at, &detail(d));
                }
                if let Some((level, reason)) = message {
                    self.line(level, "daxwright", None, reason);
                }
                if result.truncated {
                    self.line(
                        "warning",
                        "truncated",
                        None,
                        "Diagnostic assistance was truncated.",
                    );
                }
            }
        }
    }

    fn line(&self, level: &str, code: &str, at: Option<(&str, usize, usize)>, text: &str) {
        // Azure has no informational logissue type. Don't promote advice to a warning.
        if matches!(self, Self::Azure) && level != "info" {
            let mut properties = format!("type={level};code={};", azure(code));
            if let Some((file, line, column)) = at {
                write!(
                    properties,
                    "sourcepath={};linenumber={line};columnnumber={column};",
                    azure_property(file)
                )
                .unwrap();
            }
            println!("##vso[task.logissue {properties}]{}", azure(text));
        } else {
            let prefix = at
                .map(|(file, line, column)| format!("{}:{line}:{column}: ", plain(file)))
                .unwrap_or_default();
            println!("{prefix}{level} [{}] {}", plain(code), plain(text));
        }
    }
}

fn path(d: &Diagnostic) -> Option<&str> {
    match &d.span.source {
        Source::Tmdl { path } | Source::DaxFile { path } => Some(path),
        _ => None,
    }
}

fn detail(d: &Diagnostic) -> String {
    if let Some(location) = &d.location {
        format!("{}: {}", location.object, d.message)
    } else if let Source::Model {
        table,
        object,
        property,
    } = &d.span.source
    {
        let name = table
            .as_ref()
            .map_or_else(|| object.clone(), |t| format!("{t}[{object}]"));
        format!("{property} {name}: {}", d.message)
    } else {
        d.message.clone()
    }
}

// Azure agents scan anywhere on a line for logging commands, even in ordinary logs.
pub(crate) fn print_json(value: &impl serde::Serialize) {
    let text = serde_json::to_string(value).unwrap();
    println!("{}", text.replace("##", "\\u0023\\u0023"));
}

fn escape(text: &str, azure: bool) -> String {
    let mut line = String::new();
    for c in text.chars() {
        match c {
            '%' if azure => line.push_str("%AZP25"),
            ';' if azure => line.push_str("%3B"),
            ']' if azure => line.push_str("%5D"),
            '\r' if azure => line.push_str("%0D"),
            '\n' if azure => line.push_str("%0A"),
            '#' if line.ends_with('#') => line.push_str("\\#"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                line.extend(c.escape_default())
            }
            _ => line.push(c),
        }
    }
    line
}

fn plain(text: &str) -> String {
    escape(text, false)
}

fn azure(text: &str) -> String {
    escape(text, true)
}

// In the already-open logging command only property delimiters are special.
fn azure_property(text: &str) -> String {
    text.replace('%', "%AZP25")
        .replace(';', "%3B")
        .replace(']', "%5D")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

pub(crate) fn uri(path: &str) -> String {
    #[cfg(windows)]
    let normalized;
    #[cfg(windows)]
    let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        normalized = format!(r"\\{unc}");
        normalized.as_str()
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path)
    };
    let path = Path::new(path);
    let mut uri = if path.is_absolute() {
        if cfg!(windows) && path.to_string_lossy().starts_with(r"\\") {
            String::from("file:")
        } else if cfg!(windows) {
            String::from("file:///")
        } else {
            String::from("file://")
        }
    } else {
        String::new()
    };
    for b in path.to_string_lossy().bytes() {
        match b {
            b'\\' if cfg!(windows) => uri.push('/'),
            b'/' | b'.' | b'_' | b'-' | b'~' => uri.push(b as char),
            b':' if cfg!(windows) => uri.push(':'),
            _ if b.is_ascii_alphanumeric() => uri.push(b as char),
            _ => write!(uri, "%{b:02X}").unwrap(),
        }
    }
    uri
}

fn sarif(result: &CommandResult, message: Option<(&str, &str)>) -> Value {
    let mut rules = BTreeSet::new();
    let mut results = Vec::new();
    let mut notifications = Vec::new();
    for d in &result.diagnostics {
        let level = match d.severity {
            Severity::Info => "note",
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        let mut finding = json!({"ruleId":d.code, "level":level, "message":{"text":detail(d)}});
        if let Some((file, l)) = path(d).zip(d.location.as_deref()) {
            finding["locations"] = json!([{"physicalLocation":{
                "artifactLocation":{"uri":uri(file)},
                "region":{"startLine":l.line,"startColumn":l.column}
            }}]);
        } else if !matches!(d.span.source, Source::Model { .. }) {
            notifications.push(
                json!({"level":level,"descriptor":{"id":d.code},"message":{"text":detail(d)}}),
            );
            continue;
        }
        rules.insert(&d.code);
        results.push(finding);
    }
    let rules: Vec<_> = rules.into_iter().map(|id| json!({"id":id})).collect();
    let mut invocation = json!({"executionSuccessful":!matches!(message, Some(("error",_))),
        "exitCode":result.outcome.exit_code()});
    if let Some((level, reason)) = message {
        notifications.push(json!({"level":level,"message":{"text":reason}}));
    }
    if !notifications.is_empty() {
        invocation["toolExecutionNotifications"] = json!(notifications);
    }

    json!({"$schema":"https://json.schemastore.org/sarif-2.1.0.json","version":"2.1.0",
        "runs":[{"tool":{"driver":{"name":"daxwright","rules":rules}},
            "columnKind":"utf16CodeUnits","results":results,"invocations":[invocation],
            "properties":{"truncated":result.truncated}}]})
}

#[cfg(all(test, windows))]
#[test]
fn verbatim_paths_are_file_uris_not_question_mark_hosts() {
    assert_eq!(uri(r"\\?\C:\repo\T.tmdl"), "file:///C:/repo/T.tmdl");
    assert_eq!(
        uri(r"\\?\UNC\host\share\T.tmdl"),
        "file://host/share/T.tmdl"
    );
}
