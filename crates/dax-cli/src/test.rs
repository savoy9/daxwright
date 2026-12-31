use super::{USAGE, execution_model, refused};
use dax_contract::{
    CommandResult, Identity, Outcome, Semantics, TestReport, TestSource, TestVerdict,
};
use dax_test::suite::{Catalog, Config, DuckDb, Fixtures, Location, Mode, Recipe, Run};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn command(args: &[String]) -> ExitCode {
    let db = DuckDb::default();
    let batch = args.iter().any(|s| s == "--next");
    let mut code = 0;
    let cancellation = dax_live::Cancellation::default();
    let signal = cancellation.clone();
    if let Err(e) = ctrlc::set_handler(move || signal.cancel()) {
        return output(&refused(format!("Cannot handle cancellation: {e}")), "json").into();
    }
    for part in args.split(|s| s == "--next") {
        let format = part
            .windows(2)
            .find(|p| p[0] == "--format")
            .map_or("json", |p| p[1].as_str());
        let result = run(part, &db, batch, cancellation.clone()).unwrap_or_else(refused);
        code = code.max(output(&result, if batch { "json" } else { format }));
        if cancellation.is_cancelled() {
            break;
        }
    }
    code.into()
}

fn output(result: &CommandResult, format: &str) -> u8 {
    match format {
        "summary" => print!("{}", summary(result)),
        "junit" => println!("{}", junit(result)),
        _ => println!("{}", serde_json::to_string(result).unwrap()),
    }
    result.outcome.exit_code()
}

pub(super) fn query_path(suite: &str, name: &str) -> Result<PathBuf, String> {
    let base = Path::new(suite).parent().ok_or("Expected a suite file.")?;
    let path = Path::new(name);
    if !path.is_relative() || path.has_root() {
        return Err("queryFile must be relative to the suite.".to_string());
    }
    Ok(base.join(path))
}

fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

pub fn mutate(args: &[String]) -> Result<dax_contract::MutationReport, String> {
    let [folder, options @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut budget = dax_contract::Budget {
        queries: 1024,
        rows: 10000,
        time_ms: 120_000,
    };
    let mut limit = 32;
    let mut suite = None;
    let mut measure = None;
    let mut data = None;
    let mut config = Config::default();
    let mut target = None;
    let mut semantics = None;
    let mut seen = BTreeSet::new();
    for pair in options.chunks(2) {
        let [flag, value] = pair else {
            return Err(USAGE.into());
        };
        if value.starts_with("--") || !seen.insert(flag) {
            return Err(format!("Missing value or duplicate option: {flag}."));
        }
        let positive = || {
            value
                .parse::<std::num::NonZeroU32>()
                .map(|n| n.get())
                .map_err(|_| format!("Expected a positive integer for {flag}."))
        };
        match flag.as_str() {
            "--measure" => measure = Some(value),
            "--suite" => suite = Some(value),
            "--fixtures" => data = Some(value),
            "--config" => {
                config = serde_json::from_str(&read(value)?).map_err(|e| format!("{value}: {e}"))?
            }
            "--target" => {
                target = Some(match value.as_str() {
                    "local" => Location::Local,
                    "hosted" => Location::Hosted,
                    "duckdb" => Location::DuckDb,
                    _ => return Err("Expected --target local, hosted or duckdb.".into()),
                })
            }
            "--semantics" => {
                semantics = Some(match value.as_str() {
                    "import" => Semantics::Import,
                    "directlake" => Semantics::DirectLake,
                    _ => return Err("Expected --semantics import or directlake.".into()),
                })
            }
            "--max-mutations" => limit = positive()? as usize,
            "--max-queries" => budget.queries = positive()?,
            "--max-rows" => budget.rows = positive()?,
            "--timeout-ms" => budget.time_ms = positive()?,
            _ => return Err(format!("Unknown mutate option: {flag}.")),
        }
    }
    config.target = Some(target.ok_or("Specify --target duckdb, local or hosted.")?);
    config.semantics = semantics.or(config.semantics);
    let folder = Path::new(folder);
    let base = execution_model(folder)?;
    let suite = suite.ok_or("Specify --suite.")?;
    let cases = Catalog::with_files(&read(suite)?, |name| {
        super::read_query(&query_path(suite, name)?)
    })?
    .check(&base, &[])?;
    let fixtures = Fixtures::parse(&read(data.ok_or("Specify --fixtures.")?)?, &base)?;
    let cancellation = dax_live::Cancellation::default();
    let signal = cancellation.clone();
    ctrlc::set_handler(move || signal.cancel())
        .map_err(|e| format!("Cannot handle cancellation: {e}"))?;
    cases.mutate(
        Run {
            config: &config,
            folder,
            base: &base,
            cancellation,
            fixtures: Some(&fixtures),
            edits: None,
            identity: Identity {
                roles: vec![],
                user: None,
            },
            budget,
            mode: Mode::Test,
        },
        measure.ok_or("Specify --measure.")?,
        limit,
    )
}

fn destination(path: &str) -> Result<PathBuf, String> {
    let path = Path::new(path);
    let name = path.file_name().ok_or("Expected a new snapshot file.")?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(|e| format!("Snapshot directory: {e}"))?;
    for ancestor in dir.ancestors() {
        if ancestor
            .join(".git")
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            return Err("Snapshots contain private values. Choose a path outside Git.".into());
        }
    }
    let output = dir.join(name);
    if output.try_exists().map_err(|e| e.to_string())? {
        return Err("Snapshot already exists. Choose a new path.".into());
    }
    Ok(output)
}

