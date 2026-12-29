use dax_contract::matching::MatchReport;
use serde_json::json;
use std::{fs, process::Command};

#[test]
fn compares_all_observations_by_shape_without_pairing_repeats() {
    let root = std::env::temp_dir().join(format!("daxwright-match-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let event = |query: &str, end: &str| {
        json!({"name":"Execute DAX Query", "metrics":{"QueryText":query},
               "start":"2026-01-01T00:00:00.000Z","end":end})
    };
    let original = "DEFINE VAR n=1 EVALUATE ROW(\"Label\", n)";
    let normalized = "// test\n define var amount = (1) evaluate row(\"Label\", amount)";
    let variant = "DEFINE VAR n=2 EVALUATE ROW(\"Label\", n)";
    let left = json!({"model":"A", "events":[
        {"name":"Visual Container","metrics":{"QueryText":original}},
        event(original, "2026-01-01T00:00:00.010Z"),
        event(normalized, "2026-01-01T00:00:00.030Z"),
        event(variant, "2026-01-01T00:00:01.001Z"),
        event(variant, "2025-12-31T23:59:59Z"),
        event("EVALUATE ROW(\"Other\",1)", "2026-01-01T00:00:00.000Z")
    ]});
    let right = json!({"model":"B", "events":[
        event(variant, "2026-01-01T00:00:00.015Z"),
        event(variant, "2026-01-01T00:00:00.020Z"),
        {"name":"Execute DAX Query","metrics":{"QueryText":"EVALUATE T"}}
    ]});
    fs::write(root.join("left.json"), format!("\u{feff}{left}")).unwrap();
    fs::write(root.join("right.json"), right.to_string()).unwrap();
    fs::write(root.join("saved.dax"), original).unwrap();
    fs::write(root.join("bad.dax"), "EVALUATE (").unwrap();
    fs::write(root.join("bad.json"), "{}").unwrap();
    let run = |args: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_daxwright"))
            .current_dir(&root)
            .arg("match")
            .args(args)
            .output()
            .unwrap();
        assert!(out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(code), "{text}");
        assert!(!text.contains("Label") && !text.contains("EVALUATE"));
        text
    };
    let args = ["left.json", "saved.dax", "--against", "right.json"];
    let report: MatchReport = serde_json::from_str(&run(&args, 0)).unwrap();
    assert!(report.paired && report.unavailable.is_empty());
    assert_eq!(report.groups.len(), 3);
    let matched = report.groups.iter().find(|g| g.delta_ms.is_some()).unwrap();
    let a = matched.left.as_ref().unwrap();
    let b = matched.right.as_ref().unwrap();
    assert_eq!((a.count, a.timed, a.median_ms), (5, 3, Some(30.0)));
    assert_eq!((b.count, b.timed, b.median_ms), (2, 2, Some(17.5)));
    assert_eq!(matched.delta_ms, Some(-12.5));
    assert_eq!(a.variants.len(), 2);
    let first = a.variants.values().find(|v| v.len() == 3).unwrap();
    assert_eq!(first[0].event, Some(1));
    assert_eq!((first[2].file, first[2].event), (1, None));
    let text = run(&[&args[..], &["--format", "text"]].concat(), 0);
    for phrase in [
        "not results",
        "left only",
        "right only",
        "delta -12.5 ms",
        "median 0 ms",
        "median unavailable",
    ] {
        assert!(text.contains(phrase), "{text}");
    }
    let single: MatchReport = serde_json::from_str(&run(&["saved.dax", "bad.dax"], 1)).unwrap();
    assert!(!single.paired && single.groups[0].delta_ms.is_none());
    assert_eq!(single.unavailable[0].location.file, 1);
    assert_eq!(single.groups[0].shape, matched.shape);
    assert!(run(&["bad.json"], 2).contains("Performance Analyzer"));
    fs::remove_dir_all(root).unwrap();
}
