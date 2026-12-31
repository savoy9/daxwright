use super::*;
use dax_model::{Expression, PartitionKind};

pub struct BoundExpression<'a> {
    pub expression: &'a Expression,
    pub kind: SourceKind,
    pub table: Option<&'a str>,
    pub object: &'a str,
    pub property: &'static str,
    /// Present only for a measure's value expression, not its KPI, format or detail rows.
    pub measure: Option<MeasureId>,
    pub bindings: Bindings,
}

/// A model DAX body and its owner, before parsing or binding.
pub struct ModelExpression<'a> {
    pub expression: &'a Expression,
    pub kind: SourceKind,
    pub table: Option<&'a str>,
    pub object: &'a str,
    pub property: &'static str,
}

/// Visit every DAX body, excluding partitions in other languages. Parse on
/// demand so callers need not keep all the model's syntax trees resident.
pub fn bind_model<'a>(model: &'a Model) -> impl Iterator<Item = BoundExpression<'a>> {
    let functions = FunctionShapes::default();
    model_expressions(model).map(move |body| {
        let ModelExpression {
            expression,
            kind,
            table,
            object,
            property,
        } = body;
        let measure = table
            .filter(|_| kind == SourceKind::Measure)
            .map(|table| MeasureId {
                table: table.into(),
                name: object.into(),
            });
        BoundExpression {
            expression,
            kind,
            table,
            object,
            property,
            measure,
            bindings: bind_cached(model, expression.text(), kind, table, None, &functions),
        }
    })
}

/// Enumerate the same expressions and source kinds for syntax-only tools.
pub fn model_expressions<'a>(model: &'a Model) -> impl Iterator<Item = ModelExpression<'a>> {
    use SourceKind::*;
    let mut inputs = Vec::new();
    for t in &model.tables {
        let table = Some(t.name.as_str());
        let mut add = |kind, body, object: &'a str, property| {
            inputs.push((table, kind, body, object, property))
        };
        add(
            DetailRows,
            &t.default_detail_rows,
            &t.name,
            "table.defaultDetailRows",
        );
        for m in &t.measures {
            add(Measure, &m.expression, &m.name, "measure.expression");
            add(
                FormatStringExpression,
                &m.format_string_definition,
                &m.name,
                "measure.formatStringDefinition",
            );
            add(DetailRows, &m.detail_rows, &m.name, "measure.detailRows");
            add(
                SourceKind::Expression,
                &m.kpi_target,
                &m.name,
                "measure.kpiTarget",
            );
            add(
                SourceKind::Expression,
                &m.kpi_status,
                &m.name,
                "measure.kpiStatus",
            );
            add(
                SourceKind::Expression,
                &m.kpi_trend,
                &m.name,
                "measure.kpiTrend",
            );
        }
        for c in &t.columns {
            add(
                CalculatedColumn,
                &c.expression,
                &c.name,
                "column.expression",
            );
        }
        for p in &t.partitions {
            if p.kind == PartitionKind::Calculated {
                add(
                    CalculatedTable,
                    &p.expression,
                    &p.name,
                    "partition.expression",
                );
            }
            add(DataCoverage, &p.coverage, &p.name, "partition.coverage");
        }
        if let Some(group) = &t.calculation_group {
            for item in &group.items {
                add(
                    CalculationItem,
                    &item.expression,
                    &item.name,
                    "calculationItem.expression",
                );
                add(
                    FormatStringExpression,
                    &item.format_string_definition,
                    &item.name,
                    "calculationItem.formatStringDefinition",
                );
            }
            for (selection, value, format) in [
                (
                    &group.no_selection,
                    "calculationGroup.noSelection",
                    "calculationGroup.noSelectionFormat",
                ),
                (
                    &group.multiple_or_empty_selection,
                    "calculationGroup.multipleOrEmpty",
                    "calculationGroup.multipleOrEmptyFormat",
                ),
            ] {
                if let Some(selection) = selection {
                    add(CalculationItem, &selection.expression, &t.name, value);
                    add(
                        FormatStringExpression,
                        &selection.format_string_definition,
                        &t.name,
                        format,
                    );
                }
            }
        }
    }
    for f in &model.functions {
        inputs.push((
            None,
            UdfBody,
            &f.expression,
            f.name.as_str(),
            "function.expression",
        ));
    }
    for role in &model.roles {
        for permission in &role.tables {
            inputs.push((
                Some(permission.table.as_str()),
                RowLevelSecurity,
                &permission.filter,
                role.name.as_str(),
                "role.filter",
            ));
        }
    }
    inputs
        .into_iter()
        .filter_map(move |(table, kind, body, object, property)| {
            Some(ModelExpression {
                expression: body.as_ref()?,
                kind,
                table,
                object,
                property,
            })
        })
}
