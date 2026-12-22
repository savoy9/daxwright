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
mod model_lookup;

pub use bind::*;
pub use check::{Input, check};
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
    None,
    /// Zero-based indices into `Function::arguments`, including every
    /// occurrence of repeated expressions. An expression can also run in
    /// the outer context, e.g. RANKX when its value argument is omitted.
    Rows {
        table: usize,
        expressions: &'static [usize],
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Volatility {
    Unknown,
    Stable,
    Volatile,
}

impl Function {
    /// Lower bound on supplied arguments. Not all counts above it are valid:
    /// e.g. ADDCOLUMNS needs complete name/expression pairs.
    pub fn min_args(&self) -> usize {
        match self.name {
            // Discover describes a single repeatable table in both cases.
            "CROSSJOIN" | "UNION" => 2,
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

    fn behavior(&self) -> (Iteration, FilterEffect, Volatility) {
        use FilterEffect as F;
        use Iteration as I;
        use Volatility as V;
        let ordinary = (I::None, F::Unchanged, V::Stable);
        let rows = |table, expressions| (I::Rows { table, expressions }, F::Unchanged, V::Stable);
        match self.name {
            "RAND" | "RANDBETWEEN" | "NOW" | "UTCNOW" | "TODAY" | "UTCTODAY" => {
                (I::None, F::Unchanged, V::Volatile)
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
            "CALCULATE" | "CALCULATETABLE" | "RELATEDTABLE" => (I::None, F::Calculate, V::Stable),
            "KEEPFILTERS" => (I::None, F::Intersect, V::Stable),
            "ALL" | "ALLNOBLANKROW" | "REMOVEFILTERS" => (I::None, F::Remove, V::Stable),
            "ALLEXCEPT" => (I::None, F::RemoveExcept, V::Stable),
            "ALLCROSSFILTERED" => (I::None, F::RemoveCrossFilters, V::Stable),
            "USERELATIONSHIP" => (I::None, F::ActivateRelationship, V::Stable),
            "CROSSFILTER" => (I::None, F::ChangeDirection, V::Stable),
            "ACOS" | "ACOSH" | "ACOT" | "ACOTH" | "ASIN" | "ASINH" | "ATAN" | "ATANH"
            | "BITAND" | "BITLSHIFT" | "BITOR" | "BITRSHIFT" | "BITXOR" | "CEILING" | "COMBIN"
            | "COMBINA" | "COS" | "COSH" | "COT" | "COTH" | "CURRENCY" | "DEGREES" | "EVEN"
            | "EXP" | "FACT" | "FLOOR" | "GCD" | "INT" | "ISO.CEILING" | "LCM" | "LN" | "LOG"
            | "LOG10" | "MOD" | "MROUND" | "ODD" | "PERMUT" | "POWER" | "QUOTIENT" | "RADIANS"
            | "ROUNDDOWN" | "ROUNDUP" | "SIGN" | "SIN" | "SINH" | "SQRT" | "SQRTPI" | "TAN"
            | "TANH" | "TRUNC" => ordinary,
            "DATE" | "DATEVALUE" | "DATEDIFF" | "DAY" | "EDATE" | "EOMONTH" | "HOUR" | "MINUTE"
            | "MONTH" | "QUARTER" | "SECOND" | "TIME" | "TIMEVALUE" | "WEEKDAY" | "WEEKNUM"
            | "YEAR" | "YEARFRAC" => ordinary,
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
            "CROSSJOIN" | "DATATABLE" | "DISTINCT" | "EXCEPT" | "FILTERS" | "GENERATESERIES"
            | "HASONEFILTER" | "HASONEVALUE" | "INTERSECT" | "ISCROSSFILTERED" | "ISFILTERED"
            | "ISINSCOPE" | "ROW" | "SELECTEDVALUE" | "UNION" | "VALUES" => ordinary,
            _ => (I::Unknown, F::Unknown, V::Unknown),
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
