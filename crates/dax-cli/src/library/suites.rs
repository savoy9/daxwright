use super::source::{Package, Source, read_relative};
use crate::{read_text, require_query_path, test::query_path};
use dax_contract::{Identity, Outcome, Semantics, TestVerdict, library::SuiteRun};
use dax_model::Load;
use dax_test::suite::{Catalog, Config, DuckDb, Fixtures, Location, Mode, Run};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

enum Input {
    Library(String),
    Model(String),
    Explicit(PathBuf),
}

impl Input {
    fn read(&self, source: &Source, folder: &Path) -> Result<Option<String>, String> {
        match self {
            Self::Library(name) => source.read(name),
            Self::Model(name) => read_relative(folder, name),
            Self::Explicit(path) => read_text(path)
                .map(Some)
                .map_err(|e| format!("{}: {e}", path.display())),
        }
    }
}

fn fingerprint(text: Option<&str>) -> Option<[u8; 32]> {
    text.map(|s| Sha256::digest(s).into())
}

#[derive(Default)]
pub(super) struct Options {
    pub semantics: Option<Semantics>,
    pub queries: Option<u32>,
    inputs: Vec<(Input, Option<[u8; 32]>)>,
}

impl Options {
    pub fn verify(&self, source: &Source, folder: &Path) -> Result<(), String> {
        for (input, original) in &self.inputs {
            if fingerprint(input.read(source, folder)?.as_deref()) != *original {
                return Err("A fixture suite, query or data file changed during analysis.".into());
            }
        }
        Ok(())
    }

    pub fn run(
        &mut self,
        source: &Source,
        packages: &[Package],
        folder: &Path,
        candidate: &Load,
        extra: &[(&str, &str)],
    ) -> BTreeMap<String, SuiteRun> {
        let db = DuckDb::isolated();
        let inputs = RefCell::new(Vec::new());
        let snapshot = |input: Input| {
            let text = input.read(source, folder)?;
            inputs
                .borrow_mut()
                .push((input, fingerprint(text.as_deref())));
            Ok::<_, String>(text)
        };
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
            self.execute(&db, folder, candidate, catalog, &data)
                .map(Some)
        };
        for package in packages.iter().filter(|p| p.release.is_none()) {
            record(
                format!("library:{}", package.manifest.id),
                standard(&|path| snapshot(Input::Library(format!("{}{path}", package.prefix)))),
            );
        }
        record(
            "model".into(),
            standard(&|path| snapshot(Input::Model(path.into()))),
        );
        for &(suite, fixtures) in extra {
            let explicit = || {
                let read = |path: PathBuf| {
                    snapshot(Input::Explicit(path))?
                        .ok_or_else(|| "Missing suite input.".to_string())
                };
                let catalog = Catalog::with_files(&read(suite.into())?, |name| {
                    let path = query_path(suite, name)?;
                    require_query_path(&path)?;
                    read(path)
                })?;
                self.execute(&db, folder, candidate, catalog, &read(fixtures.into())?)
                    .map(Some)
            };
            record(format!("model:{suite}"), explicit());
        }
        self.inputs = inputs.into_inner();
        runs
    }

    fn execute(
        &self,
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
            semantics: self.semantics,
            ..Config::default()
        };
        let mut budget = dax_test::DEFAULT_BUDGET;
        if let Some(queries) = self.queries {
            budget.queries = queries;
        }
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
}

#[test]
fn recheck_missing_suites_and_referenced_inputs_before_writing() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let tests = folder.join("tests");
    fs::create_dir(&tests).unwrap();
    let source = Source::open(folder.to_str().unwrap(), None).unwrap();
    let model = dax_model::load_tmdl([("model.tmdl", "model Test\n")]);
    let mut options = Options::default();
    assert!(options.run(&source, &[], folder, &model, &[]).is_empty());
    fs::write(
        tests.join("suite.json"),
        r#"{"cases":[{"id":"x","kind":"fixture","input":{"queryFile":"x.dax"},"expect":{"structure":{}}}]}"#,
    )
    .unwrap();
    assert!(options.verify(&source, folder).is_err());
    fs::write(tests.join("fixtures.json"), "{}").unwrap();
    let query = tests.join("x.dax");
    fs::write(&query, "EVALUATE {1}").unwrap();
    options.run(&source, &[], folder, &model, &[]);
    options.verify(&source, folder).unwrap();
    fs::write(query, "EVALUATE {2}").unwrap();
    assert!(options.verify(&source, folder).is_err());
}
