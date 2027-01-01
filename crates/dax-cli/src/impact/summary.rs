use dax_contract::Outcome;
use dax_contract::impact::{Analysis, HeaderChange, ImpactReport, Object, QueryOutput};
use dax_semantics::impact::ReferenceIndex;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

const LIMIT: usize = 10;

// Model names, paths and diagnostics are data, not Markdown.
fn code(text: &str) -> String {
    let mut chars = text.chars();
    let mut value: String = chars
        .by_ref()
        .take(96)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        value.push_str("...");
    }
    if value.contains('`') || value.is_empty() {
        let fence = "`".repeat(value.matches('`').count() + 1);
        format!("{fence} {value} {fence}")
    } else {
        format!("`{value}`")
    }
}

fn object(o: &Object) -> String {
    let name = match &o.table {
        Some(table) => format!(
            "'{}'[{}]",
            table.replace('\'', "''"),
            o.name.replace(']', "]]")
        ),
        None => o.name.clone(),
    };
    format!("{} {}", o.kind, code(&name))
}

fn list(total: usize, items: impl Iterator<Item = String>, limit: usize) -> String {
    let mut names = items.take(limit).collect::<Vec<_>>();
    if total > names.len() {
        names.push(format!("{} more", total - names.len()));
    }
    names.join(", ")
}

#[derive(Default)]
struct Counts {
    direct: usize,
    indirect: usize,
}

impl Counts {
    fn count(&mut self, direct: bool) {
        if direct {
            self.direct += 1;
        } else {
            self.indirect += 1;
        }
    }

    fn row(&self, out: &mut String, label: &str) {
        writeln!(out, "| {label} | {} | {} |", self.direct, self.indirect).unwrap();
    }
}

pub(super) fn side(out: &mut String, label: &str, analysis: &Analysis, index: &ReferenceIndex<'_>) {
    let direct = analysis.dependents.iter().filter(|d| d.direct);
    let n = direct.clone().count();
    writeln!(
        out,
        "\n**{label} dependents:** {n} direct, {} indirect.",
        analysis.dependents.len() - n
    )
    .unwrap();
    if !analysis.dependents.is_empty() {
        breakdown(out, analysis);
    }
    out.push('\n');
    if n > 0 {
        writeln!(
            out,
            "- **Direct:** {}",
            list(n, direct.map(|d| object(&d.object)), LIMIT)
        )
        .unwrap();
    }
    if let Some(sizes) = &analysis.sizes {
        let date = code(sizes.exported_at.as_deref().unwrap_or("unknown date"));
        writeln!(
            out,
            "- VPAX column storage ({date}): {}",
            if sizes.objects.is_empty() {
                "no affected tables or columns".into()
            } else {
                list(
                    sizes.objects.len(),
                    sizes.objects.iter().map(|item| {
                        let bytes = item
                            .bytes
                            .map_or_else(|| "unknown".into(), |n| format!("{n} bytes"));
                        format!("{}: {bytes}", object(&item.object))
                    }),
                    LIMIT,
                )
            }
        )
        .unwrap();
    }
    let mut reasons = BTreeMap::new();
    let mut expressions = 0;
    for gaps in index.expression_gaps() {
        expressions += 1;
        for reason in gaps.iter().map(|g| &g.reason).collect::<BTreeSet<_>>() {
            *reasons.entry(reason).or_insert(0) += 1;
        }
    }
    writeln!(out, "- Expressions not fully analysed: {expressions}").unwrap();
    if analysis.external_references > 0 {
        writeln!(
            out,
            "- Deploy-time references: {}",
            analysis.external_references
        )
        .unwrap();
    }
    let mut reasons: Vec<_> = reasons.into_iter().collect();
    reasons.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (reason, count) in reasons.iter().take(LIMIT) {
        writeln!(out, "  - {count}: {}", code(reason)).unwrap();
    }
    if reasons.len() > LIMIT {
        writeln!(out, "  - {} more reasons", reasons.len() - LIMIT).unwrap();
    }
    let endpoints = analysis
        .not_analysed
        .iter()
        .filter(|g| g.object.kind == "relationship")
        .count();
    if endpoints > 0 {
        writeln!(
            out,
            "- Missing or unresolved relationship endpoints: {endpoints}"
        )
        .unwrap();
    }
}

