use dax_model::load_tmdl;
use dax_semantics::{FilterEffect, Iteration, Severity, Target, Volatility, bind_model, lookup};
use std::{collections::BTreeMap, fs, path::Path};

fn files(folder: &Path, out: &mut Vec<(String, String)>) {
    let mut paths: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort_by_cached_key(|p| (p.is_dir(), p.clone()));
    for path in paths {
        if path.is_dir() {
            files(&path, out)
        } else if path.extension().is_some_and(|e| e == "tmdl") {
            out.push((
                path.display().to_string(),
                fs::read_to_string(path).unwrap(),
            ));
        }
    }
}

#[test]
#[ignore = "needs the public models: run `python fixtures/fetch.py` first"]
fn public_models() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/corpus");
    let (mut models, mut loaded, mut expressions, mut measures) = (0, 0, 0, 0);
    let (mut references, mut unresolved, mut warnings) = (0, 0, 0);
    let mut calls = 0;
    let mut unknown = BTreeMap::new();
    let mut errors = Vec::new();
    for entry in fs::read_dir(corpus).unwrap() {
        let path = entry.unwrap().path();
        let id = path.file_name().unwrap().to_str().unwrap();
        let mut input = Vec::new();
        files(&path, &mut input);
        let load = load_tmdl(input.iter().map(|(p, t)| (p.as_str(), t.as_str())));
        models += 1;
        loaded += usize::from(!load.has_errors());
        if id == "fuam-core" {
            assert!(!load.has_errors());
            assert!(
                !load
                    .model
                    .tables
                    .iter()
                    .any(|t| t.name.eq_ignore_ascii_case("workspace_monitoring_reports"))
            );
        }
        for body in bind_model(&load.model) {
            expressions += 1;
            measures += usize::from(body.measure.is_some());
            let text = body.expression.text();
            let b = body.bindings;
            let owner = body
                .measure
                .as_ref()
                .map_or("non-measure", |m| m.name.as_str());
            if let Some(d) = b.syntax.diagnostics().next() {
                assert!(
                    matches!(id, "bi-edge" | "bi-tom"),
                    "{id}: {owner}: unexpected syntax recovery {d:?}"
                );
            }
            for r in b.syntax.references(text) {
                references += 1;
                match b.target(r.node).unwrap() {
                    Target::Unresolved => unresolved += 1,
                    Target::Builtin(name) => {
                        calls += 1;
                        let f = lookup(name).unwrap();
                        if f.iteration() == Iteration::Unknown
                            || f.filter_effect() == FilterEffect::Unknown
                            || f.volatility() == Volatility::Unknown
                        {
                            *unknown.entry(*name).or_insert(0) += 1;
                        }
                    }
                    _ => {}
                }
            }
            for d in b.diagnostics {
                let token = &text[d.span];
                if d.severity == Severity::Error {
                    errors.push(format!("{id}: {owner}: {} {token}", d.code));
                } else {
                    warnings += 1;
                    eprintln!("{id}: {owner}: {}", d.message);
                }
            }
        }
    }
    eprintln!(
        "{models} models ({loaded} loaded cleanly), {expressions} expressions ({measures} measures), {references} references ({unresolved} unresolved), {warnings} warnings"
    );
    let remaining = unknown.values().sum::<usize>();
    let mut ranked: Vec<_> = unknown.into_iter().collect();
    ranked.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    eprintln!("{remaining}/{calls} built-in calls with unknown behavior: {ranked:?}");
    assert_eq!(
        (models, loaded, expressions, measures),
        (48, 44, 7034, 5780)
    );
    // Two TMDL lexer fixtures contain whitespace/fence probes instead of
    // DAX. The property fixture's KPI expressions are bare marker strings.
    // FUAM uses the absent table in COUNTROWS and as a qualifier. See README.
    errors.sort();
    assert_eq!(
        errors,
        [
            "bi-edge: both: unknown-name both",
            "bi-edge: common: unknown-name x",
            "bi-edge: commonTab: unknown-name x",
            "bi-edge: crlf: unknown-name a",
            "bi-edge: fenceIn: unknown-name x",
            "bi-edge: fenceLine: unknown-name a",
            "bi-edge: firstIndented: unknown-name x",
            "bi-edge: lead: unknown-name lead",
            "bi-edge: leadNl: unknown-name a",
            "bi-edge: slashes: unknown-name a",
            "bi-edge: tabIn: unknown-name a",
            "bi-edge: trail: unknown-name trail",
            "bi-edge: trailNl2: unknown-name x",
            "bi-edge: trailNl: unknown-name x",
            "bi-edge: trailSpaceLine: unknown-name x",
            "bi-edge: wsLine: unknown-name a",
            "bi-tom-props: non-measure: unknown-name v40TargetExpression",
            "bi-tom-props: non-measure: unknown-name v44StatusExpression",
            "bi-tom-props: non-measure: unknown-name v47TrendExpression",
            "bi-tom: Fence: unknown-name lead",
            "fuam-core: Workspace Monitoring URL: unknown-table workspace_monitoring_reports",
            "fuam-core: Workspace Monitoring URL: unknown-table workspace_monitoring_reports",
        ]
    );
}
