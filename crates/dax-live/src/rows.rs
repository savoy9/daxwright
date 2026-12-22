//! Project typed rows at the I/O boundary. Driver rows are non-exhaustive
//! and cannot be constructed for replay. Only persist fields used by binding.

use crate::failure;
use xmla_rs::{
    Connection, DiscoverRequest, Error, Value,
    tmschema::{self as tm, MetadataRow},
};

type Id = i64;
type Ref = Option<Id>;
type Text = Option<String>;
type Number = Option<i64>;
type Flag = Option<bool>;

macro_rules! projection {
    ($($field:ident: $name:ident { $($key:ident: $ty:ty),+ $(,)? })+) => {
        $(
            #[cfg_attr(test, derive(serde::Serialize, serde::Deserialize))]
            pub(super) struct $name {
                $(pub $key: $ty,)+
            }
        )+

        #[cfg_attr(test, derive(serde::Serialize, serde::Deserialize))]
        pub(super) struct Rows {
            $(pub $field: Vec<$name>,)+
            pub coverage: Vec<Coverage>,
        }

        impl Rows {
            pub fn read(c: &mut Connection) -> Result<(Self, Vec<&'static str>), String> {
                Self::read_checked(c, || Ok(()))
            }

            pub fn read_checked(c: &mut Connection, check: impl Fn() -> Result<(), String>) -> Result<(Self, Vec<&'static str>), String> {
                let mut unavailable = Vec::new();
                let mut rows = Self {
                    $($field: { check()?; read::<tm::$name>(c, &mut unavailable)?
                        .into_iter().map(|row| $name { $($key: row.$key,)+ }).collect() },)+
                    coverage: Vec::new(),
                };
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
    models: Model { name: Text, culture: Text, default_mode: Number }
    tables: Table { id: Id, name: String, description: Text, is_hidden: Flag, is_private: Flag,
        default_detail_rows_definition_id: Ref, calculation_group_id: Ref }
    columns: Column { id: Id, table_id: Id, type_: Number, explicit_name: Text,
        inferred_name: Text, explicit_data_type: Number, inferred_data_type: Number,
        description: Text, is_hidden: Flag, is_key: Flag, source_column: Text, expression: Text,
        sort_by_column_id: Ref, format_string: Text, display_folder: Text }
    measures: Measure { id: Id, table_id: Id, name: String, description: Text,
        is_hidden: Flag, data_type: Number, expression: Text, format_string: Text,
        display_folder: Text, format_string_definition_id: Ref, detail_rows_definition_id: Ref, kpi_id: Ref }
    relationships: Relationship { name: Text, type_: Number, from_table_id: Id, from_column_id: Id,
        to_table_id: Id, to_column_id: Id, from_cardinality: Number, to_cardinality: Number,
        is_active: Flag, cross_filtering_behavior: Number, security_filtering_behavior: Number,
        join_on_date_behavior: Number }
    partitions: Partition { id: Id, table_id: Id, name: Text, type_: Number, mode: Number,
        query_definition: Text, data_coverage_definition_id: Ref }
    hierarchies: Hierarchy { id: Id, table_id: Id, name: String, is_hidden: Flag }
    levels: Level { hierarchy_id: Id, name: String, column_id: Id, ordinal: Number }
    groups: CalculationGroup { id: Id, table_id: Id, precedence: Number }
    items: CalculationItem { id: Id, calculation_group_id: Id, name: String, ordinal: Number,
        description: Text, expression: Text, format_string_definition_id: Ref }
    selections: CalculationExpression { id: Id, calculation_group_id: Id, selection_mode: Number,
        expression: Text, format_string_definition_id: Ref }
    formats: FormatStringDefinition { id: Id, object_id: Id, object_type: Id, expression: Text }
    details: DetailRowsDefinition { id: Id, object_id: Id, object_type: Id, expression: Text }
    kpis: Kpi { id: Id, measure_id: Id, target_expression: Text, status_expression: Text, trend_expression: Text }
    roles: Role { id: Id, name: String, model_permission: Number }
    table_permissions: TablePermission { id: Id, role_id: Id, table_id: Id, filter_expression: Text, metadata_permission: Number }
    column_permissions: ColumnPermission { table_permission_id: Id, column_id: Id, metadata_permission: Number }
    functions: Function { name: String, description: Text, is_hidden: Flag, expression: Text }
    calendars: Calendar { table_id: Id, name: String }
}

fn read<T: MetadataRow>(
    c: &mut Connection,
    unavailable: &mut Vec<&'static str>,
) -> Result<Vec<T>, String> {
    match c.metadata::<T>() {
        Ok(rows) => Ok(rows),
        Err(Error::Server(e))
            if e.is_unavailable()
                && !e.is_session_lost()
                && !e.is_throttled()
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

// No typed reader in xmla-rs v0.1.0. Only request this when a partition points at it.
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
        .map(
            |row| match (row.get(id), row.get(parent), row.get(expression)) {
                (
                    Some(Value::Integer(id)),
                    Some(Value::Integer(partition_id)),
                    Some(Value::Text(text)),
                ) => Ok(Coverage {
                    id: *id,
                    partition_id: *partition_id,
                    expression: text.clone(),
                }),
                _ => Err(format!("{NAME}: missing or invalid partition coverage")),
            },
        )
        .collect()
}
