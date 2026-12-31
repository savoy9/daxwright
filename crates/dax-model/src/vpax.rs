//! DaxModel.json in sql-bi/VertiPaq-Analyzer (MIT). The export is evidence
//! about a model at extraction time, never a replacement for Model.bim.
use super::*;
use alloc::{collections::BTreeMap, format};
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Fact<T> {
    pub value: T,
    /// ExtractionDate as written, without guessing a missing time zone.
    pub exported_at: Option<Arc<str>>,
}

#[derive(Clone, Debug, Default)]
pub struct Export {
    /// A full definition is available from Model.bim or the receiving model.
    pub has_definition: bool,
    pub has_table_list: bool,
    pub exported_at: Option<Arc<str>>,
    /// Extractor setting, not a guarantee that every relationship was scanned.
    pub statistics_enabled: Option<Fact<bool>>,
    pub tables: BTreeMap<String, TableStats>,
    pub relationships: Vec<RelationshipStats>,
}

impl Model {
    /// Keep the current definition and only matching table/column facts.
    /// Relationship endpoints may have changed even when names still match.
    pub fn attach_stats(&mut self, mut export: Export) {
        let mut tables = BTreeMap::new();
        for table in &self.tables {
            if let Some(mut stats) = export.tables.remove(&table.name) {
                let mut columns = BTreeMap::new();
                for column in &table.columns {
                    if let Some(facts) = stats.columns.remove(&column.name) {
                        columns.insert(column.name.clone(), facts);
                    }
                }
                stats.columns = columns;
                tables.insert(table.name.clone(), stats);
            }
        }
        self.vpax = Some(Export {
            has_definition: self.partial_reason().is_none(),
            tables,
            ..Default::default()
        });
    }
}

#[derive(Clone, Debug, Default)]
pub struct TableStats {
    pub rows: Option<Fact<u64>>,
    pub columns: BTreeMap<String, ColumnStats>,
}

#[derive(Clone, Debug)]
pub struct ColumnStats {
    pub distinct: Option<Fact<u64>>,
    pub total_bytes: Option<Fact<u64>>,
    pub encoding: Option<Fact<String>>,
}

#[derive(Clone, Debug)]
pub struct RelationshipStats {
    pub name: Option<String>,
    pub from: Option<ColumnRef>,
    pub to: Option<ColumnRef>,
    pub unmatched_keys: Option<Fact<u64>>,
}

type Result<T> = core::result::Result<T, String>;

struct Endpoint {
    column: ColumnRef,
    direct_query: bool,
    direct_lake: bool,
    resident: bool,
}

// StatExtractor.LoadRelationshipStatistics can skip either storage mode.
// The export omits its internal DMV ids, so require both exported endpoints.
fn scanned(settings: &Value, from: &Endpoint, to: &Endpoint) -> bool {
    let dq = from.direct_query || to.direct_query;
    let lake = from.direct_lake || to.direct_lake;
    (!dq && !lake)
        || (from.resident && to.resident)
        || (dq && settings["DirectQueryMode"] == 1)
        || (lake && matches!(settings["DirectLakeMode"].as_u64(), Some(1 | 2)))
}

