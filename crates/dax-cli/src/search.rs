use super::{USAGE, execution_model};
use dax_contract::{Budget, SearchReport, SearchVerdict};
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
        fs::create_dir(dir).map_err(|e| format!("Cannot create output folder: {e}"))?;
        let save = |name: &str, data: Vec<u8>| {
            let mut file = fs::File::create_new(dir.join(name))?;
            file.write_all(&data)?;
            file.sync_all()
        };
        save(
            "fixtures.json",
            serde_json::to_vec_pretty(&hit.fixtures).unwrap(),
        )
        .and_then(|_| save("suite.json", serde_json::to_vec_pretty(suite).unwrap()))
        .map_err(|e| format!("Incomplete output in {}: {e}", dir.display()))?;
        report.written = true;
    }
    Ok(report)
}
