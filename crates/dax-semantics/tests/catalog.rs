use dax_semantics::{
    FilterEffect, ImplicitContext, Iteration, Kind, Return, Volatility, functions, lookup,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn ambiguous_repeat_groups_need_syntax() {
    // Two group keys and a name/value pair, or one key, one filter and a pair.
    assert!(lookup("SUMMARIZECOLUMNS").unwrap().argument(1, 4).is_none());
    let summarize = lookup("SUMMARIZE").unwrap();
    assert_eq!(summarize.argument(0, 5).unwrap().kind, Kind::Table);
    assert!(summarize.argument(2, 5).is_none());
}

#[test]
fn service_calls_supply_the_two_non_discover_signatures() {
    let hash = lookup("hash").unwrap();
    assert_eq!(hash.returns, Return::Scalar);
    assert_eq!(hash.argument(64, 65).unwrap().kind, Kind::Scalar);
    let group = lookup("groupcrossapply").unwrap();
    assert_eq!(group.returns, Return::Table);
    assert_eq!(
        group
            .arguments
            .iter()
            .map(|a| (a.kind, a.repeat_group))
            .collect::<Vec<_>>(),
        [
            (Kind::GroupBy, Some(1)),
            (Kind::Table, Some(2)),
            (Kind::Name, Some(3)),
            (Kind::Scalar, Some(3))
        ]
    );
    for f in [hash, group] {
        assert_eq!((f.min_args(), f.max_args()), (1, None));
        assert_eq!(f.iteration(), Iteration::Unknown);
        assert_eq!(f.volatility(), Volatility::Unknown);
    }
}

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
                (_, "Filter" | "GrandtotalFilter" | "GroupLevelFilter") => Kind::Filter,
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
    // Service calls establish these two signatures outside Discover.
    dax.extend(["HASH", "GROUPCROSSAPPLY"]);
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

fn desktop() -> BTreeMap<&'static str, i32> {
    include_str!("desktop.txt")
        .split_whitespace()
        .map(|pair| {
            let (label, value) = pair.split_once('=').unwrap();
            (label, value.parse().unwrap())
        })
        .collect()
}

#[test]
fn group_filters_are_not_source_row_iteration() {
    let r = desktop();
    assert_eq!((r["summary"], r["columns"], r["noTransition"]), (8, 8, 24));
    assert_eq!(r["groupRow"], 1); // The corresponding SUMMARIZECOLUMNS control was rejected.
    for (name, table) in [("SUMMARIZE", Some(0)), ("SUMMARIZECOLUMNS", None)] {
        let f = lookup(name).unwrap();
        let Iteration::Groups {
            table: source,
            expression,
        } = f.iteration()
        else {
            panic!("{name}")
        };
        assert_eq!(source, table);
        assert_eq!(f.arguments[expression].name, "Expression");
        assert!(f.arguments[expression].repeat_group.is_some());
        assert_eq!(f.filter_effect(), FilterEffect::Group);
    }
    assert_eq!((r["groupMax"], r["selected"], r["unfiltered"]), (3, 5, 8));
    assert_eq!(
        lookup("ALLSELECTED").unwrap().filter_effect(),
        FilterEffect::RestoreSelection
    );
    assert_eq!((r["tuple"], r["split"]), (3, 4));
    assert_eq!(
        lookup("TREATAS").unwrap().filter_effect(),
        FilterEffect::Rebind
    );
    assert_eq!(r["nonvisual"], r["unfiltered"]);
    assert_eq!(
        lookup("NONVISUAL").unwrap().filter_effect(),
        FilterEffect::GroupOnly
    );
}