fn save(path: &Path, snapshot: &dax_test::suite::Snapshot) -> Result<(), String> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("Snapshot: {e}"))?;
    let result = serde_json::to_writer(&mut file, snapshot)
        .map_err(std::io::Error::other)
        .and_then(|_| file.sync_all());
    if let Err(e) = result {
        drop(file);
        fs::remove_file(path)
            .map_err(|cleanup| format!("Snapshot: {e}; incomplete file: {cleanup}"))?;
        return Err(format!("Snapshot: {e}"));
    }
    Ok(())
}

fn run(
    mut args: &[String],
    db: &DuckDb,
    batch: bool,
    cancellation: dax_live::Cancellation,
) -> Result<CommandResult, String> {
    let mut suite = None;
    let mut folder = None;
    let mut edits = None;
    let mut config_file = None;
    let mut fixtures_file = None;
    let mut target = None;
    let mut semantics = None;
    let mut port = None;
    let mut service = None;
    let mut selected = Vec::new();
    let mut identity = Identity {
        roles: vec![],
        user: None,
    };
    let mut budget = dax_test::DEFAULT_BUDGET;
    let mut seen = BTreeSet::new();
    let mut record = None;
    let mut snapshot = None;
    while let [flag, tail @ ..] = args {
        args = tail;
        if !flag.starts_with("--") && suite.is_none() {
            suite = Some(flag.as_str());
            continue;
        }
        if !seen.insert(flag.as_str()) && !matches!(flag.as_str(), "--case" | "--role") {
            return Err(format!("Duplicate option: {flag}."));
        }
        if matches!(flag.as_str(), "--check" | "--project" | "--clear-cache") {
            continue;
        }
        let [value, tail @ ..] = args else {
            return Err(USAGE.into());
        };
        if value.starts_with("--") {
            return Err(format!("Missing value for {flag}."));
        }
        args = tail;
        let positive = || {
            value
                .parse::<std::num::NonZeroU32>()
                .map(|n| n.get())
                .map_err(|_| format!("Expected a positive integer for {flag}."))
        };
        match flag.as_str() {
            "--format" if batch && value != "json" => {
                return Err("--next uses JSON lines only.".into());
            }
            "--format" if matches!(value.as_str(), "json" | "summary" | "junit") => {}
            "--model" => folder = Some(Path::new(value)),
            "--edits" => edits = Some(Path::new(value)),
            "--config" => config_file = Some(value.as_str()),
            "--fixtures" => fixtures_file = Some(value.as_str()),
            "--target" if target.is_none() => {
                target = Some(match value.as_str() {
                    "local" => Location::Local,
                    "hosted" => Location::Hosted,
                    "duckdb" => Location::DuckDb,
                    _ => return Err("Expected --target local, hosted or duckdb.".into()),
                })
            }
            "--semantics" => {
                semantics = Some(match value.as_str() {
                    "import" => Semantics::Import,
                    "directlake" => Semantics::DirectLake,
                    _ => return Err("Expected --semantics import or directlake.".into()),
                })
            }
            "--desktop" if target.is_none() => {
                target = Some(Location::Local);
                port = Some(
                    value
                        .parse()
                        .map_err(|_| "Expected a Desktop port from 1 to 65535.")?,
                );
            }
            "--service" if target.is_none() => {
                let [model, tail @ ..] = args else {
                    return Err(USAGE.into());
                };
                if model.starts_with("--") {
                    return Err(USAGE.into());
                }
                args = tail;
                target = Some(Location::Hosted);
                service = Some((value, model));
            }
            "--case" => selected.push(value.clone()),
            "--record" => record = Some(value.as_str()),
            "--snapshot" => snapshot = Some(value.as_str()),
            "--role" => identity.roles.push(value.clone()),
            "--as-user" => identity.user = Some(value.clone()),
            "--max-queries" => budget.queries = positive()?,
            "--max-rows" => budget.rows = positive()?,
            "--timeout-ms" => budget.time_ms = positive()?,
            _ => return Err(USAGE.into()),
        }
    }
    if [
        seen.contains("--check"),
        record.is_some(),
        snapshot.is_some(),
    ]
    .into_iter()
    .filter(|&v| v)
    .count()
        > 1
    {
        return Err("Choose one of --check, --record or --snapshot.".into());
    }
    let mut config: Config = match config_file {
        Some(path) => serde_json::from_str(&read(path)?).map_err(|e| format!("{path}: {e}"))?,
        None => Config::default(),
    };
    config.target = target.or(config.target);
    config.semantics = semantics.or(config.semantics);
    let duck = config.target == Some(Location::DuckDb);
    if !duck && (batch || config.semantics.is_some()) {
        return Err("--semantics and --next require --target duckdb.".into());
    }
    config.local_port = port.or(config.local_port);
    if let Some((workspace, model)) = service {
        config.workspace = Some(workspace.clone());
        config.model = Some(model.clone());
    }
    let suite = suite.ok_or(USAGE)?;
    let catalog = || {
        let resolve = |name: &str| query_path(suite, name);
        let text = read(suite)?;
        let catalog = if seen.contains("--project") {
            let mut project = crate::project::Project::discover()?;
            Catalog::with_resolver(&text, |name, parameters, inherit| {
                project.explicit(&resolve(name)?)?.case(parameters, inherit)
            })
        } else {
            Catalog::with_files(&text, |name| super::read_query(&resolve(name)?))
        }?;
        Ok::<_, String>(
            catalog.with_profiling(dax_profile::test_case, seen.contains("--clear-cache")),
        )
    };
    let Some(path) = folder.or(edits) else {
        if duck
            || fixtures_file.is_some()
            || seen.contains("--check")
            || record.is_some()
            || snapshot.is_some()
        {
            return Err("Offline checks, fixtures and snapshots require --model.".into());
        }
        let execution = config
            .dev_model()?
            .view_as(identity.roles, identity.user)
            .cancellable(cancellation);
        return catalog()?.run_existing(&selected, execution, None, budget);
    };
    let recipe =
        folder.is_some() && path.is_file() && path.extension().is_some_and(|e| e == "json");
    if recipe && fixtures_file.is_some() {
        return Err(
            "Recipes define their own schema and rows. Use --fixtures only with a TMDL model."
                .into(),
        );
    }
    let generated = (recipe && duck).then(|| Recipe::read(path)).transpose()?;
    let base = if let Some(spec) = &generated {
        spec.schema()?
    } else if recipe {
        dax_test::suite::recipe_schema(path)?
    } else {
        execution_model(path)?
    };
    let candidate = edits
        .filter(|_| folder.is_some())
        .map(execution_model)
        .transpose()?;
    let load = candidate.as_ref().unwrap_or(&base);
    let fixtures = fixtures_file
        .map(|path| Fixtures::parse(&read(path)?, &base).map_err(|e| format!("{path}: {e}")))
        .transpose()?;
    let suite = catalog()?.check(load, &selected)?;
    suite.check_target(config.target)?;
    if recipe && (suite.needs_fixtures() || edits.is_some()) {
        return Err(
            "Use a recipe only for dev model cases without edits or temporary fixtures.".into(),
        );
    }
    if candidate.is_some() && !suite.needs_fixtures() {
        return Err("Use --edits without --model for dev-only tests.".into());
    }
    if suite.needs_fixtures() && fixtures.is_none() {
        return Err("Fixture cases need --fixtures <file>; not run.".into());
    }
    if seen.contains("--check") {
        let report = suite.checked(load, fixtures.as_ref());
        let outcome = if report
            .cases
            .iter()
            .any(|c| c.verdict == TestVerdict::NotRun)
        {
            Outcome::Refused {
                engine: None,
                reason: "Some cases could not be checked.".into(),
            }
        } else {
            Outcome::Ok { engine: None }
        };
        return Ok(CommandResult {
            outcome,
            diagnostics: vec![],
            truncated: false,
            objects: None,
            coverage: None,
            tests: Some(report),
        });
    }
    let output = record.map(destination).transpose()?;
    let mode = match snapshot {
        Some(path) => Mode::Compare(serde_json::from_str(&read(path)?).map_err(|e| {
            format!(
                "{path}: invalid snapshot at line {}, column {}.",
                e.line(),
                e.column()
            )
        })?),
        None if output.is_some() => Mode::Record,
        None => Mode::Test,
    };
    if suite.needs_fixtures() || duck {
        if !seen.contains("--timeout-ms") {
            budget.time_ms = 120_000;
        }
        if folder.is_none() {
            return Err("Fixture edits need --model <base folder> alongside --edits.".into());
        }
    }
    let (result, recording) = suite.run_with(
        Run {
            config: &config,
            folder: path,
            base: &base,
            cancellation,
            fixtures: fixtures.as_ref(),
            edits: edits.map(|_| load),
            identity,
            budget,
            mode,
        },
        db,
        generated.as_ref(),
    )?;
    if let (Some(path), Some(recording)) = (output, recording) {
        save(&path, &recording)?;
    }
    Ok(result)
}

