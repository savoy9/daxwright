use dax_core::{Document, ParseOptions, Severity, SourceKind};
use dax_format::{FormatError, FormatOptions};

pub struct Formatter {
    options: FormatOptions,
    names: Vec<&'static str>,
}

impl Formatter {
    pub fn new(options: FormatOptions) -> Self {
        Self {
            options,
            names: dax_semantics::functions().iter().map(|f| f.name).collect(),
        }
    }

    pub fn format(&self, text: &str, kind: SourceKind) -> Result<String, String> {
        let options = ParseOptions {
            source_kind: kind,
            ..Default::default()
        };
        let doc = Document::parse(text.into(), options).map_err(|e| e.to_string())?;
        dax_format::format(&doc, self.options, &self.names).map_err(|error| {
            if let FormatError::Syntax(diagnostics) = &error
                && let Some(d) = diagnostics.iter().find(|d| d.severity == Severity::Error)
            {
                let prefix = &text[..d.span.start as usize];
                let line =
                    prefix.matches(['\r', '\n']).count() - prefix.matches("\r\n").count() + 1;
                let column = prefix.rsplit(['\r', '\n']).next().unwrap().chars().count() + 1;
                return format!(
                    "{line}:{column}: {}: {}",
                    d.code.as_str(),
                    d.code.default_message()
                );
            }
            error.to_string()
        })
    }
}
