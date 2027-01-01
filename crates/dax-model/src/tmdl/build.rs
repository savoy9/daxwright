//! Project the combined declarations into the same types a metadata loader uses.

use super::*;

impl Loader {
    pub(super) fn model(&mut self, root: &Object, level: Option<i32>) -> Model {
        let mut tables: Vec<_> = root.all("table").map(|t| self.table(t, level)).collect();
        tables.sort_by_cached_key(|t| self.table_order.get(&t.name).copied().unwrap_or(usize::MAX));
        for perspective in root.all("perspective") {
            for table in &mut tables {
                if let Some(members) = perspective.find("perspectivetable", &table.name) {
                    let all = members.flag("includeall");
                    if all {
                        table
                            .include_all_perspectives
                            .push(perspective.name.clone());
                    }
                    for measure in &mut table.measures {
                        if all || members.find("perspectivemeasure", &measure.name).is_some() {
                            measure.perspectives.push(perspective.name.clone());
                        }
                    }
                }
            }
        }
        Model {
            vpax: None,
            files: core::mem::take(&mut self.files),
            has_measure_families: false,
            external: Default::default(),
            name: root.name.clone(),
            source: root.source.clone(),
            culture: root.string("culture"),
            default_mode: root.decoded("defaultmode").unwrap_or_default(),
            tables,
            relationships: root
                .all("relationship")
                .map(|r| self.relationship(root, r))
                .collect(),
            functions: root
                .all("function")
                .map(|f| Function {
                    name: f.name.clone(),
                    source: f.source.clone(),
                    description: f.description(),
                    is_hidden: f.flag("ishidden"),
                    expression: f.expression("expression"),
                })
                .collect(),
            roles: root.all("role").map(|r| self.role(root, r)).collect(),
            preview: Some(root.preview()),
        }
    }

    fn table(&mut self, t: &Object, level: Option<i32>) -> Table {
        let partitions: Vec<_> = t.all("partition").filter_map(partition).collect();
        let calculated = partitions
            .iter()
            .any(|p| p.kind == PartitionKind::Calculated);
        let columns = t
            .all("column")
            .map(|c| {
                if level.is_some_and(|l| l < 1707)
                    && let Some(field) = c.fields.get("stringindexingbehavior")
                {
                    self.error(
                        "compatibility-level",
                        field.at.clone(),
                        "stringIndexingBehavior requires compatibility level 1707 or later".into(),
                    );
                }
                Column {
                    name: c.name.clone(),
                    source: c.source.clone(),
                    description: c.description(),
                    data_type: c.decoded("datatype"),
                    is_hidden: c.flag("ishidden"),
                    is_key: c.flag("iskey"),
                    is_unique: c.flag("isunique"),
                    is_nullable: c.text("isnullable").map(|_| c.flag("isnullable")),
                    is_calculated_table_column: calculated && !c.fields.contains_key("expression"),
                    source_column: c.string("sourcecolumn"),
                    expression: c.expression("expression"),
                    sort_by_column: self.local_column(t, c, "sortbycolumn"),
                    format_string: c.string("formatstring"),
                    display_folder: c.string("displayfolder"),
                }
            })
            .collect();
        Table {
            name: t.name.clone(),
            source: t.source.clone(),
            description: t.description(),
            is_hidden: t.flag("ishidden"),
            is_private: t.flag("isprivate"),
            is_auto_date: ["__PBI_LocalDateTable", "__PBI_TemplateDateTable"]
                .iter()
                .any(|name| t.find("annotation", name).is_some_and(|a| a.flag("value"))),
            default_detail_rows: t.definition("defaultdetailrowsdefinition"),
            columns,
            measures: t.all("measure").map(measure).collect(),
            include_all_perspectives: Vec::new(),
            hierarchies: t
                .all("hierarchy")
                .map(|h| Hierarchy {
                    name: h.name.clone(),
                    source: h.source.clone(),
                    is_hidden: h.flag("ishidden"),
                    levels: h
                        .all("level")
                        .map(|l| Level {
                            name: l.name.clone(),
                            source: l.source.clone(),
                            column: self.local_column(t, l, "column"),
                        })
                        .collect(),
                })
                .collect(),
            calendars: t
                .all("calendar")
                .map(|c| Calendar {
                    name: c.name.clone(),
                    source: c.source.clone(),
                })
                .collect(),
            partitions,
            calculation_group: t.child("calculationgroup").map(group),
        }
    }

    fn local_column(&mut self, t: &Object, obj: &Object, key: &str) -> Option<String> {
        let field = obj.fields.get(key)?;
        let path = split_path(field.value.text());
        let name = match path.as_slice() {
            [name] => Some(name),
            [table, name] if table.to_lowercase() == t.name.to_lowercase() => Some(name),
            _ => None,
        };
        let column = name
            .filter(|_| dax_tmdl::is_reference(field.value.text()))
            .and_then(|name| t.find("column", name));
        if column.is_none() {
            self.error(
                "unknown-column",
                field.at.clone(),
                format!("cannot find column {} in {}", field.value.text(), t.name),
            );
        }
        column.map(|c| c.name.clone())
    }

