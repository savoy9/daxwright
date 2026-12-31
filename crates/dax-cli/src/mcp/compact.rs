use dax_contract::{
    CompactEngine, CompactQuery, CompactResult, CompactStatus, CompactTestResult, McpResult,
    Outcome, ResultSet, TestIssue, TestSummary, TestVerdict,
    profile::{CompactProfile, CompactSeries, Run, Series},
};

pub(super) fn project(reply: McpResult) -> McpResult {
    let McpResult::Full(mut result) = reply else {
        return reply;
    };
    if let Some(report) = result.tests {
        if let Outcome::Ok { engine: Some(e) }
        | Outcome::Degraded {
            engine: Some(e), ..
        } = &mut result.outcome
        {
            e.queries.clear();
        }
        let mut issues: Vec<_> = report
            .cases
            .into_iter()
            .filter(|c| c.verdict != TestVerdict::Passed)
            .map(|c| TestIssue {
                id: c.id,
                message: c.message,
                verdict: c.verdict,
            })
            .collect();
        issues.sort_by_key(|c| c.verdict != TestVerdict::Failed);
        let failed = issues
            .iter()
            .take_while(|c| c.verdict == TestVerdict::Failed)
            .count();
        return McpResult::Tests(Box::new(CompactTestResult {
            outcome: result.outcome,
            tests: TestSummary {
                source: report.source,
                fixture_defaults: report.fixture_defaults,
                semantics: report.semantics,
                injected_definitions: report.injected_definitions,
                details: (failed > 0).then(|| {
                    "Use select and full: true for actual rows. Keep results out of logs.".into()
                }),
                ran: report.comparisons,
                passed: report.comparisons - failed,
                failed,
                not_run: issues.len() - failed,
                issues,
            },
            diagnostics: result.diagnostics,
            truncated: result.truncated,
        }));
    }
    let (status, report) = match result.outcome {
        Outcome::Ok { engine: Some(e) } => (CompactStatus::Ok, e),
        Outcome::Degraded {
            reason,
            engine: Some(e),
        } => (CompactStatus::Degraded { reason }, e),
        _ => return McpResult::Full(result),
    };
    let mut engine = CompactEngine {
        identity: report.identity,
        fingerprints: report.fingerprints,
        queries: report
            .queries
            .into_iter()
            .map(|q| CompactQuery {
                result_sets: q.result_sets,
            })
            .collect(),
        comparison: report.comparison,
        profile: report.profile.map(|p| {
            Box::new(CompactProfile {
                saving_above_noise: dax_profile::saving_above_noise(&p),
                used: p.ranking.as_ref().map(|_| report.used),
                ranking: p.ranking.map(|mut ranking| {
                    for column in &mut ranking.columns {
                        column.runs.clear();
                    }
                    ranking
                }),
                cache_policy: p.cache_policy,
                baseline: series(p.baseline),
                candidate: p.candidate.map(series),
                saved_ms: p.saved_ms,
                hint: p.hint,
            })
        }),
        finding: report.finding,
        nodes: report.nodes,
    };
    if engine.comparison.is_some() {
        examples(&mut engine);
    }
    McpResult::Compact(Box::new(CompactResult {
        status,
        engine,
        coverage: result.coverage,
        diagnostics: result.diagnostics,
        truncated: result.truncated,
    }))
}

fn series(series: Series) -> CompactSeries {
    let mut summary = CompactSeries {
        median: series.median,
        range_ms: series.range_ms,
        ..Default::default()
    };
    for run in series.runs {
        let Run::Measured {
            top_scans,
            warnings,
            ..
        } = run
        else {
            summary.failed += 1;
            continue;
        };
        summary.measured += 1;
        for warning in warnings {
            if !summary.warnings.contains(&warning) {
                summary.warnings.push(warning);
            }
        }
        summary.slowest_scan = summary
            .slowest_scan
            .into_iter()
            .chain(top_scans)
            .max_by_key(|s| (s.duration_ms, s.cpu_ms));
    }
    if let Some(scan) = &mut summary.slowest_scan {
        scan.query = None;
        scan.query_truncated = false;
        scan.estimated_rows = None;
        scan.estimated_bytes = None;
    }
    summary
}

// Retain both sides of each counterexample, including their original output
// labels. A missing side stays absent, distinct from an engine BLANK.
fn examples(engine: &mut CompactEngine) {
    let original = std::mem::take(&mut engine.queries);
    engine.queries = original
        .iter()
        .map(|_| CompactQuery {
            result_sets: vec![],
        })
        .collect();
    for pair in &mut engine.comparison.as_mut().unwrap().pairs {
        for diff in &mut pair.first_differences {
            let Some(set) = diff.result_set else { continue };
            for (query, index) in [
                (pair.left, &mut diff.left_row),
                (pair.right, &mut diff.right_row),
            ] {
                let Some(row) = index else { continue };
                let source = &original[query].result_sets[set];
                let sets = &mut engine.queries[query].result_sets;
                if sets.len() <= set {
                    sets.resize_with(set + 1, || ResultSet {
                        columns: vec![],
                        rows: vec![],
                    });
                }
                let target = &mut sets[set];
                if target.columns.is_empty() {
                    target.columns.clone_from(&source.columns);
                }
                target.rows.push(source.rows[*row].clone());
                *row = target.rows.len() - 1;
            }
        }
    }
}

