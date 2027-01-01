use super::{bounded, command, files};
use crate::refused;
use command_group::CommandGroup;
use dax_contract::{McpResult, impact::ImpactReport};
use dax_live::Cancellation;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(super) struct Impact {
    object: Option<String>,
    against: Option<String>,
    git: Option<String>,
    queries: Vec<String>,
    against_queries: Vec<String>,
    suites: Vec<String>,
    stats: Option<String>,
    reports: Vec<String>,
    full: bool,
}

pub(super) fn call(
    folder: Option<&Path>,
    root: Option<&Path>,
    params: Value,
    cancel: &Cancellation,
) -> Result<(McpResult, bool), String> {
    let input: Impact = serde_json::from_value(params.get("arguments").cloned().unwrap_or_else(|| json!({})))
        .map_err(|_| "Supply object, against or git; stats takes a .vpax path; queries, againstQueries, suites and reports take arrays of paths.")?;
    let folder = folder.ok_or("Start mcp with a model for impact.")?;
    let path = |name: &str| {
        files::resolve(root.ok_or(files::ROOT)?, name)?
            .into_os_string()
            .into_string()
            .map_err(|_| "Expected a UTF-8 path.".to_owned())
    };
    let mut args = vec![folder.display().to_string()];
    match (&input.object, &input.against, &input.git) {
        (Some(object), None, None) if !object.starts_with("--") && !object.trim().is_empty() => {
            args.push(object.clone())
        }
        (None, Some(older), None) => {
            let older = path(older)?;
            let model = Path::new(&older);
            if model.is_dir()
                && !crate::model_root(model)?.starts_with(
                    root.ok_or(files::ROOT)?
                        .canonicalize()
                        .map_err(|e| e.to_string())?,
                )
            {
                return Err(
                    "The earlier model and its recipe folder must be inside --root.".into(),
                );
            }
            args.extend(["--against".into(), older]);
        }
        (None, None, Some(revision))
            if !revision.is_empty() && !revision.starts_with('-') && !revision.contains('\0') =>
        {
            args.extend(["--git".into(), revision.clone()])
        }
        _ => {
            return Err(
                "Supply exactly one object, against model path or git revision (e.g. HEAD).".into(),
            );
        }
    }
    if !input.against_queries.is_empty()
        && (input.against.is_none() || input.against_queries.len() != input.queries.len())
    {
        return Err(
            "Pair each queries folder with one againstQueries folder and supply against.".into(),
        );
    }
    for (i, folder) in input.queries.iter().enumerate() {
        args.extend(["--queries".into(), path(folder)?]);
        if let Some(older) = input.against_queries.get(i) {
            args.extend(["--against-queries".into(), path(older)?]);
        }
    }
    for suite in &input.suites {
        if !suite.ends_with(".json") {
            return Err("Expected a .json suite.".into());
        }
        args.extend(["--suite".into(), path(suite)?]);
    }
    if let Some(stats) = &input.stats {
        args.extend(["--stats".into(), path(stats)?]);
    }
    for report in &input.reports {
        args.extend(["--reports".into(), path(report)?]);
    }
    let result = analyse(&args, root, input.full, cancel)
        .unwrap_or_else(|e| command((refused(format!("Impact worker: {e}")), true)).0);
    Ok((result, true))
}

// A process group lets cancellation interrupt the binder and any Git subprocess
// without adding a cancellation dependency to the portable analysis crates.
fn analyse(
    args: &[String],
    root: Option<&Path>,
    full: bool,
    cancel: &Cancellation,
) -> std::io::Result<McpResult> {
    use std::io::{Error, Read};
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--mcp-impact-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .group_spawn()?;
    let stdin = child.inner().stdin.take().unwrap();
    let stdout = child.inner().stdout.take().unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || serde_json::to_writer(stdin, &(args, root, full)));
        let reader =
            scope.spawn(move || std::io::read_to_string(stdout.take(super::MAX_RESULT as u64 + 1)));
        loop {
            if cancel.is_cancelled() {
                let killed = child.kill();
                child.wait()?;
                killed?;
                return Err(Error::other("Cancelled"));
            }
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(Error::other("Analysis failed."));
                }
                writer.join().unwrap()?;
                let text = reader.join().unwrap()?;
                return Ok(serde_json::from_str(&text)?);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })
}