/// Read the two optional UTF-8 parts of a VPAX package. The caller handles ZIP.
pub fn load(bim: Option<&str>, metadata: Option<&str>) -> Result<Load> {
    let mut load = match bim {
        Some(text) => load_bim(text).map_err(|e| format!("Model.bim: {e}"))?,
        None => Load {
            model: Model::default(),
            diagnostics: Vec::new(),
        },
    };
    let mut export = Export {
        has_definition: bim.is_some(),
        ..Default::default()
    };
    if let Some(text) = metadata {
        let root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("DaxModel.json: {e}"))?;
        if !root.is_object() {
            return Err("Expected a DaxModel.json object.".into());
        }
        export.exported_at = string(&root, "ExtractionDate")?.map(Arc::from);
        export.has_table_list = root.get("Tables").is_some();
        let date = &export.exported_at;
        let settings = &root["ExtractorProperties"];
        if let Some(enabled) = settings.get("StatisticsEnabled").filter(|v| !v.is_null()) {
            export.statistics_enabled = Some(Fact {
                value: enabled.as_bool().ok_or("Invalid VPAX StatisticsEnabled")?,
                exported_at: date.clone(),
            });
        }
        let count = |v: &Value, key: &str| -> Result<Option<Fact<u64>>> {
            if v[key].is_null() {
                return Ok(None);
            }
            let value = v[key]
                .as_u64()
                .ok_or_else(|| format!("Invalid VPAX {key}"))?;
            Ok(Some(Fact {
                value,
                exported_at: date.clone(),
            }))
        };
        let mut columns = BTreeMap::new();
        for table in list(&root, "Tables")? {
            let table_name = name(table, "TableName")?;
            let mut stats = TableStats {
                rows: count(table, "RowsCount")?,
                ..Default::default()
            };
            for column in list(table, "Columns")? {
                if column["IsRowNumber"] == true {
                    continue;
                }
                let member = name(column, "ColumnName")?;
                if let Some(id) = column["$id"].as_str()
                    && columns
                        .insert(
                            id,
                            Endpoint {
                                column: ColumnRef {
                                    table: table_name.clone(),
                                    column: member.clone(),
                                },
                                direct_query: table["HasDirectQueryPartitions"] == true
                                    || table["HasDualPartitions"] == true,
                                direct_lake: table["HasDirectLakePartitions"] == true,
                                resident: list(column, "ColumnSegments")?
                                    .iter()
                                    .any(|segment| segment["IsResident"] == true),
                            },
                        )
                        .is_some()
                {
                    return Err("Duplicate VPAX column ID".into());
                }
                let facts = ColumnStats {
                    distinct: count(column, "ColumnCardinality")?,
                    total_bytes: count(column, "TotalSize")?,
                    encoding: string(column, "Encoding")?.map(|value| Fact {
                        value,
                        exported_at: date.clone(),
                    }),
                };
                if stats.columns.insert(member, facts).is_some() {
                    return Err("Duplicate VPAX column".into());
                }
            }
            if export.tables.insert(table_name, stats).is_some() {
                return Err("Duplicate VPAX table".into());
            }
        }
        for rel in list(&root, "Relationships")? {
            let endpoint = |key: &str| -> Result<Option<&Endpoint>> {
                let Some(id) = rel[key]["$ref"].as_str() else {
                    return Ok(None);
                };
                columns
                    .get(id)
                    .map(Some)
                    .ok_or_else(|| format!("Unknown VPAX {key} reference"))
            };
            let from = endpoint("FromColumn")?;
            let to = endpoint("ToColumn")?;
            let unmatched_keys = count(rel, "MissingKeys")?.filter(|fact| {
                fact.value > 0
                    || (export.statistics_enabled.as_ref().is_some_and(|f| f.value)
                        && from.zip(to).is_some_and(|(a, b)| scanned(settings, a, b)))
            });
            let stats = RelationshipStats {
                name: string(rel, "Name")?,
                from: from.map(|e| e.column.clone()),
                to: to.map(|e| e.column.clone()),
                unmatched_keys,
            };
            if stats.unmatched_keys.is_some()
                && stats.name.is_none()
                && (stats.from.is_none() || stats.to.is_none())
            {
                return Err("VPAX MissingKeys has no relationship name or endpoints".into());
            }
            export.relationships.push(stats);
        }
        if bim.is_none() {
            load.model = partial(&root)?;
        }
    } else if bim.is_none() {
        return Err("Expected Model.bim or DaxModel.json in VPAX.".into());
    }
    load.model.vpax = Some(export);
    Ok(load)
}

// Newtonsoft PreserveReferencesHandling.All wraps lists in {$id, $values}.
fn list<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    let Some(items) = v.get(key) else {
        return Ok(&[]);
    };
    let items = items
        .get("$values")
        .unwrap_or(items)
        .as_array()
        .ok_or_else(|| format!("Invalid VPAX {key} collection"))?;
    if items.iter().any(|item| !item.is_object()) {
        return Err(format!("Expected objects in VPAX {key}"));
    }
    Ok(items)
}

