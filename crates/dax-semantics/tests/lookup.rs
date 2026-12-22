use dax_contract::ObjectKind;
use dax_model::load_tmdl;
use dax_semantics::lookup_model;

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
