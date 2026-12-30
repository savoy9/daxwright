//! Project typed rows at the I/O boundary. Driver rows are non-exhaustive
//! and cannot be constructed for replay. Only persist fields used by binding.

use crate::failure;
use xmla_rs::{
    Connection, DiscoverRequest, Error, Value,
    tmschema::{self as tm, MetadataRow},
};

pub(super) type Id = u64;
type Ref = Option<Id>;
type Text = Option<String>;
type Number = Option<i64>;
type Flag = Option<bool>;

// Raw Discover represents unsignedLong values above i64::MAX as decimals.
pub(super) fn raw_id(value: &Value) -> Option<Id> {
    match value {
        Value::Integer(n) => (*n).try_into().ok(),
        Value::Decimal(n) if n.is_integer() => (*n).try_into().ok(),
        _ => None,
    }
}

/// Compatibility evidence for one XMLA catalog, not the TMSCHEMA_MODEL name.
#[derive(Clone, PartialEq)]
pub struct Catalog {
    name: String,
    pub(super) level: i64,
}

impl Catalog {
    pub(super) fn read(c: &mut Connection, expected: Option<&str>) -> Result<Self, String> {
        const NAME: &str = "DBSCHEMA_CATALOGS";
        let mut request = DiscoverRequest::new(NAME);
        if let Some(name) = expected {
            request = request.restrict("CATALOG_NAME", name);
        }
        let set = c.discover(&request).map_err(|e| failure(NAME, e))?;
        let column = |name: &str| {
            set.column_index(name)
                .ok_or_else(|| format!("{NAME}: missing {name}"))
        };
        Self::parse(
            &set.rows,
            column("CATALOG_NAME")?,
            column("COMPATIBILITY_LEVEL")?,
            expected,
        )
    }

    fn parse(
        rows: &[Vec<Value>],
        name: usize,
        level: usize,
        expected: Option<&str>,
    ) -> Result<Self, String> {
        let [row] = rows else {
            return Err("DBSCHEMA_CATALOGS: expected exactly one catalog.".into());
        };
        match (row.get(name), row.get(level)) {
            (Some(Value::Text(name)), Some(Value::Integer(level)))
                if !name.trim().is_empty() && expected.is_none_or(|s| s == name) && *level > 0 =>
            {
                Ok(Self {
                    name: name.clone(),
                    level: *level,
                })
            }
            _ => Err("DBSCHEMA_CATALOGS: unknown catalog or compatibility level.".into()),
        }
    }

    pub(super) fn verify(&self, after: &Self) -> Result<(), String> {
        if self != after {
            return Err("Catalog or compatibility level changed during the operation.".into());
        }
        Ok(())
    }

    pub(super) fn assemble(
        &self,
        rows: Rows,
        mut unavailable: Vec<&'static str>,
    ) -> Result<crate::LiveModel, String> {
        if (!rows.functions.is_empty() && !applicable(tm::Function::ROWSET, self.level))
            || (!rows.calendars.is_empty() && !applicable(tm::Calendar::ROWSET, self.level))
        {
            return Err("Model metadata contradicts the catalog compatibility level.".into());
        }
        unavailable.retain(|name| applicable(name, self.level));
        crate::assemble(rows, unavailable)
    }
}

fn applicable(rowset: &str, level: i64) -> bool {
    match rowset {
        tm::Calendar::ROWSET => level >= 1701,
        tm::Function::ROWSET => level >= 1702,
        _ => true,
    }
}

// The driver's is_unavailable() matches *any* message, including mixed failures.
fn only_unavailable(codes: impl IntoIterator<Item = Option<u32>>) -> bool {
    const UNAVAILABLE: Option<u32> = Some(0xc142_0029);
    let mut codes = codes.into_iter();
    codes.next() == Some(UNAVAILABLE) && codes.all(|code| code == UNAVAILABLE)
}

