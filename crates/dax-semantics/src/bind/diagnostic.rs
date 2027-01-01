use super::*;

impl Diagnostic {
    pub(super) fn local_error(
        code: &'static str,
        span: dax_core::TextSpan,
        message: String,
    ) -> Self {
        Self {
            code,
            severity: Severity::Error,
            query_local: true,
            outside_schema: None,
            model_function: false,
            span: span.start as usize..span.end() as usize,
            message,
            suggestion: None,
        }
    }
}

impl Binder<'_> {
    pub(super) fn allows_calendar(&self, id: NodeId) -> bool {
        matches!(
            self.roles.get(&id),
            Some(Kind::Calendar | Kind::DateSet | Kind::Reference)
        )
    }

    pub(super) fn diagnose(
        &mut self,
        id: NodeId,
        name: &str,
        target: Target,
        code: &'static str,
        suggestion: Option<String>,
    ) -> Target {
        let model_function = code == "unknown-function" && model_namespace(name);
        let (code, severity, mut message) = match target {
            Target::Unresolved if code == "unchecked-column" => (
                code,
                Severity::Warning,
                format!(
                    "Not checked: cannot determine whether the function result contains '{name}'."
                ),
            ),
            Target::Ambiguous => (
                "ambiguous-name",
                Severity::Error,
                format!("'{name}' matches more than one declaration."),
            ),
            Target::Unknown if code == "unknown-function" => (
                code,
                Severity::Warning,
                format!("Function '{name}' is not in the model or catalog."),
            ),
            Target::Unknown => (
                code,
                Severity::Error,
                format!("Cannot find '{name}' in this scope."),
            ),
            _ => return target,
        };
        if code == "unknown-function" && !model_function {
            message.push_str(" It may be newer than the catalog.");
        }
        let span = self.tree.trimmed_span(id);
        if span.length == 0 || self.tree.nodes[id.index()].contains_recovery {
            return Target::Unresolved;
        }
        if let Some(candidate) = &suggestion {
            message.push_str(&format!(" Did you mean '{candidate}'?"));
        }
        self.diagnostics.push(Diagnostic {
            code,
            severity,
            query_local: code == "unknown-member" && self.query_local_member(id),
            model_function,
            outside_schema: match code {
                "unknown-function" => Some("model function"),
                "unknown-table" | "unknown-name" if self.allows_calendar(id) => {
                    Some("possible calendar")
                }
                "unknown-member" if self.possible_kpi(id, name) => {
                    Some("possible generated KPI measure")
                }
                _ => None,
            },
            span: span.start as usize..span.end() as usize,
            message,
            suggestion,
        });
        target
    }
}

// Use the bound spelling, not source text with comments around dots. Reserve
// whole built-in families (including future INFO.VIEW.* names), even when the
// last function in a different namespace has been deleted.
fn model_namespace(name: &str) -> bool {
    name.split_once('.').is_some_and(|(prefix, _)| {
        !functions().iter().any(|f| {
            f.name
                .split_once('.')
                .is_some_and(|(family, _)| family.eq_ignore_ascii_case(prefix))
        })
    })
}

/// Suggest only a unique nearby spelling. Bound work on pathological identifiers.
pub(super) fn closest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    if name.len() > 256 {
        return None;
    }
    let name: Vec<_> = name.to_lowercase().chars().collect();
    let mut best = match name.len() {
        0..=1 => return None,
        2..=4 => 1,
        _ => 2,
    };
    let mut result = None;
    let mut row = Vec::new();
    for candidate in candidates {
        if candidate.len() > 256 {
            continue;
        }
        let word = candidate.to_lowercase();
        if word.chars().count().abs_diff(name.len()) > best {
            continue;
        }
        row.clear();
        row.extend(0..=name.len());
        for (i, c) in word.chars().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, &n) in name.iter().enumerate() {
                let next = (row[j].min(row[j + 1]) + 1).min(diagonal + usize::from(n != c));
                diagonal = std::mem::replace(&mut row[j + 1], next);
            }
        }
        let distance = row[name.len()];
        if distance < best || distance == best && result.is_none() {
            best = distance;
            result = Some(candidate);
        } else if distance == best && result != Some(candidate) {
            result = Some("");
        }
    }
    result.filter(|s| !s.is_empty()).map(str::to_owned)
}
