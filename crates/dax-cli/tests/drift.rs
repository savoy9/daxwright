#![cfg(feature = "live-tests")]

use dax_contract::{Cell, CommandResult, Identity, Outcome, profile::Cache};
use dax_live::{
    Cancellation, Dax, Execution, ServiceCache,
    drift::{Change, during},
};
use dax_test::suite::{Config, Location, Mode, Run, Suite};

const QUERY: &str = r#"EVALUATE ROW("v", [Caller])"#;
const TABLE: &str = "table T
	measure Base = 9
	measure Caller = [Base] + 1
	column K
		dataType: int64
		sourceColumn: K
	partition T = m
		mode: import
		source = #table(type table [K=Int64.Type], {{1}})";

fn config() -> Config {
    Config {
        target: Some(Location::Hosted),
        workspace: Some(std::env::var("DAX_WORKSPACE").unwrap()),
        model: Some(std::env::var("DAX_MODEL").unwrap()),
        ..Default::default()
    }
}

fn edits() -> dax_model::Load {
    dax_model::load_tmdl([
        ("model.tmdl", "model Model\n\tculture: en-US"),
        ("T.tmdl", TABLE),
    ])
}

fn check(run: impl Fn() -> CommandResult, reason: &str, debug: bool) -> dax_contract::EngineReport {
    let good = during(Change::Refresh, &run);
    let report = match good.outcome {
        Outcome::Ok {
            engine: Some(report),
        }
        | Outcome::Degraded {
            engine: Some(report),
            ..
        } => report,
        Outcome::Refused { reason, .. } => panic!("refused refresh: {reason}"),
        _ => panic!("missing engine report"),
    };
    let out = during(Change::Measure, run);
    let Outcome::Refused {
        reason: actual,
        engine: Some(usage),
    } = out.outcome
    else {
        panic!("published a result despite a measure change");
    };
    assert_eq!(actual, reason);
    assert_eq!(usage.used.queries, report.used.queries);
    assert!(usage.profile.is_none());
    if debug {
        assert!(out.diagnostics.iter().any(|d| d.code == "probe-snapshot"));
        assert!(usage.nodes.iter().flatten().all(|n| n.replay.is_none()));
    } else {
        assert!(usage.queries.is_none());
    }
    if let Some(tests) = out.tests {
        assert!(tests.cases.iter().all(|case| case.query.is_none()));
    }
    report
}

#[test]
#[ignore = "requires the synthetic service model and trace permissions"]
fn edited_profile_refuses_changed_measure() {
    let config = config();
    let target = config.dev_model().unwrap();
    let cache = ServiceCache::default();
    let edits = edits();
    let profile = |edits| {
        dax_profile::profile_with_cache(
            target,
            dax_profile::Request {
                parameters: &Default::default(),
                query: QUERY,
                edits,
                comparison: dax_profile::Comparison::Single,
                runs: 1,
                cache: Cache::Warm,
                details: false,
            },
            dax_profile::DEFAULT_BUDGET,
            Cancellation::default(),
            Some(&cache),
        )
    };
    let plain = during(Change::NoModel, || profile(None));
    assert!(matches!(plain.outcome, Outcome::Ok { .. }));
    let report = check(
        || profile(Some(&edits)),
        "The model changed during the profile. Run the profile again.",
        false,
    );
    assert_eq!(report.used.queries, 2);
    assert!(report.profile.is_some());
    cache.close().unwrap();
}

#[test]
#[ignore = "requires the synthetic service model"]
fn edited_run_refuses_changed_measure() {
    let config = config();
    let target = config.dev_model().unwrap();
    let cache = ServiceCache::default();
    let edits = edits();
    let plain = during(Change::NoModel, || {
        dax_live::run(
            Execution::from(target).reuse_service(&cache),
            Dax::Query(QUERY),
            None,
            dax_live::DEFAULT_BUDGET,
        )
    });
    assert!(matches!(plain.outcome, Outcome::Ok { .. }));
    for pooled in [false, true] {
        let report = check(
            || {
                let execution = Execution::from(target);
                dax_live::run(
                    if pooled {
                        execution.reuse_service(&cache)
                    } else {
                        execution
                    },
                    Dax::Query(QUERY),
                    Some(&edits),
                    dax_live::DEFAULT_BUDGET,
                )
            },
            "The model changed during the run. Run the query again.",
            false,
        );
        assert_eq!(
            report.queries[0].result_sets[0].rows[0],
            [dax_contract::Value::Integer(10)]
        );
    }
    cache.close().unwrap();
}

