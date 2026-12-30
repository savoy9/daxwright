use super::*;
use dax_contract::{
    Column,
    DifferenceKind::{ColumnNames, ColumnTypes, Grain, Order, Rows},
    ScalarType as Ty,
    Value::{Blank, Currency, DateTime, Double, Integer},
};

fn set(rows: Vec<Vec<Value>>) -> ResultSet {
    ResultSet {
        columns: ["[k]", "[v]"]
            .map(|name| Column {
                name: name.into(),
                node_id: None,
            })
            .into(),
        rows,
    }
}

fn compare(
    left: &ResultSet,
    right: &ResultSet,
    types: &[ScalarType],
    order: &[String],
    keys: &[String],
) -> Result<Vec<DifferenceKind>, String> {
    let mut pair = QueryPair {
        subject: "test".into(),
        left: 0,
        right: 1,
        coverage: vec![],
        differences: 0,
        first_differences: vec![],
    };
    compare_set(
        &mut pair,
        Table {
            set: left,
            types: &[Ty::Integer, Ty::Variant],
            order,
        },
        Table {
            set: right,
            types,
            order,
        },
        keys,
        "default".into(),
    )?;
    Ok(pair.first_differences.into_iter().map(|d| d.kind).collect())
}

const TYPES: &[ScalarType] = &[Ty::Integer, Ty::Variant];

#[test]
fn wrap_each_table_without_touching_definitions_order_or_comments() {
    let mut runner = Runner::new(crate::DEFAULT_BUDGET);
    let text = "DEFINE VAR n = @p\nEVALUATE {n} ORDER BY [Value] DESC\nEVALUATE VALUES('Line Items'[Id]) // EVALUATE\nORDER BY 'Line Items'[Id]";
    let statement = Statement::new(&mut runner, text).unwrap();
    assert_eq!(statement.orders[0], ["[Value]"]);
    assert_eq!(statement.orders[1], ["Line Items[Id]"]);
    assert_eq!(statement.filtered(None), text);
    let result = statement.filtered(Some("T[K] = 1 // comment"));
    assert_eq!(result.matches("CALCULATETABLE(").count(), 2);
    assert!(result.starts_with("DEFINE VAR n = @p\nEVALUATE CALCULATETABLE("));
    runner
        .prepare(Dax::Query(&result), &Edits::default())
        .unwrap();
    assert!(Statement::new(&mut runner, "EVALUATE {1} ORDER BY ABS([Value])").is_err());
}

#[test]
fn filter_only_the_evaluate_expression_after_a_shaped_table() {
    let mut runner = Runner::new(crate::DEFAULT_BUDGET);
    let definitions = r#"DEFINE TABLE Panel = ROW("v", VAR.P(T[X]))
        WITH VISUAL SHAPE AXIS ROWS GROUP [v] ORDER BY [v] DENSIFY "Padded"
        VAR cutoff = T.INV.2T(0.1, 2)"#;
    let text = format!("{definitions} EVALUATE Panel ORDER BY [Padded]");
    let statement = Statement::new(&mut runner, &text).unwrap();
    assert_eq!(statement.orders, [["[Padded]"]]);
    assert_eq!(
        statement.filtered(Some("T[X] > cutoff")),
        format!(
            "{definitions} EVALUATE CALCULATETABLE(\nPanel,\nKEEPFILTERS(\nT[X] > cutoff\n)) ORDER BY [Padded]"
        )
    );
}

#[test]
fn empty_results_still_have_a_schema() {
    let a = set(vec![]);
    let mut b = a.clone();
    b.columns[1].name = "[V]".into();
    assert_eq!(
        compare(&a, &b, &[Ty::Integer, Ty::String], &[], &[]).unwrap(),
        [ColumnNames, ColumnTypes]
    );
    assert_eq!(compare(&a, &a, TYPES, &[], &[]).unwrap(), []);
    assert!(compare(&a, &a, &[Ty::Integer], &[], &[]).is_err());
    assert!(compare(&a, &set(vec![vec![Blank]]), TYPES, &[], &[]).is_err());
}

