use crate::rows;
use dax_model::*;
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, String>;
type Index<T> = BTreeMap<i64, T>;

fn required<T>(value: Option<T>, field: &str) -> Result<T> {
    value.ok_or_else(|| {
        format!("Missing {field}; check metadata permissions and compatibility level")
    })
}

fn decode<T: TryFrom<i64>>(value: Option<i64>, field: &str) -> Result<T> {
    let number = required(value, field)?;
    T::try_from(number).map_err(|_| format!("Unsupported {field}: {number}"))
}

fn data_type(value: Option<i64>) -> Result<Option<DataType>> {
    match value {
        None | Some(1 | 19) => Ok(None), // Automatic or Unknown
        _ => decode(value, "data type").map(Some),
    }
}

fn body(text: Option<String>, field: &str) -> Result<Expression> {
    required(optional_body(text), field)
}

fn optional_body(text: Option<String>) -> Option<Expression> {
    text.filter(|s| !s.trim().is_empty()).map(Into::into)
}

fn insert<T>(index: &mut Index<T>, id: i64, value: T, kind: &str) -> Result<()> {
    if id == 0 || index.insert(id, value).is_some() {
        return Err(format!("Invalid or duplicate {kind} ID"));
    }
    Ok(())
}

fn parent<T>(index: &mut Index<T>, id: i64) -> Result<&mut T> {
    required(index.get_mut(&id), "metadata parent")
}

fn take<T>(index: &mut Index<T>, id: Option<i64>, kind: &str) -> Result<Option<T>> {
    id.filter(|&id| id != 0)
        .map(|id| required(index.remove(&id), kind))
        .transpose()
}

// The engine gives both a forward reference and an owner on the definition.
// Check both, including object type: IDs alone are not unique across kinds.
type Definitions = Index<(i64, i64, Option<String>)>;

fn definition(
    index: &mut Definitions,
    id: Option<i64>,
    owner: (i64, i64),
) -> Result<Option<Expression>> {
    let Some((kind, object, text)) = take(index, id, "referenced definition")? else {
        return Ok(None);
    };
    if (kind, object) != owner {
        return Err("Mismatched definition owner".into());
    }
    Ok(Some(body(text, "definition expression")?))
}

struct Columns(Index<(i64, String)>);

impl Columns {
    fn name(&self, table: i64, id: i64) -> Result<String> {
        let (owner, name) = required(self.0.get(&id), "referenced column")?;
        if *owner != table {
            return Err("Referenced column belongs to another table".into());
        }
        Ok(name.clone())
    }

    fn endpoint(&self, tables: &Index<Table>, table: i64, column: i64) -> Result<ColumnRef> {
        Ok(ColumnRef {
            table: required(tables.get(&table), "relationship table")?
                .name
                .clone(),
            column: self.name(table, column)?,
        })
    }
}