macro_rules! projection {
    ($($field:ident: $name:ident { $($key:ident: $ty:ty),+ $(,)? })+) => {
        $(
            #[cfg_attr(test, derive(Default, serde::Serialize, serde::Deserialize))]
            pub(super) struct $name {
                $(pub $key: $ty,)+
            }
        )+

        #[cfg_attr(test, derive(Default, serde::Serialize, serde::Deserialize))]
        pub(super) struct Rows {
            $(pub $field: Vec<$name>,)+
            pub coverage: Vec<Coverage>,
            #[cfg_attr(test, serde(skip))]
            pub preview: Option<dax_model::Preview>,
        }

        impl Rows {
            pub fn read_checked(c: &mut Connection, preview_level: Option<i64>, check: impl Fn() -> Result<(), String>) -> Result<(Self, Vec<&'static str>), String> {
                let mut unavailable = Vec::new();
                let mut extra = preview_level.map(crate::preview::Extra::new);
                let mut rows = Self {
                    $($field: { check()?; read::<tm::$name>(c, &mut unavailable, extra.as_mut())?
                        .into_iter().map(|row| $name { $($key: row.$key,)+ }).collect() },)+
                    coverage: Vec::new(),
                    preview: None,
                };
                if let Some(extra) = extra {
                    rows.preview = Some(extra.read(c, &rows, &check)?);
                }
                if rows.partitions.iter().any(|p| p.data_coverage_definition_id.unwrap_or(0) != 0) {
                    check()?;
                    rows.coverage = coverage(c)?;
                }
                Ok((rows, unavailable))
            }
        }
    };
}

projection! {
    models: Model { name: Text, culture: Text, default_mode: Number, collation: Text,
        default_measure_id: Ref, disable_auto_exists: Number, value_filter_behavior: Number }
    tables: Table { id: Id, name: String, description: Text, is_hidden: Flag, is_private: Flag,
        default_detail_rows_definition_id: Ref, calculation_group_id: Ref, show_as_variations_only: Flag }
    columns: Column { id: Id, table_id: Id, type_: Number, explicit_name: Text,
        inferred_name: Text, explicit_data_type: Number, inferred_data_type: Number,
        description: Text, is_hidden: Flag, is_key: Flag, is_unique: Flag, is_nullable: Flag,
        source_column: Text, expression: Text,
        sort_by_column_id: Ref, format_string: Text, display_folder: Text, related_column_details_id: Ref, alternate_of_id: Ref }
    measures: Measure { id: Id, table_id: Id, name: String, description: Text,
        is_hidden: Flag, data_type: Number, expression: Text, format_string: Text,
        display_folder: Text, format_string_definition_id: Ref, detail_rows_definition_id: Ref, kpi_id: Ref }
    relationships: Relationship { id: Id, name: Text, type_: Number, from_table_id: Id, from_column_id: Id,
        to_table_id: Id, to_column_id: Id, from_cardinality: Number, to_cardinality: Number,
        is_active: Flag, cross_filtering_behavior: Number, security_filtering_behavior: Number,
        join_on_date_behavior: Number, rely_on_referential_integrity: Flag }
    partitions: Partition { id: Id, table_id: Id, name: Text, type_: Number, mode: Number,
        query_definition: Text, data_coverage_definition_id: Ref }
    hierarchies: Hierarchy { id: Id, table_id: Id, name: String, is_hidden: Flag }
    levels: Level { hierarchy_id: Id, name: String, column_id: Id, ordinal: Number }
    groups: CalculationGroup { id: Id, table_id: Id, precedence: Number }
    items: CalculationItem { id: Id, calculation_group_id: Id, name: String, ordinal: Number,
        description: Text, expression: Text, format_string_definition_id: Ref }
    selections: CalculationExpression { id: Id, calculation_group_id: Id, selection_mode: Number,
        expression: Text, format_string_definition_id: Ref }
    formats: FormatStringDefinition { id: Id, object_id: Id, object_type: i64, expression: Text }
    details: DetailRowsDefinition { id: Id, object_id: Id, object_type: i64, expression: Text }
    kpis: Kpi { id: Id, measure_id: Id, target_expression: Text, status_expression: Text, trend_expression: Text }
    roles: Role { id: Id, name: String, model_permission: Number }
    table_permissions: TablePermission { id: Id, role_id: Id, table_id: Id, filter_expression: Text, metadata_permission: Number }
    column_permissions: ColumnPermission { table_permission_id: Id, column_id: Id, metadata_permission: Number }
    functions: Function { name: String, description: Text, is_hidden: Flag, expression: Text }
    calendars: Calendar { id: Id, table_id: Id, name: String }
}