fn breakdown(out: &mut String, analysis: &Analysis) {
    let mut kinds = BTreeMap::<_, Counts>::new();
    let mut tables = BTreeMap::<_, Counts>::new();
    let mut no_table = Counts::default();
    for d in &analysis.dependents {
        let o = &d.object;
        kinds.entry(&o.kind).or_default().count(d.direct);
        let table = match o.kind.as_str() {
            "table" => Some(&o.name),
            _ => o.table.as_ref(),
        };
        match table {
            Some(name) => tables.entry(name).or_default().count(d.direct),
            None => no_table.count(d.direct),
        }
    }
    out.push_str("\n| Dependents | Direct | Indirect |\n|---|---:|---:|\n");
    for (kind, counts) in kinds {
        counts.row(out, &format!("Kind: {kind}"));
    }
    let mut tables: Vec<_> = tables.into_iter().collect();
    tables.sort_by_key(|(_, c)| std::cmp::Reverse(c.direct + c.indirect));
    for (name, counts) in tables.iter().take(LIMIT) {
        counts.row(out, &format!("Table: {}", code(name).replace('|', "\\|")));
    }
    if tables.len() > LIMIT {
        let mut rest = Counts::default();
        for (_, c) in &tables[LIMIT..] {
            rest.direct += c.direct;
            rest.indirect += c.indirect;
        }
        rest.row(out, &format!("{} other tables", tables.len() - LIMIT));
    }
    if no_table.direct + no_table.indirect > 0 {
        no_table.row(out, "No table");
    }
}

pub(super) fn refused(reason: &str) -> String {
    format!(
        "**Impact refused:** {} See `--format json` for details.\n",
        code(reason)
    )
}