#[test]
#[ignore = "requires the synthetic service model"]
fn debug_checks_measure_after_versioned_replays_and_listing() {
    let config = config();
    let target = config.dev_model().unwrap();
    let cache = ServiceCache::default();
    let execution = || Execution::from(target).reuse_service(&cache);
    let cell = Cell {
        result_set: 0,
        column: "[v]".into(),
        row: Default::default(),
    };
    let budget = dax_debug::EXPLAIN_BUDGET;
    let probe = |path| dax_debug::probe(execution(), QUERY, &cell, path, None, budget);
    let changed = "The model changed during the probe. Run the probe again.";
    let nodes = check(|| probe(None), changed, true).nodes.unwrap();
    check(|| probe(Some(&nodes[0].path)), changed, true);
    let replay = "The model changed during replay.";
    check(
        || dax_debug::explain(execution(), QUERY, &cell, None, None, budget),
        replay,
        true,
    );
    check(
        || {
            dax_debug::why_blank(
                execution(),
                r#"EVALUATE ROW("v", DIVIDE(1,0))"#,
                &cell,
                None,
                budget,
            )
        },
        replay,
        true,
    );
    check(
        || dax_debug::diverge(execution(), &pair(QUERY, QUERY), Some(&cell), budget),
        replay,
        true,
    );
    cache.close().unwrap();
}

fn pair<'a>(left: &'a str, right: &'a str) -> dax_test::Request<'a> {
    dax_test::Request {
        left,
        candidate: dax_test::Candidate::Expression(right),
        columns: vec![],
        filters: vec![],
        query: None,
        tolerance: 0.0,
    }
}

#[test]
#[ignore = "requires the synthetic service model"]
fn fixture_schema_survives_the_switch_from_readback_to_case_session() {
    let config = config();
    let target = config.dev_model().unwrap();
    let changed = "Fixture changed after readback.";
    let start_cases = || {
        let mut runner = dax_live::Runner::new(dax_test::DEFAULT_BUDGET);
        let mut schema = runner.preflight(&Execution::from(target), |owner| {
            owner.with_catalog(target, |r, s, _| r.replays(s, changed))
        })?;
        runner.with_catalog(target, |r, s, _| schema.check(r, s))
    };
    during(Change::Refresh, start_cases).unwrap();
    assert_eq!(during(Change::Measure, start_cases).unwrap_err(), changed);
}

#[test]
#[ignore = "requires the synthetic service model"]
fn comparisons_and_suites_discard_results_on_measure_change() {
    let config = config();
    let target = config.dev_model().unwrap();
    let cache = ServiceCache::default();
    let execution = || Execution::from(target).reuse_service(&cache);
    let budget = dax_test::DEFAULT_BUDGET;
    for right in ["[Base]", "[Caller]"] {
        check(
            || dax_test::equiv(execution(), &pair("[Base]", right), budget),
            "The model changed during the comparison. Run the comparison again.",
            false,
        );
    }
    let text = r#"{"cases":[{"id":"edited","kind":"dev model","input":{"measure":{"name":"[Caller]"}},"expect":{"value":{"kind":"integer","value":"10"}}}]}"#;
    let edits = edits();
    let changed = "The model changed during the test run. Run the suite again.";
    check(
        || Suite::run_existing(text, &[], execution(), Some(&edits), budget).unwrap(),
        changed,
        false,
    );
    let suite = Suite::parse(text, &edits, &[]).unwrap();
    check(
        || {
            suite
                .run(Run {
                    config: &config,
                    folder: std::path::Path::new("."),
                    base: &edits,
                    cancellation: Cancellation::default(),
                    fixtures: None,
                    edits: Some(&edits),
                    identity: Identity {
                        roles: vec![],
                        user: None,
                    },
                    budget,
                    mode: Mode::Test,
                })
                .unwrap()
                .0
        },
        changed,
        false,
    );
    cache.close().unwrap();
}

#[test]
#[ignore = "requires the synthetic service model"]
fn metadata_only_load_checks_measure_changes() {
    let config = config();
    let target = config.dev_model().unwrap();
    let cache = ServiceCache::default();
    for pooled in [false, true] {
        let load = || {
            if pooled {
                dax_live::Runner::new(dax_live::DEFAULT_BUDGET)
                    .load(Execution::from(target).reuse_service(&cache))
            } else {
                target.load()
            }
        };
        during(Change::Refresh, load).unwrap();
        assert!(
            during(Change::Measure, load)
                .err()
                .unwrap()
                .contains("model changed")
        );
    }
    cache.close().unwrap();
}