// Each worker runs one analysis, including both versions and all suite files.
static WORKER: OnceLock<Mutex<Option<u64>>> = OnceLock::new();
const INPUT_LIMIT: &str =
    "MCP impact exceeds 16 MiB per text input or 64 MiB combined. Narrow the scan or use the CLI.";

pub(crate) fn in_worker() -> bool {
    WORKER.get().is_some()
}

pub(crate) fn charge_input(size: u64, text: bool) -> std::io::Result<()> {
    let Some(budget) = WORKER.get() else {
        return Ok(());
    };
    let mut left = budget.lock().unwrap();
    *left = left
        .filter(|_| !text || size <= super::MAX_COLLECTED as u64)
        .and_then(|remaining| remaining.checked_sub(size));
    left.map(|_| ())
        .ok_or_else(|| std::io::Error::other(INPUT_LIMIT))
}

pub(crate) fn worker() -> ExitCode {
    WORKER.set(Mutex::new(Some(64 * 1024 * 1024))).unwrap();
    let Ok((args, root, full)) = serde_json::from_reader::<
        _,
        (Vec<String>, Option<std::path::PathBuf>, bool),
    >(std::io::stdin().lock()) else {
        return ExitCode::FAILURE;
    };
    let report = crate::impact::run(&args, None, |suite, name| {
        let file = files::resolve_from(
            root.as_deref().ok_or(files::ROOT)?,
            Some(Path::new(suite)),
            name,
        )?;
        crate::require_query_path(&file)?;
        Ok(file)
    });
    // Suite indexing normally turns an unreadable query into a gap. An
    // exhausted input budget instead refuses the whole analysis.
    let reply = match report {
        _ if WORKER.get().unwrap().lock().unwrap().is_none() => {
            command((refused(INPUT_LIMIT.into()), true)).0
        }
        Ok(report) => McpResult::Impact(Box::new(report)),
        Err(reason) => command((refused(reason), true)).0,
    };
    print!("{}", bounded(reply, full).1);
    ExitCode::SUCCESS
}

// Drop whole reports only from the end so retained JSON pointers stay valid.
fn truncate_reports(report: &mut ImpactReport, keep: usize) {
    report
        .totals
        .entry("/reports".into())
        .or_insert(report.reports.len());
    for i in keep..report.reports.len() {
        report.totals.remove(&format!("/reports/{i}/references"));
        report.totals.remove(&format!("/reports/{i}/notAnalysed"));
    }
    report.reports.truncate(keep);
}