pub(super) fn render(report: &ImpactReport, sides: &str) -> String {
    if let Outcome::Refused { reason, .. } = &report.outcome {
        return refused(reason);
    }
    let target = match &report.selected {
        Some(o) => object(o),
        None => format!("model comparison ({} changes)", report.changes.len()),
    };
    let mut out = format!("### Impact: {target}\n");
    if let Some(check) = &report.growth {
        writeln!(
            out,
            "\n**VPAX growth limit: {} bytes** ({} over limit, {} unknown)\n",
            check.limit_bytes,
            check.exceeded.len(),
            check.unknown.len()
        )
        .unwrap();
        for item in check.exceeded.iter().take(LIMIT) {
            writeln!(
                out,
                "- {}: +{} bytes ({} to {})",
                object(&item.object),
                item.growth_bytes,
                item.before_bytes,
                item.current_bytes
            )
            .unwrap();
        }
        if check.exceeded.len() > LIMIT {
            writeln!(out, "- {} more over limit", check.exceeded.len() - LIMIT).unwrap();
        }
        if !check.unknown.is_empty() {
            writeln!(
                out,
                "- Incomplete sizes: {}",
                list(check.unknown.len(), check.unknown.iter().map(object), LIMIT)
            )
            .unwrap();
        }
    }
    if super::has_gaps(
        &report.current,
        report.before.as_ref(),
        &report.query_outputs,
        &report.reports,
    ) {
        out.push_str("\n**Incomplete analysis. These results are a minimum.**\n");
    }
    out.push_str(sides);
    for search in &report.reports {
        let file = |path: &str| {
            let relative = Path::new(path)
                .strip_prefix(&search.path)
                .ok()
                .and_then(Path::to_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(path);
            code(relative)
        };
        writeln!(
            out,
            "\n**PBIR {}:** files read: {}, references: {}, gaps: {}\n",
            code(&search.path),
            search.files,
            search.references.len(),
            search.not_analysed.len()
        )
        .unwrap();
        for hit in search.references.iter().take(LIMIT) {
            write!(out, "- {}", object(&hit.target)).unwrap();
            if let Some(level) = &hit.level {
                write!(out, ", level {}", code(level)).unwrap();
            }
            if let Some(cause) = &hit.affected_by {
                write!(out, " via {}", object(cause)).unwrap();
            }
            for (label, value) in [
                ("page", &hit.page),
                ("visual", &hit.visual),
                ("report measure", &hit.report_measure),
            ] {
                if let Some(value) = value {
                    write!(out, ", {label} {}", code(value)).unwrap();
                }
            }
            writeln!(out, " in {}", file(&hit.path)).unwrap();
        }
        for gap in search.not_analysed.iter().take(LIMIT) {
            writeln!(
                out,
                "- Not fully analysed: {}: {}",
                file(&gap.path),
                code(&gap.reason)
            )
            .unwrap();
        }
        for (label, count) in [
            ("references", search.references.len()),
            ("gaps", search.not_analysed.len()),
        ] {
            if count > LIMIT {
                writeln!(out, "- {} more {label}", count - LIMIT).unwrap();
            }
        }
    }
    if report.test_suites > 0 {
        suggested_tests(&mut out, report);
    }
    if report.before.is_some() && report.query_files > 0 {
        query_headers(&mut out, &report.query_outputs);
    }
    write!(out, "\n{}", report.scope).unwrap();
    if report.query_files > 0 {
        write!(out, " Query files: {}.", report.query_files).unwrap();
    }
    if report.test_suites > 0 {
        write!(out, " Test suites: {}.", report.test_suites).unwrap();
    }
    out.push_str(" Full details: `--format json`.\n");
    out
}

fn suggested_tests(out: &mut String, report: &ImpactReport) {
    let mut tests = BTreeMap::new();
    for side in std::iter::once(&report.current).chain(&report.before) {
        for test in &side.suggested_tests {
            *tests.entry((&test.suite, &test.id)).or_insert(false) |= test.not_analysed.is_some();
        }
    }
    let incomplete = tests.values().filter(|&&v| v).count();
    writeln!(
        out,
        "\n**Suggested tests:** {} ({incomplete} not fully analysed)\n",
        tests.len()
    )
    .unwrap();
    for ((suite, id), partial) in tests.iter().take(LIMIT) {
        let note = if *partial { " (incomplete)" } else { "" };
        writeln!(out, "- {}: {}{note}", code(suite), code(id)).unwrap();
    }
    if tests.len() > LIMIT {
        writeln!(out, "- {} more tests", tests.len() - LIMIT).unwrap();
    }
}

fn query_headers(out: &mut String, outputs: &[QueryOutput]) {
    let unknown = outputs
        .iter()
        .filter(|q| matches!(q.change, HeaderChange::Unknown { .. }))
        .count();
    writeln!(
        out,
        "\n**Query headers:** {} changed result sets, {unknown} unknown\n",
        outputs.len() - unknown
    )
    .unwrap();
    for q in outputs.iter().take(LIMIT) {
        write!(out, "- {} (result set {}): ", code(&q.path), q.result_set).unwrap();
        match &q.change {
            HeaderChange::Changed { removed, added } => {
                let mut parts = Vec::new();
                for (label, headers) in [("removed", removed), ("added", added)] {
                    if !headers.is_empty() {
                        let names = list(headers.len(), headers.iter().map(|s| code(s)), 3);
                        parts.push(format!("{label} {names}"));
                    }
                }
                out.push_str(&parts.join("; "));
            }
            HeaderChange::Unknown { .. } => out.push_str("unknown"),
        }
        out.push('\n');
    }
    if outputs.len() > LIMIT {
        writeln!(out, "- {} more result sets", outputs.len() - LIMIT).unwrap();
    }
}