fn report(result: &CommandResult) -> (usize, &[dax_contract::TestResult]) {
    match &result.tests {
        Some(TestReport {
            comparisons, cases, ..
        }) => (*comparisons, cases),
        None => (0, &[]),
    }
}

fn fixture_notes(report: &TestReport) -> Vec<String> {
    let Some(defaults) = &report.fixture_defaults else {
        return vec![];
    };
    let mut notes = Vec::new();
    let mut note = |label: &str, names: &[String]| {
        if !names.is_empty() {
            let shown = names
                .iter()
                .take(5)
                .map(|s| s.escape_debug().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let more = if names.len() > 5 {
                ", ... (see JSON)"
            } else {
                ""
            };
            notes.push(format!("{label} ({}): {shown}{more}", names.len()));
        }
    };
    note("Empty tables", &defaults.empty_tables);
    let columns = defaults
        .blank_columns
        .iter()
        .flat_map(|(table, cols)| cols.iter().map(move |c| format!("{table}[{c}]")))
        .collect::<Vec<_>>();
    note("Blank columns", &columns);
    for (id, names) in &defaults.referenced_by {
        note(
            &format!("Warning: {} references fixture defaults", id.escape_debug()),
            names,
        );
    }
    notes
}

fn summary(result: &CommandResult) -> String {
    let (count, cases) = report(result);
    let (source, injected) = result.tests.as_ref().map_or(("not run", 0), |report| {
        let source = match report.source {
            TestSource::Offline => "offline",
            TestSource::Deployed => "deployed",
            TestSource::Edited => "edited",
            TestSource::LocalDuckDb => match report.semantics {
                Some(Semantics::Import) => "local DuckDB (Import semantics)",
                Some(Semantics::DirectLake) => "local DuckDB (Direct Lake semantics)",
                None => "local DuckDB (semantics unresolved)",
            },
        };
        (source, report.injected_definitions)
    });
    let mut text = format!(
        "{source}, {injected} definition{} injected, {count} comparison{}, {} case{}\n",
        if injected == 1 { "" } else { "s" },
        if count == 1 { "" } else { "s" },
        cases.len(),
        if cases.len() == 1 { "" } else { "s" }
    );
    if let Some(report) = &result.tests {
        for note in fixture_notes(report) {
            writeln!(text, "{note}").unwrap();
        }
    }
    for case in cases {
        writeln!(text, "{:?} {}: {}", case.verdict, case.id, case.message).unwrap();
    }
    if cases.iter().any(|c| c.verdict == TestVerdict::Failed) {
        text.push_str("Use --format json privately for actual rows and diagnostics.\n");
    }
    match &result.outcome {
        Outcome::Refused { reason, .. } if reason.starts_with("Unknown case: ") => {
            writeln!(text, "{}", reason.escape_default()).unwrap();
        }
        Outcome::Refused { .. } => text.push_str("Run incomplete. See private JSON diagnostics.\n"),
        Outcome::Degraded { .. } if !cases.iter().any(|c| c.verdict == TestVerdict::Failed) => {
            text.push_str("Run degraded. See private JSON diagnostics.\n")
        }
        _ => {}
    }
    text
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn junit(result: &CommandResult) -> String {
    use TestVerdict::*;
    let (count, cases) = report(result);
    let failures = cases.iter().filter(|c| c.verdict == Failed).count();
    let skipped = cases
        .iter()
        .filter(|c| !matches!(c.verdict, Failed | Passed))
        .count();
    let errors = usize::from(
        matches!(result.outcome, Outcome::Refused { .. })
            || (result.outcome.exit_code() == 1 && failures == 0),
    );
    let mut text = format!(
        r#"<testsuite name="daxwright" tests="{}" failures="{failures}" errors="{errors}" skipped="{skipped}"><properties><property name="comparisons" value="{count}"/>"#,
        cases.len() + errors
    );
    if let Some(report) = &result.tests
        && report.source == TestSource::LocalDuckDb
    {
        let name = match report.semantics {
            Some(Semantics::Import) => "import",
            Some(Semantics::DirectLake) => "directlake",
            None => "unresolved",
        };
        write!(text, r#"<property name="source" value="localDuckDb"/><property name="semantics" value="{name}"/>"#).unwrap();
    }
    if let Some(report) = &result.tests {
        for (i, note) in fixture_notes(report).iter().enumerate() {
            write!(
                text,
                r#"<property name="fixtureDefaults.{i}" value="{}"/>"#,
                xml(note)
            )
            .unwrap();
        }
    }
    text.push_str("</properties>");
    for case in cases {
        write!(
            text,
            r#"<testcase classname="daxwright" name="{}">"#,
            xml(&case.id)
        )
        .unwrap();
        let element = match case.verdict {
            Passed => None,
            Failed => Some("failure"),
            Checked | Recorded | NotRun => Some("skipped"),
        };
        if let Some(tag) = element {
            write!(text, r#"<{tag} message="{}"/>"#, xml(&case.message)).unwrap();
        }
        text.push_str("</testcase>");
    }
    if errors != 0 {
        text.push_str(r#"<testcase name="runner"><error message="Run incomplete. See private diagnostics."/></testcase>"#);
    }
    text.push_str("</testsuite>");
    text
}
