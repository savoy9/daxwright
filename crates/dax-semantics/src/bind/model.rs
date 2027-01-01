use super::*;
use dax_model::{Expression, PartitionKind};

#[derive(Clone)]
pub struct BoundExpression<'a, B = Bindings> {
    pub expression: &'a Expression,
    pub kind: SourceKind,
    pub table: Option<&'a str>,
    pub object: &'a str,
    pub property: &'static str,
    /// Present only for a measure's value expression, not its KPI, format or detail rows.
    pub measure: Option<MeasureId>,
    pub bindings: B,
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
        let bindings = bind_cached(
            model,
            body.expression.text(),
            body.kind,
            body.table,
            None,
            &functions,
        );
        body.bound(bindings)
    })
}

impl<'a> ModelExpression<'a> {
    fn bound<B>(self, bindings: B) -> BoundExpression<'a, B> {
        let ModelExpression {
            expression,
            kind,
            table,
            object,
            property,
        } = self;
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
            bindings,
        }
    }
}

// These are the model inputs read by the binder. Preserve order and spelling
// (including for suggestions). Function bodies can change a caller's row shape;
// a measure's value cannot. Checks, cycles and file spans are always rebuilt.
#[derive(PartialEq)]
enum Name {
    Table(String, bool),
    Column(String),
    Calendar(String),
    Measure(String, [bool; 3]),
    Function(String, Option<String>),
}

struct Cached {
    table: Option<String>,
    kind: SourceKind,
    text: String,
    bindings: Bindings,
}

/// One editor model revision. A changed namespace invalidates every slot.
#[derive(Default)]
pub struct BindingCache {
    names: Vec<Name>,
    external: dax_model::ExternalNames,
    slots: Vec<Cached>,
    functions: FunctionShapes,
    #[cfg(test)]
    rebound: usize,
}

impl BindingCache {
    pub fn bind<'a>(&'a mut self, model: &'a Model) -> Vec<BoundExpression<'a, &'a Bindings>> {
        let mut names = Vec::new();
        for t in &model.tables {
            names.push(Name::Table(t.name.clone(), shape::inferred_columns(t)));
            names.extend(t.columns.iter().map(|c| Name::Column(c.name.clone())));
            names.extend(t.calendars.iter().map(|c| Name::Calendar(c.name.clone())));
            names.extend(t.measures.iter().map(|m| {
                Name::Measure(
                    m.name.clone(),
                    [
                        m.kpi_target.is_some(),
                        m.kpi_status.is_some(),
                        m.kpi_trend.is_some(),
                    ],
                )
            }));
        }
        names.extend(model.functions.iter().map(|f| {
            Name::Function(
                f.name.clone(),
                f.expression.as_ref().map(|e| e.text().into()),
            )
        }));
        if self.names != names || self.external != model.external {
            self.external.clone_from(&model.external);
            self.names = names;
            self.slots.clear();
            self.functions = FunctionShapes::default();
        }
        let bodies: Vec<_> = model_expressions(model).collect();
        #[cfg(test)]
        {
            self.rebound = 0;
        }
        self.slots.truncate(bodies.len());
        for (i, body) in bodies.iter().enumerate() {
            let text = body.expression.text();
            if self.slots.get(i).is_some_and(|s| {
                s.kind == body.kind && s.table.as_deref() == body.table && s.text == text
            }) {
                continue;
            }
            #[cfg(test)]
            {
                self.rebound += 1;
            }
            let slot = Cached {
                table: body.table.map(str::to_owned),
                kind: body.kind,
                text: text.into(),
                bindings: bind_cached(model, text, body.kind, body.table, None, &self.functions),
            };
            if i == self.slots.len() {
                self.slots.push(slot);
            } else {
                self.slots[i] = slot;
            }
        }
        bodies
            .into_iter()
            .zip(&self.slots)
            .map(|(body, slot)| body.bound(&slot.bindings))
            .collect()
    }
}

#[test]
fn edit_reuses_callers_but_refreshes_cycles_spans_and_names() {
    let load = |name: &str, value: &str| {
        let text = format!("table T\n\tmeasure {name} = {value}\n\tmeasure Caller = [Base]\n");
        dax_model::load_tmdl([("T.tmdl", text.as_str())])
    };
    let mut cache = BindingCache::default();
    let mut check = |load: dax_model::Load, rebound| {
        let bodies = cache.bind(&load.model);
        let diagnostics = crate::check_bound(&load, &bodies).diagnostics;
        assert_eq!(cache.rebound, rebound);
        let fresh = crate::check(&load, crate::Input::Model);
        assert_eq!(diagnostics, fresh.diagnostics);
        diagnostics
    };
    assert!(check(load("Base", "1"), 2).is_empty());
    assert!(!check(load("Base", "[Caller]"), 1).is_empty());
    assert_eq!(check(load("Other", "1"), 2)[0].code, "unknown-member");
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