// Keep tests and gaps ahead of size and report samples.
pub(super) fn reduce(report: &mut ImpactReport) -> bool {
    fn trim<T>(
        items: &mut Vec<T>,
        path: String,
        totals: &mut std::collections::BTreeMap<String, usize>,
    ) {
        totals.entry(path).or_insert(items.len());
        items.truncate(items.len().div_ceil(2));
    }
    let sides = |report: &ImpactReport| {
        std::iter::once(&report.current).chain(&report.before).fold(
            [0, 0, 0],
            |[callers, tests, gaps], side| {
                [
                    callers
                        .max(side.dependents.len())
                        .max(side.sizes.as_ref().map_or(0, |s| s.objects.len())),
                    tests.max(side.suggested_tests.len()),
                    gaps.max(side.not_analysed.len()),
                ]
            },
        )
    };
    if !report.truncated {
        report
            .reports
            .sort_by_key(|r| (r.not_analysed.is_empty(), r.references.is_empty()));
    }
    report.truncated = true;
    let [callers, tests, gaps] = sides(report);
    let with_gaps = report
        .reports
        .partition_point(|r| !r.not_analysed.is_empty());
    let matches = report
        .reports
        .iter()
        .map(|r| r.references.len())
        .max()
        .unwrap_or(0);
    let ordinary = callers
        .max(matches)
        .max(report.changes.len())
        .max(report.query_outputs.len());
    if report.reports.len() > with_gaps && report.reports.len() > ordinary.max(1) {
        truncate_reports(report, with_gaps.max(report.reports.len().div_ceil(2)));
        return true;
    }
    if ordinary <= 1 {
        let mut removed = false;
        for (i, r) in report.reports.iter_mut().enumerate() {
            if !r.references.is_empty() {
                report
                    .totals
                    .entry(format!("/reports/{i}/references"))
                    .or_insert(r.references.len());
                r.references.clear();
                removed = true;
            }
        }
        for (name, side) in std::iter::once(("current", &mut report.current))
            .chain(report.before.as_mut().map(|s| ("before", s)))
        {
            if let Some(sizes) = side.sizes.take() {
                report
                    .totals
                    .entry(format!("/{name}/sizes/objects"))
                    .or_insert(sizes.objects.len());
                removed = true;
            }
        }
        if removed {
            return true;
        }
        if with_gaps < report.reports.len() {
            truncate_reports(report, with_gaps);
            return true;
        }
    }
    let report_gaps = report
        .reports
        .iter()
        .map(|r| r.not_analysed.len())
        .max()
        .unwrap_or(0);
    let longest = if ordinary > 1 {
        ordinary
    } else {
        tests
            .max(gaps)
            .max(report.diagnostics.len())
            .max(report_gaps)
            .max(with_gaps)
    };
    let totals = &mut report.totals;
    if longest > 1 {
        if matches == longest || (ordinary <= 1 && report_gaps == longest) {
            for (i, r) in report.reports.iter_mut().enumerate() {
                if r.references.len() == longest {
                    trim(
                        &mut r.references,
                        format!("/reports/{i}/references"),
                        totals,
                    );
                } else if ordinary <= 1 && r.not_analysed.len() == longest {
                    trim(
                        &mut r.not_analysed,
                        format!("/reports/{i}/notAnalysed"),
                        totals,
                    );
                }
            }
        } else if ordinary <= 1 && with_gaps == longest {
            truncate_reports(report, with_gaps.div_ceil(2));
        } else if report.changes.len() == longest {
            trim(&mut report.changes, "/changes".into(), totals);
        } else if report.query_outputs.len() == longest {
            trim(&mut report.query_outputs, "/queryOutputs".into(), totals);
        } else if ordinary <= 1 && report.diagnostics.len() == longest {
            trim(&mut report.diagnostics, "/diagnostics".into(), totals);
        } else {
            for (name, side) in std::iter::once(("current", &mut report.current))
                .chain(report.before.as_mut().map(|s| ("before", s)))
            {
                if let Some(sizes) = &mut side.sizes
                    && sizes.objects.len() == longest
                {
                    trim(&mut sizes.objects, format!("/{name}/sizes/objects"), totals);
                    break;
                }
                if side.dependents.len() == longest {
                    side.dependents.sort_by_key(|item| !item.direct);
                    trim(&mut side.dependents, format!("/{name}/dependents"), totals);
                    break;
                }
                if ordinary <= 1 && side.suggested_tests.len() == longest {
                    trim(
                        &mut side.suggested_tests,
                        format!("/{name}/suggestedTests"),
                        totals,
                    );
                    break;
                }
                if ordinary <= 1 && side.not_analysed.len() == longest {
                    trim(
                        &mut side.not_analysed,
                        format!("/{name}/notAnalysed"),
                        totals,
                    );
                    break;
                }
            }
        }
        return true;
    }
    let mut reduced = false;
    for (name, side) in std::iter::once(("current", &mut report.current))
        .chain(report.before.as_mut().map(|s| ("before", s)))
    {
        for item in &mut side.dependents {
            if item.references.len() > 1 {
                trim(
                    &mut item.references,
                    format!("/{name}/dependents/0/references"),
                    totals,
                );
                reduced = true;
            }
        }
        for test in &mut side.suggested_tests {
            if test.references.len() > 1 {
                trim(
                    &mut test.references,
                    format!("/{name}/suggestedTests/0/references"),
                    totals,
                );
                reduced = true;
            }
        }
    }
    reduced
}
