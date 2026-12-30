//! A mistake is reported on the right line and costs nothing but the object it is in.

use std::collections::{BTreeMap, BTreeSet};

use dax_tmdl::{Code, Node, parse};

use crate::{check_tree, fixtures, hand_cases, json, sources};

fn errors(source: &str) -> Vec<String> {
    let tree = parse(source);
    check_tree(&tree);
    tree.diagnostics
        .iter()
        .map(|d| format!("{} {}", tree.position(d.span.start).line, d.code))
        .collect()
}

/// Named top-level objects and the named objects directly in them, with their line.
fn objects(source: &str) -> Vec<(String, usize)> {
    fn walk(nodes: &[Node<'_>], path: &str, objects: &mut Vec<(String, usize)>) {
        for node in nodes {
            if let Some(name) = node.name() {
                let own_path = format!("{path}/{} {name}", node.keyword());
                objects.push((own_path.clone(), node.line.number));
                if path.is_empty() {
                    walk(&node.children, &own_path, objects);
                }
            }
        }
    }
    let mut objects = Vec::new();
    walk(&parse(source).nodes, "", &mut objects);
    objects
}

#[test]
fn hand_cases_keep_everything_around_the_mistake() {
    let expected: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("i01-unterminated-fence", &["5 unterminated-fence"][..]),
        (
            "i02-over-indent",
            &["7 inconsistent-indentation", "9 unexpected-indentation"],
        ),
        ("i04-missing-name", &["5 missing-name"]),
        ("i05-unterminated-quote", &["5 unterminated-name"]),
        ("i06-keyword-only", &["5 missing-name"]),
        ("i07-no-equals", &["6 missing-value"]),
        (
            "i10-merge-markers",
            &["5 merge-conflict", "7 merge-conflict", "9 merge-conflict"],
        ),
        ("i14-unquoted-spaces", &["5 unquoted-name"]),
        ("i15-property-after-child", &["7 property-after-object"]),
        (
            "i19-expr-starts-on-header",
            &["6 expression-starts-on-header"],
        ),
        ("i20-empty-expression", &["5 empty-expression"]),
    ]);
    let mut seen = 0;
    for (id, sources) in hand_cases() {
        let Some(expected) = expected.get(id.as_str()) else {
            continue;
        };
        let source = sources.last().unwrap();
        assert_eq!(errors(source), *expected, "{id}");
        let objects = objects(source);
        for kept in [
            "measure Good1",
            "measure Good2",
            "column Id",
            "column Amount",
            "partition Sales",
        ] {
            let path = format!("/table Sales/{kept}");
            assert!(objects.iter().any(|(o, _)| *o == path), "{id}: {kept}");
        }
        seen += 1;
    }
    assert_eq!(seen, expected.len());
}

#[test]
fn expression_as_a_property_does_not_need_an_object_name() {
    assert!(errors("table T\n\tmeasure A\n\t\texpression = 1\n").is_empty());
    assert_eq!(errors("expression = 1\n"), ["1 missing-name"]);
}

#[test]
fn every_mistake_in_a_file_is_reported() {
    let source = "\
table Sales
\tmeasure A = ```
\t\t\tSUM(Sales[X])
\t\tformatString: 0

\tmeasure B C = 1

\t// note
\tmeasure D =
\t\t\tVAR x = 1
\t\tRETURN x + 1
\t\tformatString: 0

\t) stray (
\t\t\tmeasure E = 2
\t\t\tmeasure F = 3
measure G = 4
\t\tformatString: 0

\tcolumn 'H
\tcolumn I
\t\tdataType: int64
";
    assert_eq!(
        errors(source),
        [
            "2 unterminated-fence",
            "6 unquoted-name",
            "8 comment-outside-expression",
            "11 underindented-expression",
            "14 unreadable-line",
            "15 unexpected-indentation",
            "17 inconsistent-indentation",
            "20 unterminated-name",
        ]
    );
    let tree = parse(source);
    let [table] = tree.nodes.as_slice() else {
        panic!("{:?}", tree.nodes);
    };
    let names: Vec<_> = table.children.iter().filter_map(Node::name).collect();
    assert_eq!(names, ["A", "B C", "D", "E", "F", "G", "H", "I"]);
    let text = |i: usize| table.children[i].expression().unwrap().text().to_owned();
    assert_eq!(text(0), "SUM(Sales[X])");
    assert_eq!(text(2), "\tVAR x = 1\nRETURN x + 1");
    for i in [0, 2, 5] {
        let format = table.children[i].child("formatString").unwrap();
        assert_eq!(format.value().unwrap(), "0");
    }
}

#[test]
fn uppercase_flags_are_properties_and_cannot_have_children() {
    assert_eq!(
        errors("table T\n\tannotation x = y\n\tISHIDDEN\n"),
        ["3 property-after-object"]
    );
    assert_eq!(
        errors("table T\n\tISHIDDEN\n\t\tcolumn C\n"),
        ["3 unexpected-indentation"]
    );
}

#[test]
fn an_unterminated_fence_does_not_take_the_next_fenced_measure() {
    for indent in ["\t\t\t", "\t\t"] {
        let source = format!(
            "\
table T
\tmeasure A = ```
{indent}SUM(T[X])

\t\tmeasure B = ```
\t\t\tSUM(T[Y])
\t\t\t```

\tmeasure C = 1
"
        );
        assert_eq!(
            errors(&source).first().map(String::as_str),
            Some("2 unterminated-fence")
        );
        let names: Vec<_> = objects(&source).into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            [
                "/table T",
                "/table T/measure A",
                "/table T/measure B",
                "/table T/measure C"
            ]
        );
    }
}