#[test]
fn implicit_context_is_separate_from_intrinsic_volatility() {
    let r = desktop();
    assert_eq!((r["related"], r["filtered"]), (49, 40));
    assert_eq!(r["depth"], 22511); // earliest 2, two levels 2, previous 5, current 11
    assert_eq!((r["english"], r["english1036"]), (1, 0));
    assert_eq!(r["twice"], 2 * r["plain"]);
    for (name, context) in [
        ("RELATED", ImplicitContext::RelatedRow),
        ("EARLIER", ImplicitContext::OuterRow),
        ("EARLIEST", ImplicitContext::OuterRow),
        ("USERCULTURE", ImplicitContext::Session),
        ("SELECTEDMEASURE", ImplicitContext::SelectedMeasure),
        ("LOOKUPVALUE", ImplicitContext::None),
    ] {
        let f = lookup(name).unwrap();
        assert_eq!(f.iteration(), Iteration::None, "{name}");
        assert_eq!(f.implicit_context(), context, "{name}");
        assert_eq!(f.volatility(), Volatility::Stable, "{name}");
    }
    assert_eq!((r["fallback"], r["transition"]), (64, 10));
    assert_eq!(
        lookup("LOOKUPVALUE").unwrap().filter_effect(),
        FilterEffect::Lookup
    );
}

#[test]
fn date_tables_and_filtered_expression_slots_are_distinct() {
    let r = desktop();
    assert_eq!((r["ytd"], r["tableYtd"], r["dayTotal"]), (125, 365, 1));
    assert_eq!(r["yearTotal"], r["ytd"]);
    assert_eq!((r["between"], r["rowEnd"]), (610, 4));
    for f in functions() {
        match f.filter_effect() {
            FilterEffect::DateSet => {
                assert_eq!(f.arguments[0].kind, Kind::DateSet);
                assert_eq!(f.returns, Return::Table);
            }
            FilterEffect::Period => {
                assert_eq!(f.arguments[0].kind, Kind::Scalar);
                assert_eq!(f.arguments[1].kind, Kind::DateSet);
                assert_eq!(f.returns, Return::Scalar);
            }
            _ => continue,
        }
        assert_eq!(f.iteration(), Iteration::None);
    }
    assert_eq!(
        lookup("DATESYTD").unwrap().filter_effect(),
        FilterEffect::DateSet
    );
    assert_eq!(
        lookup("TOTALYTD").unwrap().filter_effect(),
        FilterEffect::Period
    );
    assert_eq!(
        lookup("TOTALWTD").unwrap().filter_effect(),
        FilterEffect::Unknown
    );
}

#[test]
fn windows_address_relation_and_ordering_clauses_by_formal_slot() {
    let r = desktop();
    assert_eq!((r["firstDesc"], r["firstAsc"], r["global"]), (12, 3, 7));
    assert_eq!(
        (r["prev"], r["reverse"], r["prefix"], r["suffix"]),
        (2, 7, 6, 11)
    );
    assert_eq!((r["implicitIndex"], r["explicitAll"]), (5, 2));
    for name in ["WINDOW", "OFFSET", "INDEX"] {
        let f = lookup(name).unwrap();
        let Iteration::Window {
            relation,
            order_by,
            partition_by,
            match_by,
        } = f.iteration()
        else {
            panic!("{name}")
        };
        assert_eq!(
            [relation, order_by, partition_by, match_by].map(|i| f.arguments[i].name),
            ["Relation", "OrderBy", "PartitionBy", "MatchBy"]
        );
    }
}

#[test]
fn unknown_is_not_stable_or_context_neutral() {
    assert!(lookup("NOT_A_BUILTIN").is_none());
    let remote = lookup("externalmeasure").unwrap();
    assert_eq!(remote.iteration(), Iteration::Unknown);
    assert_eq!(remote.filter_effect(), FilterEffect::Unknown);
    assert_eq!(remote.volatility(), Volatility::Unknown);
    assert_eq!(remote.implicit_context(), ImplicitContext::Unknown);
    assert_eq!(lookup("RAND").unwrap().volatility(), Volatility::Volatile);
    assert_eq!(
        lookup("DATEVALUE").unwrap().volatility(),
        Volatility::Volatile
    );
    assert_eq!(lookup("SUM").unwrap().volatility(), Volatility::Stable);
}
