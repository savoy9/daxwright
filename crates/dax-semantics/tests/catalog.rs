use dax_semantics::{FilterEffect, Iteration, Kind, Return, Volatility, functions, lookup};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn signatures_round_trip_discover_including_repeat_groups_and_skips() {
    let mut dax = BTreeSet::new();
    let mut mdx = BTreeSet::new();
    for line in include_str!("engine.txt").lines() {
        let mut fields = line.split_whitespace();
        let origin = fields.next().unwrap();
        let name = fields.next().unwrap();
        if origin == "1" {
            mdx.insert(name);
            continue;
        }
        assert!(matches!(origin, "3" | "4"));
        assert!(dax.insert(name), "duplicate DAX signature: {name}");
        let function = lookup(&name.to_ascii_lowercase()).unwrap();
        let params: Vec<_> = fields.collect();
        assert_eq!(function.arguments.len(), params.len(), "{name}");
        let min = match name {
            "CROSSJOIN" | "UNION" => 2,
            _ => params.iter().filter(|p| !p.contains('?')).count(),
        };
        assert_eq!(function.min_args(), min, "{name}");
        let fixed = !params.iter().any(|p| p.contains('*'));
        assert_eq!(function.max_args(), fixed.then_some(params.len()), "{name}");
        for (arg, raw) in function.arguments.iter().zip(params) {
            let mut encoded = arg.name.to_owned();
            if arg.optional {
                encoded.push('?');
            }
            if let Some(group) = arg.repeat_group {
                encoded.push('*');
                if group != 0 {
                    encoded.push_str(&group.to_string());
                }
            }
            if arg.skippable {
                encoded.push('!');
            }
            assert_eq!(encoded, raw, "{name}");
            // Discover reports role names, not a type enum. Check unambiguous
            // roles directly; the exceptions below need their descriptions.
            let role = raw.split(['?', '*', '!']).next().unwrap();
            let expected = match (name, role) {
                ("RELATEDTABLE", "Table") => Kind::TableRef,
                ("TREATAS" | "NATURALJOINUSAGE", "Expression") => Kind::Table,
                ("KEEPFILTERS" | "NONVISUAL", "Expression") => Kind::Filter,
                ("XIRR" | "XNPV", "Dates") => Kind::Scalar,
                (
                    "FIRSTNONBLANK" | "LASTNONBLANK" | "FIRSTNONBLANKVALUE" | "LASTNONBLANKVALUE",
                    "ColumnName",
                ) => Kind::ColumnOrTable,
                (_, "Table" | "Table1" | "Table2" | "LeftTable" | "RightTable" | "FilterTable") => {
                    Kind::Table
                }
                (
                    _,
                    "Column" | "ColumnName" | "ColumnName1" | "ColumnName2" | "Search_ColumnName"
                    | "Result_ColumnName",
                ) => Kind::Column,
                (_, "TableNameOrColumnName") => Kind::TableOrColumnRef,
                (_, "TableName") => Kind::TableRef,
                (_, "Dates") => Kind::DateSet,
                (_, "Filter") => Kind::Filter,
                (_, "FilterExpression") => Kind::Predicate,
                (_, "Expression" | "Number" | "LogicalTest" | "Scalar2" | "OrderBy_Expression") => {
                    Kind::Scalar
                }
                (_, "DataType" | "Interval" | "Ties") => Kind::Keyword,
                (_, "Name") => Kind::Name,
                _ => continue,
            };
            assert_eq!(arg.kind, expected, "{name} {raw}");
        }
    }
    assert!(functions().iter().map(|f| f.name).eq(dax.iter().copied()));
    for name in mdx.difference(&dax) {
        assert!(lookup(name).is_none(), "{name}");
    }
}

fn observations() -> BTreeMap<&'static str, i32> {
    include_str!("contexts.txt")
        .lines()
        .map(|line| {
            let (name, value) = line.split_once(' ').unwrap();
            (name, value.parse().unwrap())
        })
        .collect()
}

#[test]
fn row_expressions_witnessed_by_the_literal_table() {
    let results = observations();
    // The unaggregated N in each listed slot has no enclosing row.
    // Repeated projections use two different expressions; DESC reverses N.
    for (name, table, expressions, value) in [
        ("SUMX", 0, &[1][..], 101),
        ("AVERAGEX", 0, &[1], 5),
        ("MINX", 0, &[1], 2),
        ("MAXX", 0, &[1], 9),
        ("COUNTX", 0, &[1], 2),
        ("PRODUCTX", 0, &[1], 72),
        ("FILTER", 0, &[1], 2),
        ("CONCATENATEX", 0, &[1, 3], 942),
        ("ADDCOLUMNS", 0, &[2], 63),
        ("SELECTCOLUMNS", 0, &[2], 48),
        ("TOPN", 1, &[2], 13),
        ("RANKX", 0, &[1], 2),
        ("GENERATE", 0, &[1], 18),
    ] {
        let f = lookup(name).unwrap();
        assert_eq!(results[name], value, "{name}");
        assert_eq!(
            f.iteration(),
            Iteration::Rows { table, expressions },
            "{name}"
        );
        assert_eq!(f.arguments[table].kind, Kind::Table);
        assert_eq!(f.filter_effect(), FilterEffect::Unchanged, "{name}");
    }
}

#[test]
fn context_transition_and_filter_modifiers_match_paired_controls() {
    let r = observations();
    // SUMX alone sees all three rows on every iteration. With transition
    // the inner SUM or COUNTROWS sees just the current row.
    assert_eq!((r["outer"], r["NO"]), (45, 9));
    assert_eq!((r["transition"], r["transitiontable"], r["CT"]), (15, 3, 3));
    for name in ["CALCULATE", "CALCULATETABLE", "RELATEDTABLE"] {
        let f = lookup(name).unwrap();
        assert_eq!(f.iteration(), Iteration::None);
        assert_eq!(f.filter_effect(), FilterEffect::Calculate);
    }
    assert_eq!(lookup("CALCULATE").unwrap().returns, Return::Scalar);
    assert_eq!(lookup("CALCULATETABLE").unwrap().returns, Return::Table);
    assert_eq!(r["nested"], 3 * r["filter"]);
    assert_eq!(r["SUM"], 3 * r["replace"]); // FILTER sees the pre-transition rows
    // Outer N >= 4, inner N < 9. Replacement yields {2,4}, intersection {4}.
    assert_eq!((r["replace"], r["R"], r["table"]), (6, 2, 2));
    assert_eq!((r["keep"], r["K"]), (4, 1));
    assert_eq!(
        lookup("KEEPFILTERS").unwrap().filter_effect(),
        FilterEffect::Intersect
    );
    for (name, key) in [("ALL", "all"), ("REMOVEFILTERS", "clear")] {
        assert_eq!(r[key], r["total"]);
        assert_eq!(lookup(name).unwrap().filter_effect(), FilterEffect::Remove);
    }
}

#[test]
fn unknown_is_not_stable_or_context_neutral() {
    assert!(lookup("NOT_A_BUILTIN").is_none());
    let window = lookup("window").unwrap();
    assert_eq!(window.iteration(), Iteration::Unknown);
    assert_eq!(window.filter_effect(), FilterEffect::Unknown);
    assert_eq!(window.volatility(), Volatility::Unknown);
    assert_eq!(lookup("RAND").unwrap().volatility(), Volatility::Volatile);
    assert_eq!(lookup("SUM").unwrap().volatility(), Volatility::Stable);
}
