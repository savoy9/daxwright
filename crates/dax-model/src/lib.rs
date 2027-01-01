//! An owned model for DAX binding. [`load_tmdl`] reads caller-supplied files in order.
//! The result can contain both objects and errors; check [`Load::has_errors`] before
//! relying on the model being complete.
//!
//! ```
//! let file = "table Sales\n\tmeasure Total =\n\t\t\tSUM(Sales[Amount])\n";
//! let load = dax_model::load_tmdl([("Sales.tmdl", file)]);
//! assert!(!load.has_errors());
//! let total = &load.model.tables[0].measures[0];
//! let dax = total.expression.as_ref().unwrap();
//! let at = dax.file_span(4..17).unwrap();
//! assert_eq!(&file[at.bytes], "Sales[Amount]");
//! ```

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;

mod expression;
pub mod facts;
mod positions;
mod preview;
mod tmdl;
pub mod vpax;

pub use expression::Expression;
pub use positions::{FileIndex, Positions};
pub use preview::{CalendarGroup, Preview};
pub use tmdl::{Diagnostic, Load, Severity, load_bim, load_tmdl};

/// A caller-supplied file identifier and a half-open UTF-8 byte range in that file.
/// On named objects this points at the name in the first declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub file: Arc<str>,
    pub bytes: Range<usize>,
}

/// Names retain their original spelling. Hidden objects are still available to DAX.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Present only for a VPAX export. Never used to infer model declarations.
    pub vpax: Option<vpax::Export>,
    /// Original file coordinates, without retaining unrelated source text.
    pub files: alloc::collections::BTreeMap<Arc<str>, Arc<FileIndex>>,
    /// True even when the recipe no longer selects any bases.
    pub has_measure_families: bool,
    /// Deploy-time names, never definitions or evidence of a table's shape.
    pub external: ExternalNames,
    pub name: String,
    pub source: Option<Source>,
    pub culture: Option<String>,
    pub default_mode: Mode,
    pub tables: Vec<Table>,
    pub relationships: Vec<Relationship>,
    pub functions: Vec<Function>,
    pub roles: Vec<Role>,
    /// Additional structural evidence for query-scoped edits, not TOM oracle facts.
    pub preview: Option<Preview>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalNames {
    pub tables: Vec<String>,
    pub measures: Vec<String>,
}