#[test]
fn unordered_bags_and_tied_keys_preserve_multiplicity() {
    let row = |k, v| vec![Integer(k), Integer(v)];
    let a = set(vec![row(1, 2), row(1, 3), row(2, 1)]);
    let b = set(vec![row(1, 3), row(1, 2), row(2, 1)]);
    let c = set(vec![row(2, 1), row(1, 3), row(1, 2)]);
    let order = &["[k]".into()];
    assert!(compare(&a, &b, TYPES, order, &[]).unwrap().is_empty());
    assert!(compare(&a, &c, TYPES, &[], &[]).unwrap().is_empty());
    assert_eq!(compare(&a, &c, TYPES, order, &[]).unwrap(), [Order]);
    let d = set(vec![row(1, 2), row(2, 1), row(2, 1)]);
    assert_eq!(compare(&a, &d, TYPES, &[], order).unwrap(), [Grain, Rows]);
    assert_eq!(compare(&a, &d, TYPES, &[], &[]).unwrap(), [Grain, Rows]);
    let e = set(vec![row(1, 2), row(1, 2), row(2, 1)]);
    assert_eq!(compare(&d, &e, TYPES, &[], &[]).unwrap(), [Rows]);
    assert!(compare(&a, &a, TYPES, &["[missing]".into()], &[]).is_err());
}

#[test]
fn unbindable_text_uses_the_same_fallback_as_carriage_returns() {
    for s in ["a\0", "b\u{1f}", "\u{fffe}", "a\r"] {
        assert!(
            probe_inputs([Value::String(s.into()), Value::String("B".into())].iter()).is_none()
        );
    }
    assert!(
        probe_inputs([Value::String("a\n".into()), Value::String("B".into())].iter()).is_some()
    );
}

#[test]
fn order_resolves_unique_projected_names() {
    let mut a = set(vec![]);
    a.columns[0].name = "Lines[OrderID]".into();
    a.columns[1].name = "[Étage]".into();
    for label in ["[OrderID]", "[étage]"] {
        assert_eq!(compare(&a, &a, TYPES, &[label.into()], &[]).unwrap(), []);
    }
    a.columns[1].name = "Other[OrderID]".into();
    assert!(compare(&a, &a, TYPES, &["[OrderID]".into()], &[]).is_err());
    assert!(compare(&a, &a, TYPES, &["Wrong[OrderID]".into()], &[]).is_err());
}

#[test]
fn signed_zero_does_not_change_grain() {
    let a = set(vec![vec![Double(-0.), Integer(1)]]);
    let b = set(vec![vec![Double(0.), Integer(2)]]);
    assert_eq!(
        compare(&a, &b, TYPES, &[], &["[k]".into()]).unwrap(),
        [Rows]
    );
    let a = set(vec![
        vec![Double(-0.), Integer(1)],
        vec![Double(0.), Integer(1)],
    ]);
    let b = set(vec![vec![Double(0.), Integer(2)]; 2]);
    assert_eq!(compare(&a, &b, TYPES, &[], &[]).unwrap(), [Rows]);
}

#[test]
fn no_scalar_coercion_or_rounding() {
    for (x, y) in [
        (Blank, Integer(0)),
        (Blank, Value::String("".into())),
        (Integer(1), Double(1.)),
        (Currency(i64::MAX), Currency(i64::MAX - 1)),
        (
            DateTime("2026-01-01T00:00:00".into()),
            DateTime("2026-01-01T00:00:00.010".into()),
        ),
    ] {
        let one = |v| set(vec![vec![Integer(1), v]]);
        assert_eq!(
            compare(&one(x), &one(y), TYPES, &[], &["[k]".into()]).unwrap(),
            [Rows]
        );
    }
}
