use dax_contract::ObjectKind;
use dax_model::load_tmdl;
use dax_semantics::lookup_model;

#[test]
fn dax_references_match_exact_members_and_intersect_table_filters() {
    let load = load_tmdl([
        (
            "a.tmdl",
            "table 'O''Brien Co'\n\tcolumn 'A]B' = 1\n\tmeasure Billed = 1\n\tmeasure 'Billed Tax' = 2\n",
        ),
        ("b.tmdl", "table T\n\tcolumn 'A]B' = 2\n"),
    ]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let find = |name: &str, table| {
        lookup_model(&load, None, table, Some(name), 0)
            .objects
            .unwrap()
    };
    assert_eq!(find("Billed", None).len(), 2);
    assert_eq!(find("[billed]", None).len(), 1);
    assert_eq!(find("T[A]]B]", None)[0].table, "T");
    assert_eq!(find("'O''Brien Co'[A]]B]", None)[0].table, "O'Brien Co");
    assert!(find("T[A]]B]", Some("O'Brien Co")).is_empty());
    assert!(find("1 + [Billed]", None).is_empty());
}

#[test]
fn pages_are_disjoint_and_do_not_include_m() {
    let mut tmdl = String::from("table T\n");
    for i in 0..101 {
        tmdl.push_str(&format!("\tcolumn C{i} = {i}\n"));
    }
    tmdl.push_str("\tpartition P = m\n\t\tsource = let x = 1 in x\n");
    let load = load_tmdl([("T.tmdl", tmdl.as_str())]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    let table = lookup_model(&load, Some(ObjectKind::Table), None, None, 0);
    assert!(table.objects.unwrap()[0].expression.is_none());
    let page = |offset| lookup_model(&load, Some(ObjectKind::Column), None, None, offset);
    let first = page(0);
    assert!(first.truncated);
    let items = first.objects.unwrap();
    let last = page(items.len());
    assert!(!last.truncated);
    assert_eq!(items.last().unwrap().name, "C99");
    assert_eq!(last.objects.unwrap()[0].expression.as_deref(), Some("100"));
    assert!(page(101).objects.unwrap().is_empty());
}
