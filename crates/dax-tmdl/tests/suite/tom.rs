//! Compares the parser with TOM.

use std::collections::BTreeMap;

use dax_tmdl::{Tree, parse};
use serde::Deserialize;

use crate::facts::{self, Facts};
use crate::{check_tree, fixtures, hand_cases, json, sources};

/// Where we differ on purpose from what TOM accepts. Keep this short and review every addition.
const DELIBERATE: &[&str] = &[
    // The closing fence is missing. TOM reads the rest of the file as the expression. We report an
    // error and go on with the next object.
    "fence-close-tail",
    "i01-unterminated-fence",
    // A property became part of the expression above it. Same result as TOM, plus a warning.
    "eq-then-props",
    "expr-1level-deeper",
    "v20-expr-1-level",
    // `=` with nothing after it at the end of the file. Same result as TOM, plus a warning.
    "eq-eof",
    "eq-eof-blank",
    "eq-eof-child",
    // `measure ''`: TOM makes up the name "Measure". We leave the name empty.
    "empty-name",
];

/// What TOM rejects and we do not, because it takes knowledge of the model rather than of the
/// syntax. The model loader will have to catch these.
const LEFT_TO_LOADER: &[&str] = &[
    // Unknown keyword or property. In the last two it is a stray word of an expression.
    "i03-unknown-keyword",
    "i08-unknown-property",
    "expr-first-ws-prefix",
    "expr-later-1level",
    // `ref` to an object that cannot be referenced.
    "ref-name",
    // Value of the wrong type.
    "i11-bad-value",
    "value-comment",
    // Declared twice, or pointing at something that does not exist.
    "i09-duplicate-property",
    "i13-duplicate-measure",
    "i18-bad-rel-target",
    // Public model that uses a feature its compatibility level does not have.
    "bi-tom",
];

#[derive(Deserialize)]
struct Oracle {
    ok: bool,
    #[serde(default)]
    facts: Facts,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    independent: bool,
}

/// Compares one model or case with TOM. Returns what differs.
fn compare(sources: &[String], oracle: &Oracle, digest: bool) -> Vec<String> {
    let trees: Vec<_> = sources.iter().map(|s| parse(s)).collect();
    trees.iter().for_each(check_tree);
    let mut differences = Vec::new();
    if !oracle.ok {
        if !trees.iter().any(Tree::has_errors) {
            differences.push("TOM rejects this, we do not".into());
        }
        return differences;
    }
    for tree in &trees {
        for d in &tree.diagnostics {
            let at = tree.position(d.span.start);
            differences.push(format!("{}:{}: {}", at.line, at.column, d.code));
        }
    }
    let ours = facts::extract(&trees, digest);
    for (key, expected) in &oracle.facts {
        match ours.get(key) {
            None => differences.push(format!("missing {key}")),
            Some(found) if found != expected => {
                differences.push(format!("{key}: TOM {expected:?}, we {found:?}"));
            }
            Some(_) => {}
        }
    }
    let extra = ours.keys().filter(|k| !oracle.facts.contains_key(*k));
    differences.extend(extra.map(|k| format!("extra {k}")));
    differences
}

/// Checks that exactly the listed cases differ from TOM.
fn check_all(cases: Vec<(String, Vec<String>, Oracle)>, digest: bool) {
    let mut wrong = Vec::new();
    for (id, sources, oracle) in &cases {
        let differences = compare(sources, oracle, digest);
        let list = if oracle.ok {
            DELIBERATE
        } else {
            LEFT_TO_LOADER
        };
        if differences.is_empty() == list.contains(&id.as_str()) {
            wrong.push(format!("{id}\n  {}", differences.join("\n  ")));
        }
    }
    assert!(
        wrong.is_empty(),
        "differs, or is listed but does not:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn header_like_text_in_closed_fences_matches_tom() {
    for (indent, expression) in [
        ("\t\t", "/*\nx = ```\n*/\n1"),
        ("\t\t", "\"abc\nx = ```\nxyz\""),
        ("\t\t", "/*\nmeasure Other = ```\n*/\n1"),
        ("", "/*\nx = ```\n*/\n1"),
        ("", "\t\t/*\nmeasure Other = ```\n\t\t*/\n\t\t1"),
        ("", "\t\t1 /*\nmeasure Other = ```\n\t\t*/"),
        ("", "\t\t\"abc\nmeasure Other = ```\n\t\txyz\""),
    ] {
        let body = expression.replace('\n', &format!("\n{indent}"));
        let source = format!("table T\n\tmeasure M = ```\n{indent}{body}\n{indent}```\n");
        let oracle = Oracle {
            ok: true,
            facts: Facts::from([
                ("table|T".into(), BTreeMap::new()),
                (
                    "order|tables".into(),
                    BTreeMap::from([("value".into(), "T".into())]),
                ),
                (
                    "measure|T|M".into(),
                    BTreeMap::from([("expression".into(), expression.into())]),
                ),
            ]),
        };
        assert_eq!(compare(&[source], &oracle, false), Vec::<String>::new());
    }
}

#[test]
fn hand_cases_match_tom() {
    let mut oracle: BTreeMap<String, Oracle> = json("tom/hand.json");
    let cases = hand_cases().into_iter().map(|(id, sources)| {
        let oracle = oracle.remove(&id).unwrap();
        (id, sources, oracle)
    });
    check_all(cases.collect(), false);
    assert!(oracle.is_empty());
}

#[test]
fn edge_cases_match_tom() {
    let texts: BTreeMap<String, String> = json("edge-cases.json");
    let mut oracle: BTreeMap<String, Oracle> = json("tom/edge-cases.json");
    let cases = texts.into_iter().map(|(id, text)| {
        let oracle = oracle.remove(&id).unwrap();
        (id, vec![text], oracle)
    });
    check_all(cases.collect(), false);
    assert!(oracle.is_empty());
}

#[test]
#[ignore = "needs the public models: run `python fixtures/fetch.py` first"]
fn public_models_match_tom() {
    let models: Vec<Model> = json("models.json");
    let mut accepted = 0;
    let cases = models.into_iter().map(|Model { id, independent }| {
        let oracle: Oracle = json(&format!("tom/models/{id}.json"));
        accepted += usize::from(oracle.ok && independent);
        let sources = sources(&fixtures().join("corpus").join(&id));
        (id, sources, oracle)
    });
    check_all(cases.collect(), true);
    assert_eq!(accepted, 37);
}