#[test]
fn outdented_lines_stay_in_the_table() {
    for (first, second) in [
        ("showAsVariationsOnly", "\tlineageTag: x"),
        ("\tlineageTag: x", "showAsVariationsOnly"),
        ("calculationGroup", "\t\tprecedence: 1"),
        ("measure A = 1", "\t\tformatString: 0"),
        ("measure A = 1", "\tformatString: 0"),
    ] {
        let source = format!("table T\n{first}\n{second}\n\n\tcolumn B\n\t\tdataType: int64\n");
        assert_eq!(errors(&source).len(), 1, "{source}");
        let objects = objects(&source);
        let kept = objects.iter().any(|(o, _)| o == "/table T/column B");
        assert!(kept, "{source}");
    }
}

#[test]
fn deep_nesting_is_cut_off() {
    let source: String = (0..2000).map(|i| format!("{}a\n", " ".repeat(i))).collect();
    let tree = parse(&source);
    check_tree(&tree);
    assert_eq!(tree.diagnostics[0].code, Code::TooDeep);
}

/// Damaged files still give a tree that covers them exactly.
#[test]
fn any_damage_keeps_the_file_intact() {
    let edge_cases: BTreeMap<String, String> = json("edge-cases.json");
    let hand = hand_cases().into_iter().flat_map(|(_, sources)| sources);
    for source in edge_cases.into_values().chain(hand) {
        for (i, c) in source.char_indices() {
            let (before, after) = (&source[..i], &source[i + c.len_utf8()..]);
            check_tree(&parse(before));
            check_tree(&parse(&format!("{before}{after}")));
            for extra in ["'", "\"", "=", "\n", "\t", "```", "\u{feff}"] {
                check_tree(&parse(&format!("{before}{extra}{c}{after}")));
            }
        }
    }
}

/// Damages every line of the public models' tables in several ways. No object other than the one on
/// that line may get lost or move.
#[test]
#[ignore = "needs the public models: run `python fixtures/fetch.py` first"]
fn one_damaged_line_loses_no_other_object() {
    type Damage = fn(&str) -> Option<String>;
    let damages: [(&str, Damage); 7] = [
        ("delete", |_| None),
        ("stray line", |l| Some(format!("))) oops\n{l}"))),
        ("indent", |l| Some(format!("\t{l}"))),
        ("outdent", |l| {
            Some(l.strip_prefix('\t').unwrap_or(l).into())
        }),
        ("cut in half", |l| {
            Some(l.chars().take(l.chars().count() / 2).collect())
        }),
        ("add quote", |l| Some(format!("{l}'"))),
        ("remove =", |l| Some(l.replacen('=', "", 1))),
    ];
    let mut lost = Vec::new();
    for source in sources(&fixtures().join("corpus")) {
        let source = source.replace("\r\n", "\n");
        let lines: Vec<&str> = source.split('\n').collect();
        if !lines.iter().any(|l| l.starts_with("table ")) || lines.len() > 400 {
            continue;
        }
        let objects_before = objects(&source);
        for (i, line) in lines.iter().enumerate() {
            // Damage to the table's own line renames or removes the table.
            if line.trim().is_empty() || line.starts_with("table ") {
                continue;
            }
            for (damage, apply) in damages {
                let changed = apply(line);
                let damaged = lines[..i]
                    .iter()
                    .copied()
                    .chain(changed.as_deref())
                    .chain(lines[i + 1..].iter().copied())
                    .collect::<Vec<_>>()
                    .join("\n");
                let after: BTreeSet<_> = objects(&damaged).into_iter().map(|(o, _)| o).collect();
                for (object, at) in &objects_before {
                    if *at != i + 1 && !after.contains(object) {
                        lost.push(format!("{damage} {:?}: lost {object}", line.trim()));
                    }
                }
            }
        }
    }
    // These may stand at the top level, so an outdented one takes the next annotations along.
    lost.retain(|l| {
        !l.contains("/annotation ")
            || !["annotation", "extendedProperty"]
                .iter()
                .any(|k| l.starts_with(&format!("outdent \"{k} ")))
    });
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}
