use super::source::{Package, Source, read_relative};
use crate::{read_query, read_text, test::query_path};
use dax_contract::{Identity, Outcome, TestVerdict, library::SuiteRun};
use dax_model::Load;
use dax_test::suite::{Catalog, Config, DuckDb, Fixtures, Location, Mode, Run};
use std::{collections::BTreeMap, path::Path};

pub(super) fn run(
    source: &Source,
    packages: &[Package],
    folder: &Path,
    candidate: &Load,
    extra: &[(&str, &str)],
) -> BTreeMap<String, SuiteRun> {
    let db = DuckDb::isolated();
    let mut runs = BTreeMap::new();
    let mut record = |name: String, result: Result<Option<SuiteRun>, String>| {
        match result {
            Ok(None) => return,
            Ok(Some(run)) => runs.insert(name, run),
            Err(error) => runs.insert(
                name,
                SuiteRun {
                    report: None,
                    error: Some(error),
                },
            ),
        };
    };
    let standard = |read: &dyn Fn(&str) -> Result<Option<String>, String>| {
        let Some(suite) = read("tests/suite.json")? else {
            return Ok(None);
        };
        let data = read("tests/fixtures.json")?.ok_or("Missing tests/fixtures.json.")?;
        let catalog = Catalog::with_files(&suite, |name| {
            if !name.ends_with(".dax") {
                return Err("Expected a .dax queryFile under tests/.".into());
            }
            read(&format!("tests/{name}"))?.ok_or_else(|| format!("Missing tests/{name}."))
        })?;
        execute(&db, folder, candidate, catalog, &data).map(Some)
    };
    for package in packages {
        record(
            format!("library:{}", package.manifest.id),
            standard(&|path| source.read(&format!("{}{path}", package.prefix))),
        );
    }
    record(
        "model".into(),
        standard(&|path| read_relative(folder, path)),
    );
    for &(suite, fixtures) in extra {
        let explicit = || {
            let read = |path: &str| read_text(Path::new(path)).map_err(|e| format!("{path}: {e}"));
            let catalog =
                Catalog::with_files(&read(suite)?, |name| read_query(&query_path(suite, name)?))?;
            execute(&db, folder, candidate, catalog, &read(fixtures)?).map(Some)
        };
        record(format!("model:{suite}"), explicit());
    }
    runs
}

fn execute(
    db: &DuckDb,
    folder: &Path,
    candidate: &Load,
    catalog: Catalog,
    data: &str,
) -> Result<SuiteRun, String> {
    let fixtures = Fixtures::parse(data, candidate)?;
    let suite = catalog.check(candidate, &[])?;
    let config = Config {
        target: Some(Location::DuckDb),
        ..Config::default()
    };
    let mut budget = dax_test::DEFAULT_BUDGET;
    budget.time_ms = 120_000;
    let (result, _) = suite.run_with(
        Run {
            config: &config,
            folder,
            base: candidate,
            cancellation: dax_live::Cancellation::default(),
            fixtures: Some(&fixtures),
            edits: None,
            identity: Identity {
                roles: vec![],
                user: None,
            },
            budget,
            mode: Mode::Test,
        },
        db,
        None,
    )?;
    let mut report = result.tests.ok_or("No fixture results.")?;
    for case in &mut report.cases {
        case.query = None;
    }
    let error = match result.outcome {
        Outcome::Refused { reason, .. } | Outcome::Degraded { reason, .. } => Some(reason),
        Outcome::Ok { .. }
            if report.cases.is_empty()
                || report
                    .cases
                    .iter()
                    .any(|c| c.verdict != TestVerdict::Passed) =>
        {
            Some("Expected every fixture case to run and pass.".into())
        }
        Outcome::Ok { .. } => None,
    };
    Ok(SuiteRun {
        report: Some(report),
        error,
    })
}
