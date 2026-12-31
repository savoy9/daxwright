use crate::{Check, USAGE, live, read_text};
use dax_contract::{CommandResult, Diagnostic, Severity, Source, SourceSpan};
use dax_live::{DEFAULT_BUDGET, Parameters, Runner, Schema, Target};
use dax_semantics::{Coverage, Input};
use std::io::Write;
use std::path::Path;

pub fn is_schema(path: &Path) -> bool {
    !path.is_dir()
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("json"))
}

fn read(path: &Path) -> Result<Schema, String> {
    let text = read_text(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let invalid = |e| format!("Invalid schema {}: {e}", path.display());
    // Deserialize directly to reject duplicate keys. Serde also accepts
    // positional arrays for structs, but the shared format requires objects.
    let schema = serde_json::from_str(text).map_err(invalid)?;
    let root: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(text).map_err(invalid)?;
    if root
        .values()
        .filter_map(|v| v.as_array())
        .flatten()
        .any(|row| !row.is_object())
    {
        return Err(format!(
            "Invalid schema {}: expected JSON objects.",
            path.display()
        ));
    }
    Ok(schema)
}

pub fn load(path: &Path) -> Result<dax_model::Load, String> {
    Ok(dax_model::Load {
        model: read(path)?
            .model()
            .map_err(|e| format!("Invalid schema {}: {e}", path.display()))?,
        diagnostics: vec![],
    })
}

pub fn check(
    path: &Path,
    input: Check<'_>,
    parameters: &Parameters,
    strict: bool,
) -> Result<CommandResult, String> {
    if matches!(input, Check::One(Input::Model | Input::Expression(_))) {
        return Err(
            "A saved schema requires a query (--query or --file), not model definitions.".into(),
        );
    }
    let load = load(path)?;
    let source = match &input {
        Check::Files(files) => Source::DaxFile {
            path: files[0].0.clone(),
        },
        _ => Source::Dax,
    };
    let mut result = live::check_input(&load, input, coverage(strict), parameters);
    note(&mut result, source, strict);
    Ok(result)
}

fn coverage(strict: bool) -> Coverage {
    if strict {
        Coverage::StrictSchema
    } else {
        Coverage::Visible
    }
}

fn note(result: &mut CommandResult, source: Source, strict: bool) {
    const NOTE: &str = "Saved schema: cannot check measure expressions, model functions, calendars or calculation items. Names may be hidden or stale.";
    if strict {
        result.diagnostics.push(Diagnostic {
            code: "schema-coverage".into(),
            severity: Severity::Info,
            location: matches!(source, Source::DaxFile { .. }).then(dax_semantics::query_start),
            span: SourceSpan {
                source,
                start: 0,
                end: 0,
            },
            message: format!("Checked visible names only. {NOTE}"),
            fix: None,
        });
    } else {
        live::add_check_note(result, NOTE.into());
    }
}

pub fn project(force_strict: bool) -> Result<CommandResult, String> {
    let mut project = crate::project::Project::discover()?;
    let mut combined = None;
    for file in project.selected()? {
        let query = project.query(file)?;
        let result = check_project_query(&query, force_strict)?;
        live::merge_check(&mut combined, result);
    }
    Ok(combined.expect("nonempty project selection"))
}

pub fn check_project_query(
    query: &crate::project::Query<'_>,
    force_strict: bool,
) -> Result<CommandResult, String> {
    let load = query.load.ok_or_else(|| {
        format!(
            "{}: a saved schema is required; syntax-only projects are not supported.",
            query.path
        )
    })?;
    let strict = force_strict || query.strict;
    let result =
        dax_semantics::check_with_coverage(load, Input::Query(&query.text), coverage(strict));
    let mut result = live::with_parameter_errors(result, query.bind(&mut Parameters::default()));
    let source = Source::DaxFile {
        path: query.path.clone(),
    };
    for d in &mut result.diagnostics {
        if d.span.source == Source::Dax {
            d.span.source = source.clone();
        }
    }
    note(&mut result, source, strict);
    Ok(result)
}

pub fn command(target: Target<'_>, mut args: &[String]) -> Result<CommandResult, String> {
    let (mut output, mut case, mut timeout, mut check) = (None, None, None, false);
    while let [flag, rest @ ..] = args {
        if flag == "--check" && !check {
            check = true;
            args = rest;
            continue;
        }
        let [value, tail @ ..] = rest else {
            return Err(USAGE.into());
        };
        if value.starts_with("--") {
            return Err(format!("Missing value for {flag}."));
        }
        match flag.as_str() {
            "--output" if output.is_none() => output = Some(Path::new(value)),
            "--case-sensitive" if case.is_none() => {
                case = Some(
                    value
                        .parse()
                        .map_err(|_| "Expected --case-sensitive true or false.")?,
                );
            }
            "--timeout-ms" if timeout.is_none() => {
                timeout = Some(
                    value
                        .parse::<std::num::NonZeroU32>()
                        .map_err(|_| "Expected a positive --timeout-ms.")?
                        .get(),
                );
            }
            _ => return Err(USAGE.into()),
        }
        args = tail;
    }
    let path = output
        .filter(|p| is_schema(p))
        .ok_or("Expected --output <schema.json>.")?;
    let case = case.ok_or(
        "Confirm model case sensitivity with its owner and pass --case-sensitive true or false.",
    )?;
    let mut saved = None;
    if check {
        let mut schema = read(path)?;
        schema.model()?;
        schema.canonicalize();
        saved = Some(schema);
    }
    let mut budget = DEFAULT_BUDGET;
    if let Some(ms) = timeout {
        budget.time_ms = ms;
    }
    let mut runner = Runner::new(budget);
    let result = runner.schema(target, case).and_then(|schema| {
        runner.remaining()?;
        if let Some(saved) = saved {
            if saved != schema {
                return Err(
                    "Saved schema differs from the visible model. Review and refresh it.".into(),
                );
            }
            return Ok(());
        }
        write(path, &schema).map_err(|e| format!("Cannot save {}: {e}", path.display()))
    });
    Ok(runner.finish(result))
}

fn write(path: &Path, schema: &Schema) -> std::io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer_pretty(&mut temp, schema)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
