//! Kind: fixture. Invented DAX and independent observations in preorder.
use super::*;
use crate::tests::{card, cell, fixture};
use Value::{Blank, Boolean, Double, Integer};
use dax_contract::{Column, ProbeRows};

fn slot(query: usize) -> Slot {
    Slot {
        query,
        ordinal: 0,
        count: 1,
    }
}

#[test]
fn automatic_template_cells_exclude_sibling_projections() {
    let output = |n| dax_contract::ResultSet {
        columns: ["[keep]", "[value]"]
            .map(|name| Column {
                name: name.into(),
                node_id: None,
            })
            .into(),
        rows: vec![vec![Integer(1), Integer(n)]],
    };
    let left = [output(2)];
    let (_, selected) = dax_test::first_cell(&left, &[output(3)], false).unwrap();
    let mut cell = selected.unwrap();
    let a = analyze_query(&fixture(), r#"EVALUATE ROW("keep",1,"value",1+1)"#, &cell).unwrap();
    retain_replay_keys(&mut cell, &a);
    assert_eq!(
        a.plan(&a.nodes[0].path)
            .unwrap()
            .locate(&left, &cell)
            .unwrap(),
        0
    );
}

fn observed(body: &str, values: &[Option<Value>]) -> Tree {
    let a = analyze(&fixture(), &card(body), &cell(0)).unwrap();
    let mut tree = Explanation::default();
    tree.select(&a, None).unwrap();
    assert_eq!(tree.nodes.len(), values.len(), "{body}");
    for (i, v) in values.iter().enumerate() {
        if let Some(v) = v {
            assert!(tree.nodes[i].refusal.is_none(), "{body}: {i}");
            tree.values
                .push((i, slot(1), "value".into(), Answer::Scalar(v.clone())));
        } else if tree.nodes[i].refusal.is_none() {
            refuse(
                &mut tree.nodes[i],
                *error("explain-budget", "Not attempted."),
            );
        }
    }
    Tree::new(&a, tree).unwrap()
}

fn difference(a: Tree, b: Tree) -> (String, String, Finding) {
    let mut f = Report::new(Some(cell(0)), 1, FindingKind::Difference).finding;
    let (i, j) = difference::locate(&a.steps, &b.steps, &mut f, ["", ""]).unwrap();
    (
        a.steps[i].node.expression.clone(),
        b.steps[j].node.expression.clone(),
        f,
    )
}

#[test]
fn keepfilters_needs_an_isolated_edit_and_complete_different_keys() {
    let plain = r#"CALCULATE(SUM(Dispatch[Units]),Dispatch[Depot]="West")"#;
    let kept = r#"CALCULATE( SUM(Dispatch[Units]), KEEPFILTERS(Dispatch[Depot] = "West"))"#;
    let analyze_pair = |query: &str| {
        let model = fixture();
        let mut a = analyze(&model, &card(plain), &cell(0)).unwrap();
        let mut b = analyze(&model, query, &cell(0)).unwrap();
        difference::pair_filters(&mut a, &mut b, false);
        (a, b)
    };
    for other in [
        card(&kept.replace("West", "North")),
        card(&kept.replace("Units", "Rate")),
        card(kept).replace("East", "West"),
    ] {
        assert!(!analyze_pair(&other).0.source(2).unwrap().applied_filter());
    }
    let (a, b) = analyze_pair(&card(kept));
    let checked = |analysis: &Analysis, value: Value, rows: Vec<Vec<Value>>, truncated| {
        let mut tree = Explanation::default();
        tree.select(analysis, None).unwrap();
        tree.values
            .push((0, slot(1), "value".into(), Answer::Scalar(value)));
        let info = ProbeRows {
            row_count: rows.len() as u64,
            limit: 10,
            truncated,
            skipped: vec![],
            children: None,
        };
        let set = ResultSet {
            columns: vec![Column {
                name: "Dispatch[Depot]".into(),
                node_id: None,
            }],
            rows,
        };
        tree.values
            .push((2, slot(2), "filter".into(), Answer::Rows(set, info, None)));
        Tree::new(analysis, tree).unwrap()
    };
    let keys = vec![vec![Value::String("West".into())]];
    let left = || checked(&a, Integer(3), keys.clone(), false);
    let right = || checked(&b, Blank, vec![], false);
    let (_, _, f) = difference(left(), right());
    assert_eq!(f.keep_filters, Some(dax_contract::KeepFiltersChange::Added));
    assert!(f.gap.is_none());
    assert_eq!(
        difference(right(), left()).2.keep_filters,
        Some(dax_contract::KeepFiltersChange::Removed)
    );
    for other in [
        checked(&b, Blank, keys.clone(), false),
        checked(&b, Blank, vec![], true),
    ] {
        let f = difference(left(), other).2;
        assert!(f.keep_filters.is_none());
        assert!(f.gap.unwrap().message.contains("KEEPFILTERS"));
    }
}

#[test]
fn empty_iterator_needs_a_verified_blank_rule() {
    for function in ["SUMX", "AVERAGEX", "MAXX", "MINX", "MEDIANX"] {
        let body = format!("{function}(Dispatch,Dispatch[Units])");
        let mut tree = observed(&body, &[Some(Blank), Some(Blank), None]);
        tree.steps[1].sample = Some((
            slot(1),
            "input".into(),
            Answer::Rows(
                ResultSet {
                    columns: vec![],
                    rows: vec![],
                },
                ProbeRows {
                    row_count: 0,
                    limit: 10,
                    truncated: false,
                    skipped: vec![],
                    children: None,
                },
                None,
            ),
        ));
        let mut f = Report::new(Some(cell(0)), 1, FindingKind::Blank).finding;
        blank::locate(&fixture(), &tree.steps, &mut f, 0);
        assert_eq!(f.cause, Some(BlankCause::NoRows));
        assert!(f.gap.is_none());
    }
}

#[test]
fn only_follow_verified_blank_propagation() {
    let diagnose = |tree: Tree| {
        let mut f = Report::new(Some(cell(0)), 1, FindingKind::Blank).finding;
        let at = blank::locate(&fixture(), &tree.steps, &mut f, 0);
        (tree.steps[at].node.expression.clone(), f)
    };
    let (step, f) = diagnose(observed(
        "DIVIDE(BLANK(),0,7)",
        &[Some(Blank), Some(Blank), Some(Integer(0)), None],
    ));
    assert_eq!(step, "BLANK()");
    assert_eq!(f.cause, Some(BlankCause::BlankOperand));
    for (denominator, cause) in [
        (Blank, BlankCause::BlankDenominator),
        (Double(-0.0), BlankCause::ZeroDenominator),
    ] {
        let (_, f) = diagnose(observed(
            "DIVIDE(1, [Total Units])",
            &[
                Some(Blank),
                Some(Integer(1)),
                Some(denominator.clone()),
                Some(denominator),
            ],
        ));
        assert_eq!(f.cause, Some(cause));
    }
    for v in [Integer(0), Value::String(String::new())] {
        let (_, f) = diagnose(observed(
            "IF(FALSE(),BLANK(),0)",
            &[Some(v.clone()), Some(Boolean(false)), None, Some(v)],
        ));
        assert_eq!(f.kind, FindingKind::NotBlank);
    }
    let mut branch = observed("IF(FALSE(),1)", &[Some(Blank), Some(Boolean(false)), None]);
    let (_, f) = diagnose(observed(
        "IF(FALSE(),1)",
        &[Some(Blank), Some(Boolean(false)), None],
    ));
    assert_eq!(f.gap.unwrap().code, "explain-budget");
    branch.steps[2].node.refusal.as_mut().unwrap().code = "probe-unreached".into();
    assert_eq!(diagnose(branch).1.cause, Some(BlankCause::Branch));
    let (step, f) = diagnose(observed(
        "VAR x=BLANK() RETURN x*3",
        &[
            Some(Blank),
            Some(Blank),
            Some(Blank),
            Some(Blank),
            Some(Integer(3)),
        ],
    ));
    assert_eq!(step, "BLANK()");
    assert_eq!(f.cause, Some(BlankCause::BlankOperand));
}

#[test]
fn operator_edits_require_both_checked_operands() {
    let left = || {
        observed(
            "28<28",
            &[Some(Boolean(false)), Some(Integer(28)), Some(Integer(28))],
        )
    };
    let right = |operand| observed("28<=28", &[Some(Boolean(true)), Some(Integer(28)), operand]);
    let f = difference(left(), right(Some(Integer(28)))).2;
    assert_eq!(f.operators, Some(["<".into(), "<=".into()]));
    assert!(f.gap.is_none());
    for operand in [None, Some(Integer(29)), Some(Double(28.0))] {
        let f = difference(left(), right(operand)).2;
        assert!(f.operators.is_none() && f.gap.is_some());
    }
    let a = observed("-2", &[Some(Integer(-2)), Some(Integer(2))]);
    let b = observed("+2", &[Some(Integer(2)), Some(Integer(2))]);
    assert_eq!(difference(a, b).2.operators, Some(["-".into(), "+".into()]));
}

#[test]
fn a_changed_sign_stops_alignment_at_the_operator() {
    let a = observed("-(1+2)", &[-3, 3, 3, 1, 2].map(|v| Some(Integer(v))));
    let b = observed("+(1+3)", &[4, 4, 4, 1, 3].map(|v| Some(Integer(v))));
    let (x, y, f) = difference(a, b);
    assert_eq!((x.as_str(), y.as_str()), ("-(1+2)", "+(1+3)"));
    assert!(f.gap.is_some());
}

#[test]
fn identical_measure_bodies_keep_their_own_column_bindings() {
    let load = dax_model::load_tmdl([(
        "Tables.tmdl",
        "table LeftTable\n\tcolumn Units\n\t\tdataType: int64\n\tmeasure A = SUM([Units])\ntable RightTable\n\tcolumn Units\n\t\tdataType: int64\n\tmeasure B = SUM([Units])\n",
    )]);
    assert!(!load.has_errors());
    let a = analyze_query(&load.model, &card("[A]*[B]"), &cell(0)).unwrap();
    let mut tree = Explanation::default();
    tree.select(&a, None).unwrap();
    tree.values
        .push((0, slot(1), "value".into(), Answer::Scalar(Blank)));
    let tree = Tree::new(&a, tree).unwrap();
    let tables: Vec<_> = tree
        .steps
        .iter()
        .filter_map(|s| match &s.op {
            Operation::ColumnCall("SUM", table, _) => Some(table.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tables, ["LeftTable", "RightTable"]);
}

#[test]
fn default_relationship_does_not_prove_a_missing_match_when_another_key_can_apply() {
    let input = "table Dispatch\n\tcolumn Depot\n\tcolumn Sku\ntable Locations\n\tcolumn Code\nrelationship normal\n\tfromColumn: Dispatch.Depot\n\ttoColumn: Locations.Code\nrelationship alternate\n\tisActive: false\n\tfromColumn: Dispatch.Sku\n\ttoColumn: Locations.Code\n";
    let mut model = dax_model::load_tmdl([("model", input)]).model;
    let mut tree = observed("SUMX(Dispatch,Dispatch[Units])", &[Some(Blank), None, None]);
    tree.steps[2].op = Operation::ColumnCall("RELATED", "Locations".into(), "Code".into());
    tree.steps[2].sample = Some((
        slot(1),
        "body".into(),
        Answer::Rows(
            ResultSet {
                columns: ["Dispatch[Depot]", "Dispatch[Sku]", "[v]"]
                    .map(|name| Column {
                        name: name.into(),
                        node_id: None,
                    })
                    .into(),
                rows: vec![vec![Integer(1), Blank, Blank]],
            },
            ProbeRows {
                row_count: 1,
                limit: 10,
                truncated: false,
                skipped: vec![],
                children: None,
            },
            None,
        ),
    ));
    let mut f = Report::new(Some(cell(0)), 1, FindingKind::Blank).finding;
    blank::locate(&model, &tree.steps, &mut f, 0);
    assert_ne!(f.cause, Some(BlankCause::MissingMatch));
    assert!(f.gap.is_some());
    model.relationships.pop();
    let mut f = Report::new(Some(cell(0)), 1, FindingKind::Blank).finding;
    blank::locate(&model, &tree.steps, &mut f, 0);
    assert_eq!(f.cause, Some(BlankCause::MissingMatch));
    assert!(f.gap.is_none());
}

#[test]
fn blank_iterator_leaf_calls_need_independent_evidence() {
    let mut tree = observed(
        "SUMX(Dispatch,SELECTEDVALUE(Dispatch[Units]))",
        &[Some(Blank), None, None],
    );
    tree.steps[2].sample = Some((
        slot(1),
        "body".into(),
        Answer::Rows(
            ResultSet {
                columns: vec![],
                rows: vec![vec![Blank]],
            },
            ProbeRows {
                row_count: 1,
                limit: 10,
                truncated: false,
                skipped: vec![],
                children: None,
            },
            None,
        ),
    ));
    let mut f = Report::new(Some(cell(0)), 1, FindingKind::Blank).finding;
    blank::locate(&fixture(), &tree.steps, &mut f, 0);
    assert_eq!(f.cause, Some(BlankCause::BlankOperand));
    assert!(f.gap.is_some());
}

#[test]
fn align_pure_alias_and_prune_cancelled_errors() {
    let a = observed("(1-1)+3", &[3, 0, 0, 1, 1, 3].map(|v| Some(Integer(v))));
    let b = observed("(2-2)+4", &[4, 0, 0, 2, 2, 4].map(|v| Some(Integer(v))));
    let (x, y, f) = difference(a, b);
    assert_eq!((x.as_str(), y.as_str()), ("3", "4"));
    assert!(f.gap.is_none());
    let a = observed("1+3", &[4, 1, 3].map(|v| Some(Integer(v))));
    let b = observed(
        "VAR k=1+4 RETURN k",
        &[5, 5, 1, 4, 5].map(|v| Some(Integer(v))),
    );
    let (x, y, f) = difference(a, b);
    assert_eq!((x.as_str(), y.as_str()), ("3", "4"));
    assert!(f.gap.is_none());
}

#[test]
fn a_new_if_needs_a_checked_branch_before_following_an_adjustment() {
    let original = || observed("[Total Units]", &[Some(Integer(2)), Some(Integer(2))]);
    let mut edited = observed(
        "IF(FALSE(),9,[Total Units]+1)",
        &[
            Some(Integer(3)),
            Some(Boolean(false)),
            None,
            Some(Integer(3)),
            Some(Integer(2)),
            Some(Integer(2)),
            Some(Integer(1)),
        ],
    );
    edited.steps[2].node.refusal.as_mut().unwrap().code = "probe-unreached".into();
    let (x, y, f) = difference(original(), edited);
    assert_eq!(
        (x.as_str(), y.as_str()),
        ("[Total Units]", "[Total Units]+1")
    );
    assert!(f.gap.is_none());
    let mut edited = observed(
        "IF(TRUE(),[Total Units]+1,9)",
        &[
            Some(Integer(5)),
            Some(Boolean(true)),
            Some(Integer(5)),
            Some(Integer(4)),
            Some(Integer(4)),
            Some(Integer(1)),
            None,
        ],
    );
    edited.steps[6].node.refusal.as_mut().unwrap().code = "probe-unreached".into();
    assert!(difference(original(), edited).2.gap.is_some());
}

#[test]
fn incomplete_or_unaligned_is_not_first() {
    let a = observed("1+3", &[Some(Integer(4)), None, Some(Integer(3))]);
    let b = observed("2+4", &[6, 2, 4].map(|v| Some(Integer(v))));
    let (_, _, f) = difference(a, b);
    assert_eq!(f.gap.unwrap().code, "explain-budget");
    let a = observed("1+3", &[4, 1, 3].map(|v| Some(Integer(v))));
    let b = observed("MAX(2,5)", &[5, 2, 5].map(|v| Some(Integer(v))));
    let (x, y, f) = difference(a, b);
    assert_eq!((x.as_str(), y.as_str()), ("1+3", "MAX(2,5)"));
    assert_eq!(f.gap.unwrap().code, "debug-unmatched");
}

#[test]
fn a_large_visual_leaves_room_to_check_both_roots() {
    let a = analyze(
        &fixture(),
        r#"EVALUATE ADDCOLUMNS(VALUES(Dispatch[Units]),"v",1+2)"#,
        &cell(0),
    )
    .unwrap();
    let mut runner = Runner::new(EXPLAIN_BUDGET);
    runner
        .charge_usage(Budget {
            queries: 2,
            rows: 10_000,
            time_ms: 0,
        })
        .unwrap();
    let budget = first_budget(EXPLAIN_BUDGET, runner.report().used);
    let mut session = Session {
        runner: &mut runner,
        limits: budget.into(),
        replay: &mut |_, _, _| panic!("left batch would consume both roots"),
    };
    let base = [ResultSet {
        columns: vec![],
        rows: vec![vec![]; 5_000],
    }];
    let attempt = session
        .packed(&a, &Edits::default(), &[0, 1], &base, &cell(0), 0)
        .unwrap();
    assert!(matches!(attempt, Attempt::Narrow(1)));
}

#[test]
fn compare_typed_rows_by_input_not_order() {
    let bag = |rows: Vec<Vec<Value>>, truncated| {
        let mut t = observed("1", &[Some(Integer(1))]);
        let row_count = rows.len() as u64;
        t.steps[0].sample.as_mut().unwrap().2 = Answer::Rows(
            ResultSet {
                columns: vec![
                    Column {
                        name: "key".into(),
                        node_id: None,
                    },
                    Column {
                        name: "scalar".into(),
                        node_id: Some(NodeId::new("1", 0)),
                    },
                ],
                rows,
            },
            ProbeRows {
                row_count,
                truncated,
                limit: 10,
                skipped: vec![],
                children: None,
            },
            Some("scalar".into()),
        );
        t
    };
    let x = bag(
        vec![vec![Integer(1), Blank], vec![Integer(2), Double(-0.0)]],
        false,
    );
    let y = bag(
        vec![
            vec![Integer(2), Double(0.0)],
            vec![Integer(1), Value::String(String::new())],
        ],
        false,
    );
    let mut f = Report::new(Some(cell(0)), 1, FindingKind::Difference).finding;
    // A real row-valued step has a scalar ancestor.
    let mut a = observed("COUNTROWS(Dispatch)", &[Some(Integer(2)), None]);
    let mut b = observed("COUNTROWS(Dispatch)", &[Some(Integer(1)), None]);
    a.steps[1] = x.steps.into_iter().next().unwrap();
    b.steps[1] = y.steps.into_iter().next().unwrap();
    difference::locate(&a.steps, &b.steps, &mut f, ["", ""]).unwrap();
    assert_eq!(f.iteration, Some([0, 1]));
    if let Some((_, _, Answer::Rows(_, info, _))) = &mut a.steps[1].sample {
        info.truncated = true;
    }
    assert!(difference(a, b).2.gap.is_some());

    let with_duplicate = |value, unique| {
        let mut tree = observed("COUNTROWS(Dispatch)", &[Some(Integer(value)), None]);
        let mut rows = vec![vec![Integer(1), Integer(value)]; 2];
        if unique {
            rows.push(vec![Integer(2), Integer(value)]);
        }
        tree.steps[1] = bag(rows, false).steps.remove(0);
        tree
    };
    let (_, _, f) = difference(with_duplicate(2, true), with_duplicate(3, true));
    assert_eq!(f.iteration, Some([2, 2]));
    assert!(f.gap.is_none());
    let (_, _, f) = difference(with_duplicate(2, false), with_duplicate(3, false));
    assert!(f.gap.is_some());

    let wrapper = |value, reverse| {
        let mut tree = observed(
            &format!("SUMX(Dispatch,VAR n=({value}) RETURN n)"),
            &[
                Some(Integer(value * 2)),
                Some(Integer(2)),
                None,
                None,
                None,
                None,
            ],
        );
        for (index, step) in tree.steps.iter_mut().enumerate().skip(2) {
            let mut rows = vec![
                vec![Integer(1), Integer(value)],
                vec![Integer(2), Integer(value)],
            ];
            if (index == 2) == reverse {
                rows.reverse();
            }
            step.sample = bag(rows, false).steps.remove(0).sample;
            step.node.refusal = None;
        }
        tree
    };
    let (x, y, f) = difference(wrapper(2, false), wrapper(3, true));
    assert_eq!((x.as_str(), y.as_str()), ("2", "3"));
    assert_eq!(f.iteration, Some([1, 0]));
    assert!(f.gap.is_none());
}
