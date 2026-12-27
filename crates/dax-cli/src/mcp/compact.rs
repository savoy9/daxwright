use dax_contract::{
    CompactEngine, CompactQuery, CompactResult, CompactStatus, McpResult, Outcome, ResultSet,
};

pub(super) fn project(reply: McpResult) -> McpResult {
    let McpResult::Full(result) = reply else {
        return reply;
    };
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
        queries: report
            .queries
            .into_iter()
            .map(|q| CompactQuery {
                result_sets: q.result_sets,
            })
            .collect(),
        comparison: report.comparison,
        finding: report.finding,
        nodes: report.nodes,
    };
    if engine.comparison.is_some() {
        examples(&mut engine);
    }
    McpResult::Compact(Box::new(CompactResult {
        status,
        engine,
        diagnostics: result.diagnostics,
        truncated: result.truncated,
    }))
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

/// Reduce only at complete evidence boundaries. A finding's two sides and
/// any supporting proof must stay together; never treat it as an explanation.
pub(super) fn reduce(result: &mut CompactResult) -> bool {
    result.truncated = true;
    let engine = &mut result.engine;
    if let Some(comparison) = &mut engine.comparison {
        if comparison
            .pairs
            .iter()
            .all(|p| p.first_differences.is_empty())
        {
            return false;
        }
        for pair in &mut comparison.pairs {
            pair.first_differences
                .truncate(pair.first_differences.len() / 2);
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
    let mut keep = vec![false; engine.queries.len()];
    for replay in nodes.iter().filter_map(|n| n.replay.as_ref()) {
        keep[replay.query] = true;
    }
    for (q, keep) in engine.queries.iter_mut().zip(keep) {
        if !keep {
            q.result_sets.clear();
        }
    }
    true
}
