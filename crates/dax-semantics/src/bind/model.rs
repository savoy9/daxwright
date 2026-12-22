use super::*;
use dax_model::{Expression, PartitionKind};

pub struct BoundExpression<'a> {
    pub expression: &'a Expression,
    pub kind: SourceKind,
    pub table: Option<&'a str>,
    /// Present only for a measure's value expression, not its KPI, format or detail rows.
    pub measure: Option<MeasureId>,
    pub bindings: Bindings,
}

/// Visit every DAX body, excluding partitions in other languages. Parse on
/// demand so callers need not keep all the model's syntax trees resident.
pub fn bind_model(model: &Model) -> impl Iterator<Item = BoundExpression<'_>> {
    use SourceKind::*;
    let mut inputs = Vec::new();
    for t in &model.tables {
        let table = Some(t.name.as_str());
        let mut add = |kind, body, measure| inputs.push((table, kind, body, measure));
        add(DetailRows, &t.default_detail_rows, None);
        for m in &t.measures {
            add(
                Measure,
                &m.expression,
                Some(MeasureId {
                    table: t.name.clone(),
                    name: m.name.clone(),
                }),
            );
            add(FormatStringExpression, &m.format_string_definition, None);
            add(DetailRows, &m.detail_rows, None);
            for kpi in [&m.kpi_target, &m.kpi_status, &m.kpi_trend] {
                add(SourceKind::Expression, kpi, None);
            }
        }
        for c in &t.columns {
            add(CalculatedColumn, &c.expression, None);
        }
        for p in &t.partitions {
            if p.kind == PartitionKind::Calculated {
                add(CalculatedTable, &p.expression, None);
            }
            add(DataCoverage, &p.coverage, None);
        }
        if let Some(group) = &t.calculation_group {
            for item in &group.items {
                add(CalculationItem, &item.expression, None);
                add(FormatStringExpression, &item.format_string_definition, None);
            }
            for selection in group
                .no_selection
                .iter()
                .chain(&group.multiple_or_empty_selection)
            {
                add(CalculationItem, &selection.expression, None);
                add(
                    FormatStringExpression,
                    &selection.format_string_definition,
                    None,
                );
            }
        }
    }
    for f in &model.functions {
        inputs.push((None, UdfBody, &f.expression, None));
    }
    for role in &model.roles {
        for permission in &role.tables {
            inputs.push((
                Some(permission.table.as_str()),
                RowLevelSecurity,
                &permission.filter,
                None,
            ));
        }
    }
    inputs
        .into_iter()
        .filter_map(move |(table, kind, body, measure)| {
            let expression = body.as_ref()?;
            Some(BoundExpression {
                expression,
                kind,
                table,
                measure,
                bindings: bind(model, expression.text(), kind, table),
            })
        })
}