pub(super) fn reduce_tests(result: &mut CompactTestResult) -> bool {
    result.truncated = true;
    let tests = &mut result.tests;
    // Keep counts and failures ahead of input inventories. Trim case
    // warnings only if the reduced inventory still doesn't fit.
    if let Some(defaults) = &mut tests.fixture_defaults {
        if !defaults.empty_tables.is_empty() || !defaults.blank_columns.is_empty() {
            defaults
                .empty_tables
                .truncate(defaults.empty_tables.len() / 2);
            halve_names(&mut defaults.blank_columns);
        } else if !defaults.referenced_by.is_empty() {
            halve_names(&mut defaults.referenced_by);
        } else {
            tests.fixture_defaults = None;
        }
        return true;
    }
    if tests.issues.is_empty() {
        return false;
    }
    tests.issues.truncate(tests.issues.len() / 2);
    true
}

fn halve_names(groups: &mut std::collections::BTreeMap<String, Vec<String>>) {
    let mut keep = groups.values().map(Vec::len).sum::<usize>() / 2;
    groups.retain(|_, names| {
        names.truncate(keep);
        keep -= names.len();
        !names.is_empty()
    });
}

/// Reduce only at complete evidence boundaries. A finding's two sides and
/// any supporting proof must stay together; never treat it as an explanation.
pub(super) fn reduce(result: &mut CompactResult) -> bool {
    result.truncated = true;
    let engine = &mut result.engine;
    if let Some(profile) = &mut engine.profile {
        let mut reduced = false;
        for series in std::iter::once(&mut profile.baseline).chain(&mut profile.candidate) {
            if let Some(scan) = &mut series.slowest_scan
                && !scan.columns.is_empty()
            {
                scan.columns.truncate(scan.columns.len() / 2);
                scan.more_columns = true;
                reduced = true;
            }
        }
        return reduced;
    }
    if let Some(comparison) = &mut engine.comparison {
        if comparison
            .pairs
            .iter()
            .all(|p| p.first_differences.len() <= 1)
        {
            return false;
        }
        for pair in &mut comparison.pairs {
            pair.first_differences
                .truncate((pair.first_differences.len() / 2).max(1));
        }
        examples(engine);
        return true;
    }
    if let Some(finding) = &mut engine.finding {
        // An iterator witness is already paired by input tuple. Keep exactly
        // those two complete rows, never the same positional prefix on both sides.
        let (Some(indices), Some(nodes)) = (finding.iteration, &mut engine.nodes) else {
            return false;
        };
        if nodes.len() != 2
            || nodes
                .iter()
                .any(|n| n.replay.as_ref().is_none_or(|r| r.rows.is_none()))
        {
            return false;
        }
        let mut reduced = false;
        for (node, index) in nodes.iter_mut().zip(indices) {
            let replay = node.replay.as_mut().unwrap();
            let rows = &mut engine.queries[replay.query].result_sets[replay.result_set].rows;
            let info = replay.rows.as_mut().unwrap();
            if rows.len() > 1 || !info.skipped.is_empty() {
                *rows = vec![rows.swap_remove(index)];
                info.skipped.clear();
                info.truncated = true;
                reduced = true;
            }
        }
        finding.iteration = Some([0, 0]);
        return reduced;
    }
    let Some(nodes) = &mut engine.nodes else {
        return false;
    };
    if nodes.len() < 2 {
        return false;
    }
    // Preorder means all parents of a retained step are still present.
    nodes.truncate(nodes.len() / 2);
    let mut keep = std::collections::BTreeMap::new();
    for replay in nodes.iter().filter_map(|n| n.replay.as_ref()) {
        let columns = keep
            .entry((replay.query, replay.result_set))
            .or_insert_with(|| Some(std::collections::BTreeSet::new()));
        if let (Some(column), None) = (&replay.column, &replay.rows) {
            if let Some(names) = columns {
                names.insert(column.as_str());
            }
        } else {
            // Iteration evidence needs the whole row, including its keys.
            *columns = None;
        }
    }
    for (q, query) in engine.queries.iter_mut().enumerate() {
        let mut end = 0;
        for (s, set) in query.result_sets.iter_mut().enumerate() {
            let Some(columns) = keep.get(&(q, s)) else {
                set.columns.clear();
                set.rows.clear();
                continue;
            };
            end = s + 1;
            if let Some(names) = columns {
                let selected: Vec<_> = set
                    .columns
                    .iter()
                    .map(|c| names.contains(c.name.as_str()))
                    .collect();
                set.columns.retain(|c| names.contains(c.name.as_str()));
                for row in &mut set.rows {
                    let mut mask = selected.iter();
                    row.retain(|_| mask.next() == Some(&true));
                }
            }
        }
        query.result_sets.truncate(end);
    }
    true
}
