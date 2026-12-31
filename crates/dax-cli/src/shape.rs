use dax_contract::shape::ShapeReport;
use std::{io::Write, path::Path, process::ExitCode};

pub fn command(args: &[String]) -> ExitCode {
    match run(args) {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report).unwrap());
            report.outcome.exit_code().into()
        }
        Err(reason) => {
            println!(
                "{}",
                serde_json::to_string(&crate::refused(reason)).unwrap()
            );
            2.into()
        }
    }
}

fn run(args: &[String]) -> Result<ShapeReport, String> {
    let usage = "Expected fixture generate <model.vpax> [--scale <fraction>] [--seed <n>] [--write <new recipe.json>]";
    let [path, options @ ..] = args else {
        return Err(usage.into());
    };
    let path = Path::new(path);
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("vpax"))
    {
        return Err(usage.into());
    }
    let (mut scale, mut seed, mut output) = (None, None, None);
    for pair in options.chunks(2) {
        let [flag, value] = pair else {
            return Err(usage.into());
        };
        if value.starts_with("--") {
            return Err(usage.into());
        }
        match flag.as_str() {
            "--write" if output.is_none() => output = Some(Path::new(value)),
            "--scale" if scale.is_none() => scale = Some(value.as_str()),
            "--seed" if seed.is_none() => {
                seed = Some(
                    value
                        .parse()
                        .map_err(|_| "Expected an unsigned 32-bit seed.")?,
                )
            }
            _ => return Err(usage.into()),
        }
    }
    // The loader's diagnostics can contain paths, object names or literals.
    let load = crate::model_file::load(path)
        .map_err(|_| "Cannot read VPAX. Run `check` for details (may reveal source text).")?;
    if load
        .diagnostics
        .iter()
        .any(|d| d.severity == dax_model::Severity::Error)
    {
        return Err(
            "Invalid VPAX definition. Run `check` for details (may reveal source text).".into(),
        );
    }
    let mut report = dax_test::suite::shape(&load.model, scale.unwrap_or("1"), seed.unwrap_or(1))?;
    if let Some(path) = output {
        save(path, &report.recipe).map_err(|e| format!("Cannot write new recipe: {}", e.kind()))?;
        report.written = true;
    }
    Ok(report)
}

fn save(path: &Path, recipe: &dax_contract::shape::ShapeRecipe) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    serde_json::to_writer_pretty(&mut file, recipe)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}
