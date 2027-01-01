use crate::check::{file_span, load_diagnostics};
use dax_contract::{CommandResult, ModelObject, ObjectKind, Outcome};
use dax_core::{ParseOptions, parse};
use dax_model::{DataType, Expression, Load, PartitionKind, Source};

pub(crate) fn member(text: &str) -> Option<(Option<String>, String)> {
    member_spelling(text).map(|(home, name)| (home.map(|q| q.to_lowercase()), name.to_lowercase()))
}

pub(crate) fn member_spelling(text: &str) -> Option<(Option<String>, String)> {
    let text = text.trim();
    if !text.ends_with(']') {
        return None;
    }
    let tree = parse(text, ParseOptions::default());
    let r = tree.references(text).next()?;
    let span = tree.trimmed_span(r.node);
    (tree.diagnostics.is_empty() && span.start == 0 && span.end() as usize == text.len())
        .then(|| (r.qualifier.map(|q| q.into_owned()), r.name.into_owned()))
}

/// Page through matching definitions in model order. Never traverse or
/// expose non-DAX partition expressions.
pub fn lookup_model(
    load: &Load,
    kind: Option<ObjectKind>,
    table: Option<&str>,
    name: Option<&str>,
    mut offset: usize,
) -> CommandResult {
    if load.has_errors() {
        return CommandResult {
            outcome: Outcome::Refused {
                engine: None,
                reason: "Cannot look up objects in an incomplete model.".into(),
            },
            diagnostics: load_diagnostics(load),
            truncated: false,
            objects: None,
            coverage: None,
            tests: None,
        };
    }
    let mut objects = Vec::new();
    let mut truncated = false;
    let name = name.unwrap_or_default();
    let reference = member(name);
    let needle = name.to_lowercase();
    let table = table.map(str::to_lowercase);
    for t in &load.model.tables {
        let key = t.name.to_lowercase();
        if table.as_ref().is_some_and(|q| *q != key)
            || matches!(&reference, Some((Some(q), _)) if *q != key)
        {
            continue;
        }
        let mut add = |k,
                       n: &str,
                       at: &Option<Source>,
                       data_type: Option<DataType>,
                       source: Option<&String>,
                       dax: Option<&Expression>| {
            let matches = match &reference {
                Some((_, member)) => k != ObjectKind::Table && n.to_lowercase() == *member,
                None => n.to_lowercase().contains(&needle),
            };
            if kind.is_some_and(|wanted| k != wanted) || !matches {
                return;
            }
            if offset > 0 {
                offset -= 1;
                return;
            }
            if objects.len() == 100 {
                truncated = true;
                return;
            }
            objects.push(ModelObject {
                kind: k,
                table: t.name.clone(),
                name: n.into(),
                declaration: at.as_ref().map(file_span),
                data_type: data_type.map(|dt| {
                    match dt {
                        DataType::String => "string",
                        DataType::Int64 => "int64",
                        DataType::Double => "double",
                        DataType::DateTime => "dateTime",
                        DataType::Decimal => "decimal",
                        DataType::Boolean => "boolean",
                        DataType::Binary => "binary",
                        DataType::Variant => "variant",
                    }
                    .into()
                }),
                source_column: source.cloned(),
                expression: dax.map(|d| d.text().into()),
                expression_span: dax
                    .and_then(|d| d.file_span(0..d.text().len()))
                    .as_ref()
                    .map(file_span),
            });
        };
        let calculated = t
            .partitions
            .iter()
            .find(|p| p.kind == PartitionKind::Calculated);
        add(
            ObjectKind::Table,
            &t.name,
            &t.source,
            None,
            None,
            calculated.and_then(|p| p.expression.as_ref()),
        );
        for c in &t.columns {
            add(
                ObjectKind::Column,
                &c.name,
                &c.source,
                c.data_type,
                c.source_column.as_ref(),
                c.expression.as_ref(),
            );
        }
        for m in &t.measures {
            add(
                ObjectKind::Measure,
                &m.name,
                &m.source,
                m.data_type,
                None,
                m.expression.as_ref(),
            );
        }
    }
    CommandResult {
        outcome: match load.model.partial_reason() {
            Some(reason) => Outcome::Degraded {
                engine: None,
                reason: reason.into(),
            },
            None => Outcome::Ok { engine: None },
        },
        diagnostics: load_diagnostics(load),
        truncated,
        objects: Some(objects),
        coverage: None,
        tests: None,
    }
}
