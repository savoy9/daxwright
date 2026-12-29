use chrono::DateTime;
use dax_contract::{
    FingerprintSource, InputFingerprint, MATCH_MEANING, Outcome,
    matching::{CaptureSummary, Location, MatchReport, ShapeGroup, Unavailable},
};
use dax_live::Dax;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "Expected match <file|->... [--against <file|->...] [--format json|text].";

pub fn command(args: &[String]) -> ExitCode {
    let mut text = false;
    match run(args, &mut text) {
        Ok(report) => {
            if text {
                print_report(&report);
            } else {
                println!("{}", serde_json::to_string(&report).unwrap());
            }
            ExitCode::from(report.outcome.exit_code())
        }
        Err(reason) => {
            if text {
                println!("refused: {reason}");
            } else {
                println!(
                    "{}",
                    serde_json::to_string(&crate::refused(reason)).unwrap()
                );
            }
            ExitCode::from(2)
        }
    }
}

fn run(mut args: &[String], text: &mut bool) -> Result<MatchReport, String> {
    let mut paths = [Vec::new(), Vec::new()];
    let mut side = 0;
    let mut format_seen = false;
    let mut stdin_seen = false;
    while let [arg, rest @ ..] = args {
        args = rest;
        match arg.as_str() {
            "--format" if !format_seen => {
                let [format, tail @ ..] = rest else {
                    return Err(USAGE.into());
                };
                *text = match format.as_str() {
                    "json" => false,
                    "text" => true,
                    _ => return Err(USAGE.into()),
                };
                format_seen = true;
                args = tail;
            }
            "--against" if side == 0 => side = 1,
            "-" if std::mem::replace(&mut stdin_seen, true) => {
                return Err("Use stdin only once.".into());
            }
            flag if flag.starts_with("--") => return Err(USAGE.into()),
            path => paths[side].push(path),
        }
    }
    if paths[0].is_empty() || paths[side].is_empty() {
        return Err(USAGE.into());
    }
    let mut captures = Captures::default();
    for (side, files) in paths.into_iter().enumerate() {
        for (file, path) in files.into_iter().enumerate() {
            let input = if path == "-" {
                let mut input = String::new();
                io::stdin().read_to_string(&mut input).map(|_| input)
            } else {
                std::fs::read_to_string(path)
            }
            .map_err(|e| format!("{} file {file}: {e}", SIDES[side]))?;
            let input = input.trim_start_matches('\u{feff}');
            let export = Path::new(path)
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("json"))
                || input.trim_start().starts_with('{');
            if export {
                captures.export(side, file, input)?;
            } else {
                captures.add(side, Location { file, event: None }, Some(input), None);
            }
        }
    }
    Ok(captures.report(side == 1))
}

const SIDES: [&str; 2] = ["left", "right"];

#[derive(Deserialize)]
struct Export {
    events: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    name: String,
    metrics: Option<serde_json::Value>,
    start: Option<String>,
    end: Option<String>,
}

impl Event {
    fn duration_ms(&self) -> Option<f64> {
        let start = DateTime::parse_from_rfc3339(self.start.as_ref()?).ok()?;
        let end = DateTime::parse_from_rfc3339(self.end.as_ref()?).ok()?;
        let elapsed = (end - start).to_std().ok()?;
        Some(elapsed.as_nanos() as f64 / 1_000_000.0)
    }
}

#[derive(Default)]
struct Samples {
    variants: BTreeMap<String, Vec<Location>>,
    durations: Vec<f64>,
}

impl Samples {
    fn summarize(mut self) -> Option<CaptureSummary> {
        if self.variants.is_empty() {
            return None;
        }
        self.durations.sort_unstable_by(f64::total_cmp);
        let timed = self.durations.len();
        let median_ms = (timed > 0)
            .then(|| self.durations[(timed - 1) / 2].midpoint(self.durations[timed / 2]));
        Some(CaptureSummary {
            count: self.variants.values().map(Vec::len).sum(),
            timed,
            median_ms,
            variants: self.variants,
        })
    }
}