// Older versions serialized DaxName and DaxExpression as objects.
fn string(v: &Value, key: &str) -> Result<Option<String>> {
    let s = &v[key];
    if s.is_null() {
        return Ok(None);
    }
    s.as_str()
        .or_else(|| s["Name"].as_str())
        .or_else(|| s["Expression"].as_str())
        .map(|s| Some(s.into()))
        .ok_or_else(|| format!("Invalid VPAX {key}"))
}

fn name(v: &Value, key: &str) -> Result<String> {
    string(v, key)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing VPAX {key}"))
}

fn expression(v: &Value, key: &str) -> Result<Option<Expression>> {
    Ok(string(v, key)?.map(Expression::from))
}

fn partial(root: &Value) -> Result<Model> {
    let mut model = Model {
        name: string(root, "ModelName")?.unwrap_or_default(),
        ..Default::default()
    };
    for f in list(root, "Functions")? {
        model.functions.push(Function {
            name: name(f, "FunctionName")?,
            expression: expression(f, "FunctionExpression")?,
            ..Default::default()
        });
    }
    let mut tables = BTreeMap::new();
    for t in list(root, "Tables")? {
        let mut table = Table {
            name: name(t, "TableName")?,
            default_detail_rows: expression(t, "DefaultDetailRowsExpression")?,
            ..Default::default()
        };
        if let Some(id) = t["$id"].as_str() {
            tables.insert(id, table.name.clone());
        }
        if let Some(body) = expression(t, "TableExpression")? {
            table.partitions.push(Partition {
                name: table.name.clone(),
                source: None,
                kind: PartitionKind::Calculated,
                mode: Mode::Default,
                expression: Some(body),
                coverage: None,
            });
        }
        for c in list(t, "Columns")? {
            if c["IsRowNumber"] == true {
                continue;
            }
            table.columns.push(Column {
                name: name(c, "ColumnName")?,
                expression: expression(c, "ColumnExpression")?,
                ..Default::default()
            });
        }
        for m in list(t, "Measures")? {
            table.measures.push(Measure {
                name: name(m, "MeasureName")?,
                expression: expression(m, "MeasureExpression")?,
                format_string_definition: expression(m, "FormatStringExpression")?,
                detail_rows: expression(m, "DetailRowsExpression")?,
                kpi_target: expression(m, "KpiTargetExpression")?,
                kpi_status: expression(m, "KpiStatusExpression")?,
                kpi_trend: expression(m, "KpiTrendExpression")?,
                ..Default::default()
            });
        }
        for h in list(t, "UserHierarchies")? {
            table.hierarchies.push(Hierarchy {
                name: name(h, "HierarchyName")?,
                ..Default::default()
            });
        }
        if let Some(group) = t.get("CalculationGroup").filter(|g| !g.is_null()) {
            let selection = |key: &str| -> Result<Option<Selection>> {
                let body = expression(group, &format!("{key}Expression"))?;
                let format = expression(group, &format!("{key}FormatStringExpression"))?;
                Ok((body.is_some() || format.is_some()).then_some(Selection {
                    expression: body,
                    format_string_definition: format,
                }))
            };
            let mut cg = CalculationGroup {
                no_selection: selection("NoSelection")?,
                multiple_or_empty_selection: selection("MultipleOrEmptySelection")?,
                ..Default::default()
            };
            for i in list(group, "CalculationItems")? {
                cg.items.push(CalculationItem {
                    name: name(i, "ItemName")?,
                    expression: expression(i, "ItemExpression")?,
                    format_string_definition: expression(i, "FormatStringDefinition")?,
                    ..Default::default()
                });
            }
            table.calculation_group = Some(cg);
        }
        model.tables.push(table);
    }
    for r in list(root, "Roles")? {
        let mut role = Role {
            name: name(r, "RoleName")?,
            ..Default::default()
        };
        for p in list(r, "TablePermissions")? {
            let table = match p["Table"]["$ref"].as_str() {
                Some(id) => tables
                    .get(id)
                    .ok_or("Unknown VPAX table reference")?
                    .clone(),
                None => name(&p["Table"], "TableName")?,
            };
            role.tables.push(TablePermission {
                table,
                filter: expression(p, "FilterExpression")?,
                ..Default::default()
            });
        }
        model.roles.push(role);
    }
    Ok(model)
}
