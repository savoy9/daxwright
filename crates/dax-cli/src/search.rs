use super::{USAGE, execution_model};
use dax_contract::{Budget, Outcome, SearchReport, SearchVerdict};
use dax_test::suite::{Expected, Location, Search, Subject};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

pub fn command(args: &[String]) -> Result<SearchReport, String> {
    let [folder, left, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let (subject, options) = match rest {
        [flag, column, tail @ ..] if flag == "--additive-over" => {
            (Subject::AdditiveOver(column), tail)
        }
        [right, tail @ ..] if !right.starts_with("--") => (Subject::Rewrite(right), tail),
        _ => return Err("Supply a second expression or --additive-over Table[Column].".into()),
    };
    let folder = Path::new(folder);
    let mut search = Search {
        base: &execution_model(folder)?,
        folder,
        left,
        subject,
        columns: vec![],
        expected: None,
        seed: 1,
        tolerance: dax_test::DEFAULT_TOLERANCE,
        datasets: 256,
        budget: Budget {
            queries: 4096,
            rows: 10000,
            time_ms: 120_000,
        },
        confirmation: None,
        workspace: None,
        cancellation: dax_live::Cancellation::default(),
    };
    let mut seen = BTreeSet::new();
    let mut write = None;
    for pair in options.chunks(2) {
        let [flag, value] = pair else {
            return Err(USAGE.into());
        };
        if value.starts_with("--") || (flag != "--column" && !seen.insert(flag)) {
            return Err(format!("Missing value or duplicate option: {flag}."));
        }
        let positive = || {
            value
                .parse::<std::num::NonZeroU32>()
                .map(|n| n.get())
                .map_err(|_| format!("Expected a positive integer for {flag}."))
        };
        match flag.as_str() {
            "--datasets" => search.datasets = positive()?,
            "--max-queries" => search.budget.queries = positive()?,
            "--max-rows" => search.budget.rows = positive()?,
            "--timeout-ms" => search.budget.time_ms = positive()?,
            "--tolerance" => {
                search.tolerance = value.parse().map_err(|_| "Expected a double tolerance.")?
            }
            "--seed" => {
                search.seed = value
                    .parse()
                    .map_err(|_| "Expected an unsigned 32-bit seed.")?
            }
            "--column" => search.columns.push(value),
            "--workspace" => search.workspace = Some(value.clone()),
            "--confirm" => {
                search.confirmation = Some(match value.as_str() {
                    "local" => Location::Local,
                    "hosted" => Location::Hosted,
                    _ => return Err("Expected --confirm local or hosted.".into()),
                })
            }
            "--expect" => {
                search.expected = Some(match value.as_str() {
                    "left" => Expected::Left,
                    "right" => Expected::Right,
                    _ => return Err("Expected --expect left or right.".into()),
                })
            }
            "--write" => write = Some(Path::new(value)),
            _ => return Err(format!("Unknown counterexample option: {flag}.")),
        }
    }
    if let Some(dir) = write {
        if matches!(search.subject, Subject::Rewrite(_)) && search.expected.is_none() {
            return Err(
                "Choose the correct version with --expect left or --expect right before writing."
                    .into(),
            );
        }
        if dir.file_name().is_none()
            || !dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .is_dir()
        {
            return Err("Choose a new folder under an existing directory.".into());
        }
        if dir.try_exists().map_err(|e| e.to_string())? {
            return Err("Output already exists. Choose a new folder.".into());
        }
    }
    let signal = search.cancellation.clone();
    ctrlc::set_handler(move || signal.cancel())
        .map_err(|e| format!("Cannot handle cancellation: {e}"))?;
    let mut report = search.execute()?;
    if let Some(dir) = write
        && let Some(hit) = &report.finding
        && let Some(suite) = &hit.suite
        && (report.confirmation.is_none() || report.verdict == SearchVerdict::Confirmed)
    {
        let files = [
            (
                "fixtures.json",
                serde_json::to_vec_pretty(&hit.fixtures).unwrap(),
            ),
            ("suite.json", serde_json::to_vec_pretty(suite).unwrap()),
        ];
        match save(dir, files) {
            Ok(()) => report.written = true,
            Err(error) => {
                report
                    .message
                    .push_str(&format!(" Cannot save regression: {error}"));
                if let Outcome::Degraded { reason, .. } = &mut report.result.outcome {
                    reason.clone_from(&report.message);
                }
            }
        }
    }

    Ok(report)
}

fn save(dir: &Path, files: [(&str, Vec<u8>); 2]) -> Result<(), String> {
    fs::create_dir(dir).map_err(|e| e.to_string())?;
    let mut created = vec![];
    for (name, data) in files {
        let path = dir.join(name);
        let result = fs::File::create_new(&path).and_then(|mut file| {
            created.push(path);
            file.write_all(&data)?;
            file.sync_all()
        });
        if let Err(error) = result {
            let mut message = error.to_string();
            for cleanup in created
                .iter()
                .map(fs::remove_file)
                .chain(std::iter::once_with(|| fs::remove_dir(dir)))
            {
                if let Err(e) = cleanup {
                    message.push_str(&format!(" Cleanup failed: {e}"));
                }
            }
            return Err(message);
        }
    }
    Ok(())
}

#[test]
fn a_second_write_failure_removes_only_our_output() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("regression");
    assert!(save(&dir, [("first", vec![]), ("first", vec![])]).is_err());
    assert!(!dir.exists());
}