impl Model {
    pub fn partial_reason(&self) -> Option<&'static str> {
        self.vpax.as_ref().filter(|v| !v.has_definition).map(|_| {
            "VPAX has no Model.bim. Only exported names and expressions are available; types, relationships, permissions and complete definitions cannot be verified."
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub name: String,
    pub source: Option<Source>,
    pub description: Option<String>,
    pub is_hidden: bool,
    pub is_private: bool,
    /// Power BI marks generated local and template date tables in TMDL.
    pub is_auto_date: bool,
    pub default_detail_rows: Option<Expression>,
    pub columns: Vec<Column>,
    pub measures: Vec<Measure>,
    /// These perspectives include new measures without explicit membership.
    pub include_all_perspectives: Vec<String>,
    pub hierarchies: Vec<Hierarchy>,
    pub calendars: Vec<Calendar>,
    pub partitions: Vec<Partition>,
    pub calculation_group: Option<CalculationGroup>,
}

/// `None` on a column or measure means unknown or inferred, not a DAX blank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataType {
    String,
    Int64,
    Double,
    DateTime,
    Decimal,
    Boolean,
    Binary,
    Variant,
}

#[derive(Clone, Debug, Default)]
pub struct Column {
    pub name: String,
    pub source: Option<Source>,
    pub description: Option<String>,
    pub data_type: Option<DataType>,
    pub is_hidden: bool,
    pub is_key: bool,
    pub is_unique: bool,
    pub is_nullable: Option<bool>,
    pub is_calculated_table_column: bool,
    pub source_column: Option<String>,
    pub expression: Option<Expression>,
    pub sort_by_column: Option<String>,
    pub format_string: Option<String>,
    pub display_folder: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Measure {
    pub name: String,
    pub source: Option<Source>,
    pub generated: Option<MeasureOrigin>,
    pub perspectives: Vec<String>,
    pub description: Option<String>,
    pub is_hidden: bool,
    pub data_type: Option<DataType>,
    pub expression: Option<Expression>,
    pub format_string: Option<String>,
    pub format_string_definition: Option<Expression>,
    pub display_folder: Option<String>,
    pub detail_rows: Option<Expression>,
    pub kpi_target: Option<Expression>,
    pub kpi_status: Option<Expression>,
    pub kpi_trend: Option<Expression>,
}

#[derive(Clone, Debug)]
pub struct MeasureOrigin {
    pub family: String,
    pub base: String,
    pub suffix: String,
}

#[derive(Clone, Debug, Default)]
pub struct Hierarchy {
    pub name: String,
    pub source: Option<Source>,
    pub is_hidden: bool,
    /// In hierarchy order.
    pub levels: Vec<Level>,
}

#[derive(Clone, Debug, Default)]
pub struct Level {
    pub name: String,
    pub source: Option<Source>,
    pub column: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Calendar {
    pub name: String,
    pub source: Option<Source>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Import,
    DirectQuery,
    Default,
    Push,
    Dual,
    DirectLake,
}

/// Calculation groups live on the table, not in a synthetic partition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartitionKind {
    #[default]
    None,
    Query,
    Calculated,
    M,
    Entity,
    PolicyRange,
    Inferred,
    Parquet,
}

#[derive(Clone, Debug)]
pub struct Partition {
    pub name: String,
    pub source: Option<Source>,
    pub kind: PartitionKind,
    pub mode: Mode,
    /// DAX for a calculated table, M for an M partition, absent otherwise.
    pub expression: Option<Expression>,
    pub coverage: Option<Expression>,
}

#[derive(Clone, Debug, Default)]
pub struct CalculationGroup {
    pub source: Option<Source>,
    pub precedence: i32,
    /// Item order is the zero-based ordinal.
    pub items: Vec<CalculationItem>,
    pub no_selection: Option<Selection>,
    pub multiple_or_empty_selection: Option<Selection>,
}

#[derive(Clone, Debug, Default)]
pub struct CalculationItem {
    pub name: String,
    pub source: Option<Source>,
    pub description: Option<String>,
    pub expression: Option<Expression>,
    pub format_string_definition: Option<Expression>,
}

#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub expression: Option<Expression>,
    pub format_string_definition: Option<Expression>,
}

#[derive(Clone, Debug, Default)]
pub struct Function {
    pub name: String,
    pub source: Option<Source>,
    pub description: Option<String>,
    pub is_hidden: bool,
    /// Includes the parameter list. Parsing DAX belongs to DaxParse-RS.
    pub expression: Option<Expression>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnRef {
    pub table: String,
    pub column: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cardinality {
    None,
    One,
    Many,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossFiltering {
    OneDirection,
    BothDirections,
    Automatic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityFiltering {
    OneDirection,
    BothDirections,
    None,
}

#[derive(Clone, Debug)]
pub struct Relationship {
    pub name: String,
    pub source: Option<Source>,
    pub from_source: Option<Source>,
    pub to_source: Option<Source>,
    pub from: Option<ColumnRef>,
    pub to: Option<ColumnRef>,
    pub from_cardinality: Cardinality,
    pub to_cardinality: Cardinality,
    pub is_active: bool,
    pub cross_filtering: CrossFiltering,
    pub security_filtering: SecurityFiltering,
    pub date_only: bool,
}

impl Relationship {
    pub fn connects(&self, [a, b]: &[ColumnRef; 2]) -> bool {
        matches!((&self.from, &self.to), (Some(x), Some(y))
            if (x == a && y == b) || (x == b && y == a))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelPermission {
    #[default]
    None,
    Read,
    ReadRefresh,
    Refresh,
    Administrator,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetadataPermission {
    #[default]
    Default,
    None,
    Read,
}

/// Role definitions, not membership or an authorization decision.
#[derive(Clone, Debug, Default)]
pub struct Role {
    pub name: String,
    pub source: Option<Source>,
    pub permission: ModelPermission,
    pub tables: Vec<TablePermission>,
}

#[derive(Clone, Debug, Default)]
pub struct TablePermission {
    pub table: String,
    pub source: Option<Source>,
    pub filter: Option<Expression>,
    pub metadata: MetadataPermission,
    pub columns: Vec<ColumnPermission>,
}

#[derive(Clone, Debug, Default)]
pub struct ColumnPermission {
    pub column: String,
    pub source: Option<Source>,
    pub metadata: MetadataPermission,
}
