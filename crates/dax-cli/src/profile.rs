use crate::{USAGE, execution_model};
use dax_contract::{CommandResult, profile::Cache};
use dax_live::Target;
use dax_profile::{Comparison, DEFAULT_BUDGET, Request};
use std::{
    io::{self, Read},
    path::Path,
};

pub fn cleanup_fixture(id: &str) -> Result<CommandResult, String> {
    let runner = dax_live::Runner::new(dax_contract::Budget {
        queries: 0,
        rows: 0,
        time_ms: 120_000,
    });
    dax_test::suite::cleanup(id)?;
    let mut result = runner.finish(Ok(()));
    if let dax_contract::Outcome::Ok {
        engine: Some(report),
    } = &mut result.outcome
    {
        report.cleanup = Some(Box::new(dax_contract::profile::Cleanup {
            models: Some(dax_contract::profile::ModelCleanup {
                confirmed_absent: vec![id.to_owned()],
            }),
            ..Default::default()
        }));
    }
    Ok(result)
}

pub fn run(
    command: &str,
    target: Target<'_>,
    mut args: &[String],
) -> Result<CommandResult, String> {
    let profile = command == "profile";
    let mut query = None;
    let mut parameters = dax_live::Parameters::default();
    let mut edits = None;
    let mut comparison = None;
    let mut runs = None;
    let mut id = None;
    let mut cache = Cache::Warm;
    let mut details = false;
    let mut budget = DEFAULT_BUDGET;
    let mut seen = std::collections::HashSet::new();
    let mut stdin_used = false;
    let mut read = |text: &str| -> Result<String, String> {
        if text != "-" {
            return Ok(text.to_owned());
        }
        if stdin_used {
            return Err("Use stdin for only one query.".into());
        }
        stdin_used = true;
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|_| "Cannot read DAX from stdin.")?;
        Ok(text)
    };
    let mut other = None;
    while let [flag, tail @ ..] = args {
        if !seen.insert(flag) {
            return Err(USAGE.into());
        }
        if matches!(flag.as_str(), "--role" | "--as-user") {
            return Err(
                "Engine traces are unavailable under View As (--role or --as-user).".into(),
            );
        }
        if profile && flag == "--clear-cache" {
            cache = Cache::Cold;
            args = tail;
            continue;
        }
        if profile && flag == "--details" {
            details = true;
            args = tail;
            continue;
        }
        if profile && flag == "--rank" && comparison.is_none() {
            comparison = Some(Comparison::Rank);
            args = tail;
            continue;
        }
        let [value, rest @ ..] = tail else {
            return Err(USAGE.into());
        };
        if value.starts_with("--") && !matches!(flag.as_str(), "--query" | "--compare") {
            return Err(USAGE.into());
        }
        args = rest;
        let positive = || {
            value
                .parse::<std::num::NonZeroU32>()
                .map(|n| n.get())
                .map_err(|_| format!("Expected a positive integer for {flag}."))
        };
        match flag.as_str() {
            "--timeout-ms" => budget.time_ms = positive()?,
            "--id" if !profile => id = Some(value.as_str()),
            _ if !profile => return Err(USAGE.into()),
            "--max-queries" => budget.queries = positive()?,
            "--max-rows" => budget.rows = positive()?,
            "--runs" => runs = Some(positive()?),
            "--parameters" => parameters = crate::parameters(value)?,
            "--query" if query.is_none() => query = Some(read(value)?),
            "--file" if query.is_none() => query = Some(crate::read_query(Path::new(value))?),
            "--edits" => edits = Some(Path::new(value)),
            "--without" if comparison.is_none() => comparison = Some(Comparison::Without(value)),
            "--compare" if other.is_none() => other = Some(read(value)?),
            "--compare-file" if other.is_none() => {
                other = Some(crate::read_query(Path::new(value))?)
            }
            "--equiv" if comparison.is_none() => {
                let right = if let [right, rest @ ..] = args
                    && !right.starts_with("--")
                {
                    args = rest;
                    Some(right.as_str())
                } else {
                    None
                };
                comparison = Some(Comparison::Equiv { left: value, right });
            }
            _ => return Err(USAGE.into()),
        }
    }
    if !profile {
        return Ok(dax_profile::cleanup(target, id, budget.time_ms));
    }
    if let Some(text) = &other
        && comparison.replace(Comparison::Query(text)).is_some()
    {
        return Err(USAGE.into());
    }
    let edits = edits.map(execution_model).transpose()?;
    let comparison = comparison.unwrap_or(Comparison::Single);
    let request = Request {
        query: query.as_deref().ok_or(USAGE)?,
        parameters: &parameters,
        edits: edits.as_ref(),
        comparison,
        runs: runs.unwrap_or_else(|| comparison.default_runs()),
        cache,
        details,
    };
    Ok(dax_profile::profile(target, request, budget))
}