#[derive(Default)]
struct Captures {
    groups: BTreeMap<(u8, String), [Samples; 2]>,
    unavailable: Vec<Unavailable>,
}

impl Captures {
    fn export(&mut self, side: usize, file: usize, input: &str) -> Result<(), String> {
        let export: Export = serde_json::from_str(input).map_err(|e| {
            format!(
                "{} file {file}: expected a Performance Analyzer export (line {}, column {}).",
                SIDES[side],
                e.line(),
                e.column()
            )
        })?;
        for (index, event) in export.events.into_iter().enumerate() {
            if event.name == "Execute DAX Query" {
                let query = event.metrics.as_ref().and_then(|m| m["QueryText"].as_str());
                self.add(
                    side,
                    Location {
                        file,
                        event: Some(index),
                    },
                    query,
                    event.duration_ms(),
                );
            }
        }
        Ok(())
    }

    fn add(&mut self, side: usize, location: Location, query: Option<&str>, duration: Option<f64>) {
        let ids = match query {
            Some(text) => Dax::Query(text).fingerprint(),
            None => InputFingerprint::Unavailable {
                unavailable: "Missing query text.".into(),
            },
        };
        match ids {
            InputFingerprint::Available {
                version,
                shape,
                exact,
                ..
            } => {
                let samples = &mut self.groups.entry((version, shape)).or_default()[side];
                samples.variants.entry(exact).or_default().push(location);
                samples.durations.extend(duration);
            }
            InputFingerprint::Unavailable { unavailable } => self.unavailable.push(Unavailable {
                side: SIDES[side].into(),
                location,
                reason: unavailable,
            }),
        }
    }

    fn report(self, paired: bool) -> MatchReport {
        let groups = self
            .groups
            .into_iter()
            .map(|((version, shape), [left, right])| {
                let left = left.summarize();
                let right = right.summarize();
                let delta_ms = left
                    .as_ref()
                    .and_then(|l| l.median_ms)
                    .zip(right.as_ref().and_then(|r| r.median_ms))
                    .map(|(a, b)| b - a);
                ShapeGroup {
                    version,
                    shape,
                    left,
                    right,
                    delta_ms,
                }
            })
            .collect();
        MatchReport {
            outcome: if self.unavailable.is_empty() {
                Outcome::Ok { engine: None }
            } else {
                Outcome::Degraded {
                    reason: "Some queries have no IDs and are listed separately.".into(),
                    engine: None,
                }
            },
            diagnostics: Vec::new(),
            truncated: false,
            meaning: MATCH_MEANING.into(),
            source_kind: FingerprintSource::Query,
            paired,
            groups,
            unavailable: self.unavailable,
        }
    }
}

fn location(loc: &Location) -> String {
    match loc.event {
        Some(event) => format!("{}:{event}", loc.file),
        None => loc.file.to_string(),
    }
}

fn print_report(report: &MatchReport) {
    if let Outcome::Degraded { reason, .. } = &report.outcome {
        println!("degraded: {reason}");
    }
    println!("Query shapes: {}. {}", report.groups.len(), report.meaning);
    for group in &report.groups {
        let status = match (&group.left, &group.right) {
            _ if !report.paired => "",
            (Some(_), Some(_)) => " matched",
            (Some(_), None) => " left only",
            _ => " right only",
        };
        print!("v{} shape {}{status}", group.version, group.shape);
        if let Some(delta) = group.delta_ms {
            print!("  delta {delta:+} ms (right - left)");
        }
        println!();
        for (side, summary) in [("left", &group.left), ("right", &group.right)] {
            let Some(summary) = summary else { continue };
            let median = summary
                .median_ms
                .map_or_else(|| "unavailable".into(), |ms| format!("{ms} ms"));
            println!(
                "  {side}: {}/{} timed, median {median}",
                summary.timed, summary.count
            );
            for (exact, locations) in &summary.variants {
                let refs = locations
                    .iter()
                    .map(location)
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("    exact {exact} at {refs}");
            }
        }
    }
    for item in &report.unavailable {
        println!(
            "{} {} unavailable: {}",
            item.side,
            location(&item.location),
            item.reason
        );
    }
}