    fn endpoint(&mut self, root: &Object, r: &Object, key: &str) -> Option<ColumnRef> {
        let field = r.fields.get(key)?;
        let path = split_path(field.value.text());
        if dax_tmdl::is_reference(field.value.text())
            && let [table, column] = path.as_slice()
            && let Some(t) = root.find("table", table)
            && let Some(c) = t.find("column", column)
        {
            return Some(ColumnRef {
                table: t.name.clone(),
                column: c.name.clone(),
            });
        }
        self.error(
            "invalid-relationship-target",
            field.at.clone(),
            format!(
                "{} does not identify a table and column",
                field.value.text()
            ),
        );
        None
    }

    fn relationship(&mut self, root: &Object, r: &Object) -> Relationship {
        Relationship {
            name: r.name.clone(),
            source: r.source.clone(),
            from_source: r
                .source
                .as_ref()
                .and(r.fields.get("fromcolumn"))
                .map(|f| f.at.clone()),
            to_source: r
                .source
                .as_ref()
                .and(r.fields.get("tocolumn"))
                .map(|f| f.at.clone()),
            from: self.endpoint(root, r, "fromcolumn"),
            to: self.endpoint(root, r, "tocolumn"),
            from_cardinality: r.decoded("fromcardinality").unwrap_or(Cardinality::Many),
            to_cardinality: r.decoded("tocardinality").unwrap_or(Cardinality::One),
            is_active: r.text("isactive").is_none() || r.flag("isactive"),
            cross_filtering: r
                .decoded("crossfilteringbehavior")
                .unwrap_or(CrossFiltering::OneDirection),
            security_filtering: r
                .decoded("securityfilteringbehavior")
                .unwrap_or(SecurityFiltering::OneDirection),
            date_only: r
                .text("joinondatebehavior")
                .is_some_and(|v| v.eq_ignore_ascii_case("datePartOnly") || v == "2"),
        }
    }

    fn permission_target<'a>(
        &mut self,
        parent: &'a Object,
        kind: &str,
        permission: &Object,
    ) -> Option<&'a Object> {
        let target = parent.find(kind, &permission.name);
        if target.is_none()
            && let Some(at) = permission
                .source
                .as_ref()
                .or_else(|| permission.fields.get("name").map(|f| &f.at))
        {
            self.error(
                "invalid-permission-target",
                at.clone(),
                format!("cannot find {kind} {}", permission.name),
            );
        }
        target
    }

    fn role(&mut self, root: &Object, r: &Object) -> Role {
        let tables = r
            .all("tablepermission")
            .filter_map(|p| {
                let table = self.permission_target(root, "table", p)?;
                let columns = p
                    .all("columnpermission")
                    .filter_map(|c| {
                        let column = self.permission_target(table, "column", c)?;
                        Some(ColumnPermission {
                            column: column.name.clone(),
                            source: c.source.clone(),
                            metadata: c.decoded("metadatapermission").unwrap_or_default(),
                        })
                    })
                    .collect();
                Some(TablePermission {
                    table: table.name.clone(),
                    source: p.source.clone(),
                    filter: p.expression("filterexpression"),
                    metadata: p.decoded("metadatapermission").unwrap_or_default(),
                    columns,
                })
            })
            .collect();
        Role {
            name: r.name.clone(),
            source: r.source.clone(),
            permission: r.decoded("modelpermission").unwrap_or_default(),
            tables,
        }
    }
}

fn measure(m: &Object) -> Measure {
    let kpi = m.child("kpi");
    Measure {
        name: m.name.clone(),
        source: m.source.clone(),
        generated: None,
        perspectives: Vec::new(),
        description: m.description(),
        is_hidden: m.flag("ishidden"),
        data_type: m.decoded("datatype"),
        expression: m.expression("expression"),
        format_string: m.string("formatstring"),
        format_string_definition: m.definition("formatstringdefinition"),
        display_folder: m.string("displayfolder"),
        detail_rows: m.definition("detailrowsdefinition"),
        kpi_target: kpi.and_then(|k| k.expression("targetexpression")),
        kpi_status: kpi.and_then(|k| k.expression("statusexpression")),
        kpi_trend: kpi.and_then(|k| k.expression("trendexpression")),
    }
}

fn partition(p: &Object) -> Option<Partition> {
    if p.text("sourcetype")
        .is_some_and(|s| s.eq_ignore_ascii_case("calculationGroup") || s == "7")
    {
        return None;
    }
    let kind = p.decoded("sourcetype").unwrap_or_default();
    let expression = match kind {
        PartitionKind::Calculated | PartitionKind::M => p.definition("source"),
        _ => None,
    };
    Some(Partition {
        name: p.name.clone(),
        source: p.source.clone(),
        kind,
        mode: p.decoded("mode").unwrap_or(Mode::Default),
        expression,
        coverage: p.definition("datacoveragedefinition"),
    })
}

fn group(g: &Object) -> CalculationGroup {
    let selection = |s: &Object| Selection {
        expression: s.expression("expression"),
        format_string_definition: s.definition("formatstringdefinition"),
    };
    CalculationGroup {
        source: g.source.clone(),
        precedence: g.integer("precedence").unwrap_or_default(),
        items: g
            .all("calculationitem")
            .map(|i| CalculationItem {
                name: i.name.clone(),
                source: i.source.clone(),
                description: i.description(),
                expression: i.expression("expression"),
                format_string_definition: i.definition("formatstringdefinition"),
            })
            .collect(),
        no_selection: g.child("noselectionexpression").map(selection),
        multiple_or_empty_selection: g.child("multipleoremptyselectionexpression").map(selection),
    }
}