fn read<T: MetadataRow>(
    c: &mut Connection,
    unavailable: &mut Vec<&'static str>,
    extra: Option<&mut crate::preview::Extra>,
) -> Result<Vec<T>, String> {
    if let Some(extra) = extra
        && matches!(T::ROWSET, tm::Model::ROWSET | tm::Column::ROWSET)
    {
        let rows = c
            .discover(&DiscoverRequest::new(T::ROWSET))
            .map_err(|e| failure(T::ROWSET, e))?;
        extra.capture(T::ROWSET, &rows)?;
        return T::from_rowset(rows).map_err(|e| failure(T::ROWSET, e));
    }
    match c.metadata::<T>() {
        Ok(rows) => Ok(rows),
        Err(Error::Server(e))
            if only_unavailable(e.messages.iter().map(|m| m.code))
                && matches!(
                    T::ROWSET,
                    tm::Function::ROWSET
                        | tm::Calendar::ROWSET
                        | tm::CalculationExpression::ROWSET
                        | tm::CalculationItem::ROWSET
                        | tm::CalculationGroup::ROWSET
                        | tm::FormatStringDefinition::ROWSET
                        | tm::DetailRowsDefinition::ROWSET
                        | tm::ColumnPermission::ROWSET
                ) =>
        {
            unavailable.push(T::ROWSET);
            Ok(Vec::new())
        }
        Err(error) => Err(failure(T::ROWSET, error)),
    }
}

#[cfg_attr(test, derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Coverage {
    pub id: Id,
    pub partition_id: Id,
    pub expression: String,
}

// No typed reader in xmla-rs. Only request this when a partition points at it.
fn coverage(c: &mut Connection) -> Result<Vec<Coverage>, String> {
    const NAME: &str = "TMSCHEMA_DATA_COVERAGE_DEFINITIONS";
    let set = c
        .discover(&DiscoverRequest::new(NAME))
        .map_err(|e| failure(NAME, e))?;
    let column = |n: &str| {
        set.column_index(n)
            .ok_or_else(|| format!("{NAME}: missing {n}"))
    };
    let (id, parent, expression) = (column("ID")?, column("PartitionID")?, column("Expression")?);
    set.rows
        .iter()
        .map(|row| {
            match (
                row.get(id).and_then(raw_id),
                row.get(parent).and_then(raw_id),
                row.get(expression),
            ) {
                (Some(id), Some(partition_id), Some(Value::Text(text))) => Ok(Coverage {
                    id,
                    partition_id,
                    expression: text.clone(),
                }),
                _ => Err(format!("{NAME}: missing or invalid partition coverage")),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_discover_ids_must_be_exact_unsigned_integers() {
        let decimal = |text: &str| Value::Decimal(text.parse().unwrap());
        assert_eq!(raw_id(&Value::Integer(42)), Some(42));
        assert_eq!(raw_id(&decimal("18446744073709551615")), Some(u64::MAX));
        for value in [
            Value::Integer(-1),
            decimal("1.5"),
            decimal("18446744073709551616"),
        ] {
            assert_eq!(raw_id(&value), None);
        }
    }

    #[test]
    fn compatibility_only_exempts_features_below_their_minimum() {
        let calendar = tm::Calendar::ROWSET;
        let function = tm::Function::ROWSET;
        let other = tm::ColumnPermission::ROWSET;
        for (level, expected) in [
            (1606, vec![other]),
            (1701, vec![calendar, other]),
            (1702, vec![calendar, function, other]),
        ] {
            let catalog = Catalog {
                name: "Lab".into(),
                level,
            };
            let mut rows = crate::tests::replay();
            rows.calendars.clear();
            rows.functions.clear();
            rows.column_permissions.clear();
            let live = catalog
                .assemble(rows, vec![calendar, function, other])
                .unwrap();
            assert_eq!(live.unavailable, expected);
        }
    }

    #[test]
    fn only_a_single_matching_catalog_with_a_known_stable_level_is_evidence() {
        let row = vec![Value::Text("Lab".into()), Value::Integer(1606)];
        let read = |rows: &[Vec<Value>]| Catalog::parse(rows, 0, 1, Some("Lab"));
        let before = read(std::slice::from_ref(&row)).unwrap();
        assert!(read(&[]).is_err());
        assert!(read(&[row.clone(), row.clone()]).is_err());
        assert!(Catalog::parse(&[row], 0, 1, Some("Other")).is_err());
        for value in [Value::Blank, Value::Integer(0), Value::Text("1606".into())] {
            assert!(read(&[vec![Value::Text("Lab".into()), value]]).is_err());
        }
        let after = read(&[vec![Value::Text("Lab".into()), Value::Integer(1701)]]).unwrap();
        assert!(before.verify(&after).is_err());
    }

    #[test]
    fn a_permission_error_cannot_be_excused_by_a_compatibility_error() {
        let unavailable = Some(0xc142_0029);
        let permission = Some(0x8007_0005);
        assert!(only_unavailable([unavailable]));
        assert!(!only_unavailable([permission]));
        assert!(!only_unavailable([unavailable, permission]));
    }
}
