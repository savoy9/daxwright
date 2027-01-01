//! Offline binding, conservative checks and facts about DAX built-ins.
//! Missing names and unknown facts are not evidence of invalid DAX or safe probing.
//!
//! ```
//! use dax_semantics::{lookup, Iteration, Kind};
//!
//! let sumx = lookup("SumX").unwrap();
//! assert_eq!(sumx.arguments[0].kind, Kind::Table);
//! assert_eq!(sumx.iteration(), Iteration::Rows { table: 0, expressions: &[1] });
//! ```

mod bind;
mod catalog;
mod check;
pub mod external;
pub mod families;
pub mod impact;
mod location;
mod model_lookup;
pub mod rename;

pub use bind::*;
pub use check::{
    Coverage, Input, check, check_bound, check_with_coverage, check_with_visibility, file_span,
    load_diagnostics,
};
pub use location::{locate_model, locate_query, query_start};
pub use model_lookup::lookup_model;

/// Iterate in canonical (uppercase, ASCII) name order.
pub fn functions() -> &'static [Function] {
    catalog::FUNCTIONS
}

/// Case-insensitive lookup. Does not resolve user-defined functions.
pub fn lookup(name: &str) -> Option<&'static Function> {
    let index = functions()
        .binary_search_by(|f| {
            f.name
                .bytes()
                .cmp(name.bytes().map(|b| b.to_ascii_uppercase()))
        })
        .ok()?;
    Some(&functions()[index])
}

#[derive(Debug, PartialEq, Eq)]
pub struct Function {
    pub name: &'static str,
    /// Formal parameters in engine order, before expanding any repeats.
    pub arguments: &'static [Argument],
    pub returns: Return,
}

/// Result shape, not a scalar data type. Some functions also act as modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Return {
    Unknown,
    Scalar,
    Table,
    TableRef,
    Never,
    ScalarOrTable,
    /// Only meaningful as a filter modifier, e.g. REMOVEFILTERS.
    Modifier,
    /// Part of another call, e.g. ORDERBY.
    Clause,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Argument {
    pub name: &'static str,
    pub kind: Kind,
    pub optional: bool,
    /// Adjacent parameters with the same group repeat together. Zero denotes
    /// an implicit group (REPEATABLE with no explicit REPEATGROUP).
    pub repeat_group: Option<u8>,
    /// Explicit SKIPPABLE flag, distinct from OPTIONAL.
    pub skippable: bool,
}

/// Syntactic/semantic roles, not exhaustive rules about coercions or overloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unknown,
    Scalar,
    Table,
    Column,
    Measure,
    TableRef,
    Calendar,
    Reference,
    TableOrColumnRef,
    TableOrAxis,
    ColumnOrScalar,
    ColumnOrTable,
    ScalarOrTable,
    Keyword,
    ScalarOrKeyword,
    /// Column, single-column date table, or calendar.
    DateSet,
    /// Boolean expression, table filter, or modifier.
    Filter,
    Predicate,
    /// Name introduced by a call such as ADDCOLUMNS.
    Name,
    /// Literal row data in DATATABLE.
    Rows,
    /// Grouping column or grouping clause.
    GroupBy,
    Clause,
    Axis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Iteration {
    Unknown,
    /// No argument evaluated per input row. A lookup may still scan a table.
    None,
    /// Zero-based indices into `Function::arguments`, including every
    /// occurrence of repeated expressions. An expression can also run in
    /// the outer context, e.g. RANKX when its value argument is omitted.
    Rows {
        table: usize,
        expressions: &'static [usize],
    },
    /// Repeated expression in group filter context, not per source row.
    /// A table slot also supplies a grouping row; no table means filters only.
    Groups {
        table: Option<usize>,
        expression: usize,
    },
    /// Order expressions run over the relation within partitions. Matching
    /// can depend on outer values; an omitted relation uses ALLSELECTED.
    /// Formal slots, not positions in a call with omitted arguments.
    Window {
        relation: usize,
        order_by: usize,
        partition_by: usize,
        match_by: usize,
    },
}

/// Direct effect of the call, not the effects of its children or an implicit
/// measure reference. Modifier effects describe use as a calculation filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterEffect {
    Unknown,
    Unchanged,
    /// Transition row context to filter context for argument 0. Evaluate
    /// filter arguments outside that transition; by default they replace
    /// filters on the same columns. RELATEDTABLE has no filter arguments.
    Calculate,
    Intersect,
    Remove,
    RemoveExcept,
    RemoveCrossFilters,
    ActivateRelationship,
    ChangeDirection,
    /// Restore the outer selection, including iterator/query context.
    RestoreSelection,
    /// Assign target column lineage to a table. A consumer applies the
    /// rows as tuples, not independent column filters.
    Rebind,
    /// Evaluate extensions under group filters, including subtotal levels.
    Group,
    /// Restrict grouping keys, not measure evaluation.
    GroupOnly,
    /// Match using search filters. Search values and fallback are evaluated
    /// before the lookup's internal transition, not per candidate row.
    Lookup,
    /// Produce a date set, not a filter on the caller. A bare date column
    /// can transition row context; explicit bounds run in the caller.
    DateSet,
    /// Evaluate expression slot 0 under period and optional extra filters.
    Period,
}