impl rows::Rows {
    pub fn build(self) -> Result<Model> {
        let [root]: [_; 1] = self
            .models
            .try_into()
            .map_err(|_| "Expected one TMSCHEMA_MODEL row; check model metadata permissions")?;
        let mut model = Model {
            preview: self.preview,
            name: required(root.name, "model name")?,
            culture: root.culture,
            default_mode: decode(root.default_mode, "model default mode")?,
            ..Model::default()
        };
        let mut formats = Index::new();
        for f in self.formats {
            insert(
                &mut formats,
                f.id,
                (f.object_type, f.object_id, f.expression),
                "format",
            )?;
        }
        let mut details = Index::new();
        for d in self.details {
            insert(
                &mut details,
                d.id,
                (d.object_type, d.object_id, d.expression),
                "detail rows",
            )?;
        }
        let mut groups =
            calculation_groups(self.groups, self.items, self.selections, &mut formats)?;
        let mut tables = Index::new();
        for t in self.tables {
            let group = take(&mut groups, t.calculation_group_id, "calculation group")?;
            if group.as_ref().is_some_and(|(owner, _)| *owner != t.id) {
                return Err("Mismatched calculation group owner".into());
            }
            let table = Table {
                name: t.name,
                description: t.description,
                is_hidden: required(t.is_hidden, "table visibility")?,
                is_private: required(t.is_private, "table privacy flag")?,
                default_detail_rows: definition(
                    &mut details,
                    t.default_detail_rows_definition_id,
                    (3, t.id),
                )?,
                calculation_group: group.map(|(_, g)| g),
                ..Table::default()
            };
            insert(&mut tables, t.id, table, "table")?;
        }
        let columns = columns(&mut tables, self.columns)?;
        let mut kpis = Index::new();
        for k in self.kpis {
            insert(&mut kpis, k.id, k, "KPI")?;
        }
        for m in self.measures {
            let mut measure = Measure {
                name: m.name,
                description: m.description,
                is_hidden: required(m.is_hidden, "measure visibility")?,
                data_type: data_type(m.data_type)?,
                expression: Some(body(m.expression, "measure expression")?),
                format_string: m.format_string,
                format_string_definition: definition(
                    &mut formats,
                    m.format_string_definition_id,
                    (8, m.id),
                )?,
                display_folder: m.display_folder,
                detail_rows: definition(&mut details, m.detail_rows_definition_id, (8, m.id))?,
                ..Measure::default()
            };
            if let Some(k) = take(&mut kpis, m.kpi_id, "KPI")? {
                if k.measure_id != m.id {
                    return Err("Mismatched KPI owner".into());
                }
                measure.kpi_target = optional_body(k.target_expression);
                measure.kpi_status = optional_body(k.status_expression);
                measure.kpi_trend = optional_body(k.trend_expression);
            }
            parent(&mut tables, m.table_id)?.measures.push(measure);
        }
        if !formats.is_empty() || !details.is_empty() || !kpis.is_empty() || !groups.is_empty() {
            return Err(
                "Unattached format, detail rows, KPI or calculation group definition".into(),
            );
        }
        partitions(&mut tables, self.partitions, self.coverage)?;
        hierarchies(&mut tables, &columns, self.hierarchies, self.levels)?;
        for c in self.calendars {
            parent(&mut tables, c.table_id)?.calendars.push(Calendar {
                name: c.name,
                source: None,
            });
        }
        for f in self.functions {
            model.functions.push(Function {
                name: f.name,
                source: None,
                description: f.description,
                is_hidden: required(f.is_hidden, "function visibility")?,
                expression: Some(body(f.expression, "function expression")?),
            });
        }
        for r in self.relationships {
            if r.type_ != Some(1) {
                return Err("Expected a single-column relationship".into());
            }
            model.relationships.push(Relationship {
                name: required(r.name, "relationship name")?,
                source: None,
                from_source: None,
                to_source: None,
                from: Some(columns.endpoint(&tables, r.from_table_id, r.from_column_id)?),
                to: Some(columns.endpoint(&tables, r.to_table_id, r.to_column_id)?),
                from_cardinality: decode(r.from_cardinality, "from cardinality")?,
                to_cardinality: decode(r.to_cardinality, "to cardinality")?,
                is_active: required(r.is_active, "relationship activity")?,
                cross_filtering: decode(r.cross_filtering_behavior, "cross filtering")?,
                security_filtering: decode(r.security_filtering_behavior, "security filtering")?,
                date_only: match r.join_on_date_behavior {
                    Some(1) => false,
                    Some(2) => true,
                    _ => return Err("Missing or unsupported date join behavior".into()),
                },
            });
        }
        model.roles = roles(
            &tables,
            &columns,
            self.roles,
            self.table_permissions,
            self.column_permissions,
        )?;
        model.tables = tables.into_values().collect();
        Ok(model)
    }
}

fn columns(tables: &mut Index<Table>, rows: Vec<rows::Column>) -> Result<Columns> {
    let mut names = Columns(Index::new());
    // A sort-by column may appear later. Never expose the engine's row number.
    for c in rows.iter().filter(|c| c.type_ != Some(3)) {
        let name = required(
            c.explicit_name.as_ref().or(c.inferred_name.as_ref()),
            "column name",
        )?;
        insert(&mut names.0, c.id, (c.table_id, name.clone()), "column")?;
    }
    for c in rows {
        let table = parent(tables, c.table_id)?;
        let expression = match c.type_ {
            Some(3) => continue,
            Some(2) => Some(body(c.expression, "calculated column expression")?),
            Some(1 | 4) => None,
            _ => return Err("Missing or unsupported column type".into()),
        };
        table.columns.push(Column {
            name: names.name(c.table_id, c.id)?,
            source: None,
            description: c.description,
            data_type: data_type(c.explicit_data_type)?.or(data_type(c.inferred_data_type)?),
            is_hidden: required(c.is_hidden, "column visibility")?,
            is_key: required(c.is_key, "column key flag")?,
            is_unique: c.is_unique.unwrap_or(false),
            is_nullable: c.is_nullable,
            is_calculated_table_column: c.type_ == Some(4),
            source_column: c.source_column,
            expression,
            sort_by_column: c
                .sort_by_column_id
                .filter(|&id| id != 0)
                .map(|id| names.name(c.table_id, id))
                .transpose()?,
            format_string: c.format_string,
            display_folder: c.display_folder,
        });
    }
    Ok(names)
}

fn partitions(
    tables: &mut Index<Table>,
    rows: Vec<rows::Partition>,
    definitions: Vec<rows::Coverage>,
) -> Result<()> {
    let mut coverage = Index::new();
    for d in definitions {
        insert(
            &mut coverage,
            d.id,
            (d.partition_id, d.expression),
            "data coverage",
        )?;
    }
    for p in rows {
        let table = parent(tables, p.table_id)?;
        if p.type_ == Some(7) {
            required(
                table.calculation_group.as_ref(),
                "group for calculation group partition",
            )?;
            continue;
        }
        let kind = decode(p.type_, "partition kind")?;
        let expression = match kind {
            PartitionKind::Calculated => {
                Some(body(p.query_definition, "calculated partition expression")?)
            }
            PartitionKind::M => optional_body(p.query_definition),
            _ => None,
        };
        let coverage = match take(
            &mut coverage,
            p.data_coverage_definition_id,
            "data coverage",
        )? {
            Some((owner, text)) if owner == p.id => {
                Some(body(Some(text), "data coverage expression")?)
            }
            Some(_) => return Err("Mismatched data coverage owner".into()),
            None => None,
        };
        table.partitions.push(Partition {
            name: required(p.name, "partition name")?,
            source: None,
            kind,
            mode: decode(p.mode, "partition mode")?,
            expression,
            coverage,
        });
    }
    if !coverage.is_empty() {
        return Err("Unattached partition coverage".into());
    }
    Ok(())
}

