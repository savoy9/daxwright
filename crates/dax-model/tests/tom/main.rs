//! Compare the typed projection, not a second reading of the syntax tree.

use dax_model::{Severity, facts, load_tmdl};
use facts::Facts;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Oracle {
    ok: bool,
    #[serde(default)]
    facts: Facts,
    #[serde(default)]
    model: Facts,
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn json<T: for<'de> Deserialize<'de>>(path: &str) -> T {
    serde_json::from_slice(&fs::read(fixtures().join(path)).unwrap()).unwrap()
}

fn files(folder: &Path) -> Vec<(String, String)> {
    let mut entries: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    let (dirs, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|p| p.is_dir());
    files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "tmdl"))
        .map(|f| (f.display().to_string(), fs::read_to_string(f).unwrap()))
        .chain(dirs.iter().flat_map(|p| self::files(p)))
        .collect()
}

fn check(id: &str, files: Vec<(String, String)>, oracle: Oracle, digest: bool) {
    let load = load_tmdl(
        files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str())),
    );
    if !oracle.ok {
        assert!(load.has_errors(), "{id}: TOM rejected this, we did not");
        let expected = match id {
            "bi-tom" => "compatibility-level",
            "bi-edge" => "invalid-name",
            "query-capacity" => "unreadable-line",
            "smv-contoso" => "unquoted-name",
            "expr-first-ws-prefix" | "expr-later-1level" => "unknown-keyword",
            "ref-name" => "invalid-ref",
            "i18-bad-rel-target" => "invalid-relationship-target",
            _ => return,
        };
        assert!(
            load.diagnostics
                .iter()
                .any(|d| d.code == expected && d.severity == Severity::Error),
            "{id}: expected {expected}, got {:?}",
            load.diagnostics
        );
        return;
    }
    // TOM consumes the rest of the document as an expression. dax-tmdl reports
    // the unclosed fence and resumes at the next declaration instead.
    if matches!(id, "fence-close-tail" | "i01-unterminated-fence") {
        assert!(
            load.diagnostics
                .iter()
                .any(|d| d.code == "unterminated-fence" && d.severity == Severity::Error)
        );
        return;
    }
    assert!(
        !load.has_errors(),
        "{id}: {:?}",
        &load.diagnostics[..load.diagnostics.len().min(5)]
    );
    let mut expected = oracle.facts;
    expected.retain(|key, _| {
        !matches!(
            key.split('|').next(),
            Some("annotation" | "expression" | "culture" | "perspective")
        )
    });
    for (key, fields) in oracle.model {
        expected.entry(key).or_default().extend(fields);
    }
    // The TOM snapshots predate escaped paths. Render just the compound
    // names in their original notation, never expressions or descriptions.
    let unescape = |s: &str| s.replace("~2", "=").replace("~1", "|").replace("~0", "~");
    let mut actual = Facts::new();
    for (key, mut fields) in facts::extract(&load.model).unwrap() {
        let key = if key.matches('|').count() > 1 {
            unescape(&key)
        } else {
            key
        };
        for field in ["from", "to", "keys", "calculatedTableColumns", "levels"] {
            if let Some(s) = fields.get_mut(field) {
                *s = unescape(s);
            }
        }
        if key == "order|tables"
            && let Some(s) = fields.get_mut("value")
        {
            *s = unescape(s);
        }
        assert!(
            actual.insert(key, fields).is_none(),
            "{id}: ambiguous TOM key"
        );
    }
    if digest {
        for v in actual
            .values_mut()
            .flat_map(|f| f.values_mut())
            .filter(|v| v.len() > 80)
        {
            *v = format!("sha256:{}:{:x}", v.len(), Sha256::digest(v.as_bytes()));
        }
    }
    for (key, fields) in &expected {
        assert_eq!(actual.get(key), Some(fields), "{id}: {key}");
    }
    for key in actual.keys() {
        assert!(expected.contains_key(key), "{id}: extra {key}");
    }
}

#[test]
fn hand_models() {
    let mut oracle: BTreeMap<String, Oracle> = json("tom/hand.json");
    for entry in fs::read_dir(fixtures().join("hand")).unwrap() {
        let entry = entry.unwrap();
        let id = entry.file_name().into_string().unwrap();
        check(
            &id,
            files(&entry.path()),
            oracle.remove(&id).unwrap(),
            false,
        );
    }
    assert!(oracle.is_empty());
}

#[test]
fn single_file_cases() {
    for name in ["edge-cases.json", "model-cases.json"] {
        let cases: BTreeMap<String, String> = json(name);
        let mut oracle: BTreeMap<String, Oracle> = json(&format!("tom/{name}"));
        for (id, text) in cases {
            // Same surrounding documents as the oracle's temporary folder.
            let input = vec![
                ("case.tmdl".into(), text),
                (
                    "database.tmdl".into(),
                    "database Cases\n\tcompatibilityLevel: 1702\n".into(),
                ),
                (
                    "model.tmdl".into(),
                    "model Model\n\tculture: en-US\n".into(),
                ),
            ];
            check(&id, input, oracle.remove(&id).unwrap(), false);
        }
        assert!(oracle.is_empty());
    }
}

#[test]
#[ignore = "needs the public models: run `python fixtures/fetch.py` first"]
fn public_models() {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
    }
    let models: Vec<Entry> = json("models.json");
    let mut accepted = 0;
    let mut rejected = Vec::new();
    for Entry { id } in models {
        let oracle: Oracle = json(&format!("tom/models/{id}.json"));
        if oracle.ok {
            accepted += 1;
        } else {
            rejected.push(id.clone());
        }
        check(
            &id,
            files(&fixtures().join("corpus").join(&id)),
            oracle,
            true,
        );
    }
    rejected.sort();
    assert_eq!(accepted, 44);
    assert_eq!(
        rejected,
        ["bi-edge", "bi-tom", "query-capacity", "smv-contoso"]
    );
}