/// Additional required context beyond explicit arguments, iteration and
/// filter effects. `None` does not imply independence of model or filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImplicitContext {
    Unknown,
    None,
    CurrentRow,
    RelatedRow,
    OuterRow,
    SelectedMeasure,
    Session,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Volatility {
    Unknown,
    Stable,
    Volatile,
}

impl Function {
    /// Formal slot for a supplied argument, where the signature alone
    /// determines it. Handles trailing repeats and search/result pairs.
    pub fn argument(&self, index: usize, count: usize) -> Option<&Argument> {
        if index >= count {
            return None;
        }
        // The end of one repeat group and start of another depend on
        // the supplied expressions, not just their number.
        let mut groups = self
            .arguments
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((i, a.repeat_group?)));
        if let Some((first, group)) = groups.next()
            && index >= first
            && groups.any(|(_, other)| other != group)
        {
            return None;
        }
        self.arguments.get(bind::formal(self, index, count)?)
    }

    /// Lower bound on supplied arguments. Not all counts above it are valid:
    /// e.g. ADDCOLUMNS needs complete name/expression pairs.
    pub fn min_args(&self) -> usize {
        match self.name {
            // Discover describes a single repeatable table in both cases.
            "CROSSJOIN" | "UNION" => 2,
            // Any group can be absent, but not all three together.
            "GROUPCROSSAPPLY" => 1,
            _ => self.arguments.iter().filter(|a| !a.optional).count(),
        }
    }

    /// Maximum formal count, or None if the signature contains a repeat.
    pub fn max_args(&self) -> Option<usize> {
        self.arguments
            .iter()
            .all(|a| a.repeat_group.is_none())
            .then_some(self.arguments.len())
    }

    pub fn iteration(&self) -> Iteration {
        self.behavior().0
    }

    pub fn filter_effect(&self) -> FilterEffect {
        self.behavior().1
    }

    /// Intrinsic volatility only. A stable function can have volatile arguments.
    pub fn volatility(&self) -> Volatility {
        self.behavior().2
    }

    pub fn implicit_context(&self) -> ImplicitContext {
        self.behavior().3
    }

    fn behavior(&self) -> (Iteration, FilterEffect, Volatility, ImplicitContext) {
        use FilterEffect as F;
        use ImplicitContext as C;
        use Iteration as I;
        use Volatility as V;
        let effect = |f| (I::None, f, V::Stable, C::None);
        let ordinary = effect(F::Unchanged);
        let requires = |c| (I::None, F::Unchanged, V::Stable, c);
        let rows = |table, expressions| {
            (
                I::Rows { table, expressions },
                F::Unchanged,
                V::Stable,
                C::None,
            )
        };
        let window = |relation, order_by, partition_by, match_by| {
            (
                I::Window {
                    relation,
                    order_by,
                    partition_by,
                    match_by,
                },
                F::Unchanged,
                V::Stable,
                C::None,
            )
        };
        match self.name {
            // DATEVALUE supplies the current year when the input omits it.
            "RAND" | "RANDBETWEEN" | "NOW" | "UTCNOW" | "TODAY" | "UTCTODAY" | "DATEVALUE" => {
                (I::None, F::Unchanged, V::Volatile, C::None)
            }
            "AVERAGEX" | "COUNTAX" | "COUNTX" | "FILTER" | "GENERATE" | "GENERATEALL"
            | "GEOMEANX" | "MAXX" | "MEDIANX" | "MINX" | "PERCENTILEX.EXC" | "PERCENTILEX.INC"
            | "PRODUCTX" | "RANKX" | "STDEVX.P" | "STDEVX.S" | "SUMX" | "VARX.P" | "VARX.S" => {
                rows(0, &[1])
            }
            "ADDCOLUMNS" | "SELECTCOLUMNS" => rows(0, &[2]),
            "CONCATENATEX" => rows(0, &[1, 3]),
            "LINESTX" | "XIRR" | "XNPV" => rows(0, &[1, 2]),
            "TOPN" => rows(1, &[2]),
            "CALCULATE" | "CALCULATETABLE" | "RELATEDTABLE" => effect(F::Calculate),
            "KEEPFILTERS" => effect(F::Intersect),
            "ALL" | "ALLNOBLANKROW" | "REMOVEFILTERS" => effect(F::Remove),
            "ALLEXCEPT" => effect(F::RemoveExcept),
            "ALLCROSSFILTERED" => effect(F::RemoveCrossFilters),
            "USERELATIONSHIP" => effect(F::ActivateRelationship),
            "CROSSFILTER" => effect(F::ChangeDirection),
            "ALLSELECTED" => effect(F::RestoreSelection),
            "TREATAS" => effect(F::Rebind),
            "LOOKUPVALUE" => effect(F::Lookup),
            "RELATED" => requires(C::RelatedRow),
            "PATH" => requires(C::CurrentRow),
            "EARLIER" | "EARLIEST" => requires(C::OuterRow),
            "USERCULTURE" => requires(C::Session),
            "SELECTEDMEASURE"
            | "SELECTEDMEASURENAME"
            | "SELECTEDMEASUREFORMATSTRING"
            | "ISSELECTEDMEASURE" => requires(C::SelectedMeasure),
            "SUMMARIZE" | "SUMMARIZECOLUMNS" => (
                I::Groups {
                    table: (self.name == "SUMMARIZE").then_some(0),
                    expression: 3,
                },
                F::Group,
                V::Stable,
                C::None,
            ),
            "NONVISUAL" => effect(F::GroupOnly),
            "ROLLUPADDISSUBTOTAL" => effect(F::Group),
            "INDEX" | "OFFSET" => window(1, 2, 4, 5),
            "WINDOW" => window(4, 5, 7, 8),
            "DATEADD" | "DATESBETWEEN" | "DATESINPERIOD" | "DATESMTD" | "DATESQTD" | "DATESYTD"
            | "ENDOFMONTH" | "ENDOFQUARTER" | "ENDOFYEAR" | "FIRSTDATE" | "LASTDATE"
            | "NEXTDAY" | "NEXTMONTH" | "NEXTQUARTER" | "NEXTYEAR" | "PARALLELPERIOD"
            | "PREVIOUSDAY" | "PREVIOUSMONTH" | "PREVIOUSQUARTER" | "PREVIOUSYEAR"
            | "SAMEPERIODLASTYEAR" | "STARTOFMONTH" | "STARTOFQUARTER" | "STARTOFYEAR" => {
                effect(F::DateSet)
            }
            "TOTALMTD"
            | "TOTALQTD"
            | "TOTALYTD"
            | "OPENINGBALANCEMONTH"
            | "OPENINGBALANCEQUARTER"
            | "OPENINGBALANCEYEAR"
            | "CLOSINGBALANCEMONTH"
            | "CLOSINGBALANCEQUARTER"
            | "CLOSINGBALANCEYEAR" => effect(F::Period),
            "ADDMISSINGITEMS"
            | "CALENDAR"
            | "CONTAINS"
            | "CONTAINSROW"
            | "ERROR"
            | "IGNORE"
            | "ISAFTER"
            | "ISONORAFTER"
            | "MATCHBY"
            | "NAMEOF"
            | "NATURALINNERJOIN"
            | "NATURALLEFTOUTERJOIN"
            | "ORDERBY"
            | "PARTITIONBY"
            | "PATHCONTAINS"
            | "PATHITEM"
            | "PATHITEMREVERSE"
            | "PATHLENGTH"
            | "ROLLUP"
            | "ROLLUPGROUP" => ordinary,
            "ACOS" | "ACOSH" | "ACOT" | "ACOTH" | "ASIN" | "ASINH" | "ATAN" | "ATANH"
            | "BITAND" | "BITLSHIFT" | "BITOR" | "BITRSHIFT" | "BITXOR" | "CEILING" | "COMBIN"
            | "COMBINA" | "COS" | "COSH" | "COT" | "COTH" | "CURRENCY" | "DEGREES" | "EVEN"
            | "EXP" | "FACT" | "FLOOR" | "GCD" | "INT" | "ISO.CEILING" | "LCM" | "LN" | "LOG"
            | "LOG10" | "MOD" | "MROUND" | "ODD" | "PERMUT" | "POWER" | "QUOTIENT" | "RADIANS"
            | "ROUNDDOWN" | "ROUNDUP" | "SIGN" | "SIN" | "SINH" | "SQRT" | "SQRTPI" | "TAN"
            | "TANH" | "TRUNC" => ordinary,
            "DATE" | "DATEDIFF" | "DAY" | "EDATE" | "EOMONTH" | "HOUR" | "MINUTE" | "MONTH"
            | "NETWORKDAYS" | "QUARTER" | "SECOND" | "TIME" | "TIMEVALUE" | "WEEKDAY"
            | "WEEKNUM" | "YEAR" | "YEARFRAC" => ordinary,
            "ACCRINT" | "ACCRINTM" | "AMORDEGRC" | "AMORLINC" | "COUPDAYBS" | "COUPDAYS"
            | "COUPDAYSNC" | "COUPNCD" | "COUPNUM" | "COUPPCD" | "CUMIPMT" | "CUMPRINC" | "DB"
            | "DDB" | "DISC" | "DOLLARDE" | "DOLLARFR" | "DURATION" | "EFFECT" | "FV"
            | "INTRATE" | "IPMT" | "ISPMT" | "MDURATION" | "NOMINAL" | "NPER" | "ODDFPRICE"
            | "ODDFYIELD" | "ODDLPRICE" | "ODDLYIELD" | "PDURATION" | "PMT" | "PPMT" | "PRICE"
            | "PRICEDISC" | "PRICEMAT" | "PV" | "RATE" | "RECEIVED" | "RRI" | "SLN" | "SYD"
            | "TBILLEQ" | "TBILLPRICE" | "TBILLYIELD" | "VDB" | "YIELD" | "YIELDDISC"
            | "YIELDMAT" => ordinary,
            "BETA.DIST" | "BETA.INV" | "CHISQ.DIST" | "CHISQ.DIST.RT" | "CHISQ.INV"
            | "CHISQ.INV.RT" | "CONFIDENCE.NORM" | "CONFIDENCE.T" | "EXPON.DIST" | "NORM.DIST"
            | "NORM.INV" | "NORM.S.DIST" | "NORM.S.INV" | "POISSON.DIST" | "T.DIST"
            | "T.DIST.2T" | "T.DIST.RT" | "T.INV" | "T.INV.2T" => ordinary,
            "COMBINEVALUES"
            | "CONCATENATE"
            | "CONTAINSSTRING"
            | "CONTAINSSTRINGEXACT"
            | "CONVERT"
            | "EXACT"
            | "FIND"
            | "FIXED"
            | "FORMAT"
            | "LEFT"
            | "LEN"
            | "LOWER"
            | "MID"
            | "REPLACE"
            | "REPT"
            | "RIGHT"
            | "SEARCH"
            | "SUBSTITUTE"
            | "TRIM"
            | "UNICHAR"
            | "UNICODE"
            | "UPPER"
            | "VALUE" => ordinary,
            "AVERAGE"
            | "AVERAGEA"
            | "COUNT"
            | "COUNTA"
            | "COUNTBLANK"
            | "COUNTROWS"
            | "DISTINCTCOUNT"
            | "DISTINCTCOUNTNOBLANK"
            | "GEOMEAN"
            | "MAX"
            | "MAXA"
            | "MEDIAN"
            | "MIN"
            | "MINA"
            | "PERCENTILE.EXC"
            | "PERCENTILE.INC"
            | "PRODUCT"
            | "STDEV.P"
            | "STDEV.S"
            | "SUM"
            | "VAR.P"
            | "VAR.S" => ordinary,
            "ABS" | "AND" | "BLANK" | "COALESCE" | "DIVIDE" | "FALSE" | "IF" | "IF.EAGER"
            | "IFERROR" | "ISBLANK" | "ISEMPTY" | "ISERROR" | "ISEVEN" | "ISLOGICAL"
            | "ISNONTEXT" | "ISNUMBER" | "ISODD" | "ISTEXT" | "NOT" | "OR" | "PI" | "ROUND"
            | "SWITCH" | "TRUE" => ordinary,
            "ISBOOLEAN" | "ISCURRENCY" | "ISDATETIME" | "ISDECIMAL" | "ISDOUBLE" | "ISINT64"
            | "ISINTEGER" | "ISNUMERIC" | "ISSTRING" => ordinary,
            "CROSSJOIN" | "DATATABLE" | "DISTINCT" | "EXCEPT" | "FILTERS" | "GENERATESERIES"
            | "HASONEFILTER" | "HASONEVALUE" | "INTERSECT" | "ISCROSSFILTERED" | "ISFILTERED"
            | "ISINSCOPE" | "ROW" | "SELECTEDVALUE" | "UNION" | "VALUES" => ordinary,
            _ => (I::Unknown, F::Unknown, V::Unknown, C::Unknown),
        }
    }
}

const fn function(name: &'static str, returns: Return, arguments: &'static [Argument]) -> Function {
    Function {
        name,
        returns,
        arguments,
    }
}

const fn arg(name: &'static str, kind: Kind) -> Argument {
    Argument {
        name,
        kind,
        optional: false,
        repeat_group: None,
        skippable: false,
    }
}

impl Argument {
    const fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    const fn repeat(mut self, group: u8) -> Self {
        self.repeat_group = Some(group);
        self
    }

    const fn skippable(mut self) -> Self {
        self.skippable = true;
        self
    }
}