fn hierarchies(
    tables: &mut Index<Table>,
    columns: &Columns,
    rows: Vec<rows::Hierarchy>,
    mut levels: Vec<rows::Level>,
) -> Result<()> {
    let mut index = Index::new();
    for h in rows {
        let hierarchy = Hierarchy {
            name: h.name,
            is_hidden: required(h.is_hidden, "hierarchy visibility")?,
            ..Hierarchy::default()
        };
        insert(&mut index, h.id, (h.table_id, hierarchy), "hierarchy")?;
    }
    levels.sort_by_key(|l| l.ordinal);
    for l in levels {
        let (table, h) = parent(&mut index, l.hierarchy_id)?;
        if l.ordinal != Some(h.levels.len() as i64) {
            return Err("Missing or invalid hierarchy level ordinal".into());
        }
        h.levels.push(Level {
            name: l.name,
            source: None,
            column: Some(columns.name(*table, l.column_id)?),
        });
    }
    for (owner, hierarchy) in index.into_values() {
        parent(tables, owner)?.hierarchies.push(hierarchy);
    }
    Ok(())
}

fn calculation_groups(
    rows: Vec<rows::CalculationGroup>,
    mut items: Vec<rows::CalculationItem>,
    selections: Vec<rows::CalculationExpression>,
    formats: &mut Definitions,
) -> Result<Index<(i64, CalculationGroup)>> {
    let mut index = Index::new();
    for g in rows {
        let group = CalculationGroup {
            precedence: decode(g.precedence, "calculation group precedence")?,
            ..CalculationGroup::default()
        };
        insert(&mut index, g.id, (g.table_id, group), "calculation group")?;
    }
    // -1 is unspecified. Preserve row order for ties; explicit ordinals can have gaps.
    items.sort_by_key(|i| i.ordinal.unwrap_or(-1));
    for i in items {
        let (_, group) = parent(&mut index, i.calculation_group_id)?;
        if i.ordinal.is_some_and(|ordinal| ordinal < -1) {
            return Err("Invalid calculation item ordinal".into());
        }
        group.items.push(CalculationItem {
            name: i.name,
            source: None,
            description: i.description,
            expression: Some(body(i.expression, "calculation item expression")?),
            format_string_definition: definition(
                formats,
                i.format_string_definition_id,
                (47, i.id),
            )?,
        });
    }
    for s in selections {
        let (_, group) = parent(&mut index, s.calculation_group_id)?;
        let slot = match s.selection_mode {
            Some(1) => &mut group.multiple_or_empty_selection,
            Some(2) => &mut group.no_selection,
            _ => return Err("Missing or unsupported calculation selection mode".into()),
        };
        if slot.is_some() {
            return Err("Duplicate calculation selection mode".into());
        }
        *slot = Some(Selection {
            expression: Some(body(s.expression, "selection expression")?),
            format_string_definition: definition(
                formats,
                s.format_string_definition_id,
                (59, s.id),
            )?,
        });
    }
    Ok(index)
}

fn roles(
    tables: &Index<Table>,
    columns: &Columns,
    rows: Vec<rows::Role>,
    table_rows: Vec<rows::TablePermission>,
    column_rows: Vec<rows::ColumnPermission>,
) -> Result<Vec<Role>> {
    let mut roles = Index::new();
    for r in rows {
        let role = Role {
            name: r.name,
            permission: decode(r.model_permission, "model permission")?,
            ..Role::default()
        };
        insert(&mut roles, r.id, role, "role")?;
    }
    let mut permissions = Index::new();
    for t in table_rows {
        let permission = TablePermission {
            table: required(tables.get(&t.table_id), "permission table")?
                .name
                .clone(),
            filter: optional_body(t.filter_expression),
            metadata: decode(t.metadata_permission, "table metadata permission")?,
            ..TablePermission::default()
        };
        insert(
            &mut permissions,
            t.id,
            (t.role_id, t.table_id, permission),
            "table permission",
        )?;
    }
    for c in column_rows {
        let (_, table, permission) = parent(&mut permissions, c.table_permission_id)?;
        permission.columns.push(ColumnPermission {
            column: columns.name(*table, c.column_id)?,
            source: None,
            metadata: decode(c.metadata_permission, "column metadata permission")?,
        });
    }
    for (role, _, permission) in permissions.into_values() {
        parent(&mut roles, role)?.tables.push(permission);
    }
    Ok(roles.into_values().collect())
}
