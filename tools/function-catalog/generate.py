"""Build the static Rust signatures from reviewed Discover facts. No network or packages."""

import re
from pathlib import Path

crate = Path(__file__).resolve().parents[2] / "crates" / "dax-semantics"

# PARAMETERINFO gives roles, not types. These are the reviewed meanings of
# those roles. A function-specific entry takes precedence over the label.
roles = {
    "Scalar": """
        A Alpha Alternate_Result AlternateResult B Base Basis Beta Bottom Calc_method
        Const Cost Coupon Cumulative Date Date_purchased Date1 Date2 DateText Datetime Day
        Decimal_dollar Decimals Deg_freedom Delimiter Delta Denominator Discount Divisor
        Effect_rate Else end_date End_period EndDate EndValue ErrorText Expression Expression1
        Expression2 ExpressionX ExpressionY Factor FindText First_coupon First_interest
        First_period FiscalYearEndMonth Format Fraction Fractional_dollar Frequency From Fv
        Guess Hour IncludeCurrent IncludeHeaders IncrementValue InstanceNumber Investment
        Issue Item K Label Lambda Last_interest Life LocaleName Logical Logical1 Logical2
        LogicalTest Maturity MaxBlankRatio MaxDynamicSeries MaxIterations MaxMinRatio
        MaxResolution MaxRows Mean Measure_Expression MinResolution Minute Month Months
        Multiple N N_Value NewText No_switch NoCommas Nominal_rate NotFoundValue Nper Npery
        Number Number_chosen Number1 Number2 NumberOfCharacters NumberOfDigits
        NumberOfIntervals NumberOfTimes Numerator OldText Par Path Per Period Pmt Position
        Power Pr Probability Pv Rate Redemption RestrictionName RestrictionValue Result
        ResultIfFalse ResultIfTrue ReturnType Salvage Scalar2 Search_Value SearchText
        Second Settlement ShiftAmount Significance Size Skip_Rows_Value Standard_dev
        start_date Start_period StartDate StartPosition StartValue Step Steps
        Text Text1 Text2 TimeText To Top Type Value Value1 Value2 ValueIfError Values
        Variant weekend WindowSize WithinText X Year YearEndDate Yld Z OrderBy_Expression
    """,
    "Column": """
        Column ColumnName ColumnName1 ColumnName2 ColumnX ColumnY DynamicSeries ID_ColumnName
        IsSubtotal_ColumnName LeftColumnName MatchBy_ColumnName Parent_ColumnName
        PartitionBy_ColumnName Radius Result_ColumnName RightColumnName Search_Column
        Search_ColumnName ShowAll_ColumnName WithinTextColumn XAxis YAxis
    """,
    "Table": "Table Table1 Table2 LeftTable RightTable SemiJoinIndexTable FilterTable holidays",
    "Keyword": """
        AssociatedColumnsBehavior Blanks Component DataType DynamicSeriesSelectionCriteria
        EndBehavior Escaped Extension FromType Interval MatchMode Ties ToType Truncation
    """,
    "ScalarOrKeyword": "CrossFilterType DynamicSeriesSelectionOrder Order OrderBy_Direction Reset",
    "ColumnOrScalar": "ColumnNameOrScalar1 Result_ColumnOrExpression",
    "ColumnOrTable": "ColumnNameOrTableExpr",
    "TableOrColumnRef": "TableNameOrColumnName",
    "TableRef": "TableName",
    "Measure": "Measure",
    "DateSet": "Dates",
    "Calendar": "Calendar",
    "Filter": "Filter GrandtotalFilter GroupLevelFilter",
    "Predicate": "FilterExpression",
    "Name": "Name",
    "Rows": "Data",
    "GroupBy": "GroupBy_ColumnName",
    "Clause": "MatchBy PartitionBy OrderBy",
    "Reference": "Reference",
    "Axis": "Axis",
    "TableOrAxis": "Relation",
    "Unknown": "Datasource MeasureName",
}
labels = {label: kind for kind, group in roles.items() for label in group.split()}
overrides = {
    ("EVALUATEANDLOG", "Value"): "ScalarOrTable",
    ("EXTERNALMEASURE", "Type"): "Keyword",
    ("FIRSTNONBLANK", "ColumnName"): "ColumnOrTable",
    ("FIRSTNONBLANKVALUE", "ColumnName"): "ColumnOrTable",
    ("KEEPFILTERS", "Expression"): "Filter",
    ("LASTNONBLANK", "ColumnName"): "ColumnOrTable",
    ("LASTNONBLANKVALUE", "ColumnName"): "ColumnOrTable",
    ("NAMEOF", "Value"): "Reference",
    ("NATURALJOINUSAGE", "Expression"): "Table",
    ("NONVISUAL", "Expression"): "Filter",
    ("PATHITEM", "Type"): "ScalarOrKeyword",
    ("PATHITEMREVERSE", "Type"): "ScalarOrKeyword",
    ("RELATEDTABLE", "Table"): "TableRef",
    ("SAMPLE", "OrderBy"): "Scalar",
    ("SAMPLEAXISWITHLOCALMINMAX", "Axis"): "Column",
    ("SAMPLEAXISWITHLOCALMINMAX", "Measure"): "Column",
    ("TREATAS", "Expression"): "Table",
    ("XIRR", "Dates"): "Scalar",
    ("XNPV", "Dates"): "Scalar",
}

# DAX RETURN_TYPE is blank. Never infer a scalar from a missing return type.
returns = {
    "Unknown": """
        COLLAPSE COLLAPSEALL EXPAND EXPANDALL NATURALJOINUSAGE SAMPLEAXISWITHLOCALMINMAX
        SAMPLECARTESIANPOINTSBYCOVER TEXTCONTAINS TEXTSIMILARITY
    """,
    "Table": """
        ADDCOLUMNS ADDMISSINGITEMS ALL ALLEXCEPT ALLNOBLANKROW ALLSELECTED CALCULATETABLE
        CALENDAR CALENDARAUTO COLUMNSTATISTICS CROSSJOIN CURRENTGROUP DATATABLE DATEADD
        DATESBETWEEN DATESINPERIOD DATESMTD DATESQTD DATESWTD DATESYTD DETAILROWS DISTINCT
        ENDOFMONTH ENDOFQUARTER ENDOFWEEK ENDOFYEAR EXCEPT FILTER FILTERS FIRSTDATE FIRSTNONBLANK
        GENERATE GENERATEALL GENERATESERIES GROUPBY GROUPCROSSAPPLY INDEX INTERSECT KEEPFILTERS LASTDATE
        LASTNONBLANK LINEST LINESTX NATURALINNERJOIN NATURALLEFTOUTERJOIN NEXTDAY NEXTMONTH
        NEXTQUARTER NEXTWEEK NEXTYEAR OFFSET PARALLELPERIOD PREVIOUSDAY PREVIOUSMONTH
        PREVIOUSQUARTER PREVIOUSWEEK PREVIOUSYEAR RANGE RELATEDTABLE ROW SAMEPERIODLASTYEAR
        SAMPLE SELECTCOLUMNS STARTOFMONTH STARTOFQUARTER STARTOFWEEK STARTOFYEAR
        SUBSTITUTEWITHINDEX SUMMARIZE SUMMARIZECOLUMNS TOPN TOPNSKIP TREATAS UNION VALUES WINDOW
    """,
    "TableRef": "TABLEOF",
    "Never": "ERROR",
    "Modifier": "ALLCROSSFILTERED CROSSFILTER REMOVEFILTERS USERELATIONSHIP",
    "Clause": """
        IGNORE MATCHBY NONVISUAL ORDERBY PARTITIONBY ROLLUP ROLLUPADDISSUBTOTAL
        ROLLUPGROUP ROLLUPISSUBTOTAL
    """,
    "ScalarOrTable": "EVALUATEANDLOG",
    "Scalar": """
        ABS ACCRINT ACCRINTM ACOS ACOSH ACOT ACOTH AMORDEGRC AMORLINC AND APPROXIMATEDISTINCTCOUNT
        ASIN ASINH ATAN ATANH AVERAGE AVERAGEA AVERAGEX BETA.DIST BETA.INV BITAND BITLSHIFT BITOR
        BITRSHIFT BITXOR BLANK CALCULATE CEILING CHISQ.DIST CHISQ.DIST.RT CHISQ.INV CHISQ.INV.RT
        CLOSINGBALANCEMONTH CLOSINGBALANCEQUARTER CLOSINGBALANCEWEEK CLOSINGBALANCEYEAR
        COALESCE COMBIN COMBINA COMBINEVALUES CONCATENATE CONCATENATEX CONFIDENCE.NORM CONFIDENCE.T
        CONTAINS CONTAINSROW CONTAINSSTRING CONTAINSSTRINGEXACT CONVERT COS COSH COT COTH COUNT
        COUNTA COUNTAX COUNTBLANK COUNTROWS COUNTX COUPDAYBS COUPDAYS COUPDAYSNC COUPNCD COUPNUM
        COUPPCD CUMIPMT CUMPRINC CURRENCY CUSTOMDATA DATE DATEDIFF DATEVALUE DAY DB DDB DEGREES
        DISC DISTINCTCOUNT DISTINCTCOUNTNOBLANK DIVIDE DOLLARDE DOLLARFR DURATION EARLIER EARLIEST
        EDATE EFFECT EOMONTH EVEN EXACT EXP EXPON.DIST EXTERNALMEASURE FACT FALSE FIND FIRST
        FIRSTNONBLANKVALUE FIXED FLOOR FORMAT FV GCD GEOMEAN GEOMEANX HASH HASONEFILTER HASONEVALUE
        HOUR IF IF.EAGER IFERROR INT INTRATE IPMT ISAFTER ISATLEVEL ISBLANK ISBOOLEAN ISCROSSFILTERED
        ISCURRENCY ISDATETIME ISDECIMAL ISDOUBLE ISEMPTY ISERROR ISEVEN ISFILTERED ISINSCOPE ISINT64
        ISINTEGER ISLOGICAL ISNONTEXT ISNUMBER ISNUMERIC ISO.CEILING ISODD ISONORAFTER ISPMT
        ISSELECTEDMEASURE ISSTRING ISSUBTOTAL ISTEXT LAST LASTNONBLANKVALUE LCM LEFT LEN LN LOG LOG10
        LOOKUP LOOKUPVALUE LOOKUPWITHTOTALS LOWER MAX MAXA MAXX MDURATION MEDIAN MEDIANX MID MIN
        MINA MINUTE MINX MOD MONTH MOVINGAVERAGE MROUND NAMEOF NETWORKDAYS NEXT NOMINAL NORM.DIST
        NORM.INV NORM.S.DIST NORM.S.INV NOT NOW NPER ODD ODDFPRICE ODDFYIELD ODDLPRICE ODDLYIELD
        OPENINGBALANCEMONTH OPENINGBALANCEQUARTER OPENINGBALANCEWEEK OPENINGBALANCEYEAR OR PATH
        PATHCONTAINS PATHITEM PATHITEMREVERSE PATHLENGTH PDURATION PERCENTILE.EXC PERCENTILE.INC
        PERCENTILEX.EXC PERCENTILEX.INC PERMUT PI PMT POISSON.DIST POWER PPMT PREVIOUS PRICE
        PRICEDISC PRICEMAT PRODUCT PRODUCTX PV QUARTER QUOTIENT RADIANS RAND RANDBETWEEN RANK
        RANK.EQ RANKX RATE RECEIVED RELATED REPLACE REPT RIGHT ROUND ROUNDDOWN ROUNDUP ROWNUMBER
        RRI RUNNINGSUM SEARCH SECOND SELECTEDMEASURE SELECTEDMEASUREFORMATSTRING SELECTEDMEASURENAME
        SELECTEDVALUE SIGN SIN SINH SLN SQRT SQRTPI STDEV.P STDEV.S STDEVX.P STDEVX.S SUBSTITUTE
        SUM SUMX SWITCH SYD T.DIST T.DIST.2T T.DIST.RT T.INV T.INV.2T TAN TANH TBILLEQ TBILLPRICE
        TBILLYIELD TIME TIMEVALUE TODAY TOCSV TOJSON TOTALMTD TOTALQTD TOTALWTD TOTALYTD TRIM
        TRUE TRUNC UNICHAR UNICODE UPPER USERCULTURE USERNAME USEROBJECTID USERPRINCIPALNAME
        UTCNOW UTCTODAY VALUE VAR.P VAR.S VARX.P VARX.S VDB WEEKDAY WEEKNUM XIRR XNPV YEAR
        YEARFRAC YIELD YIELDDISC YIELDMAT
    """,
}
results = {name: kind for kind, group in returns.items() for name in group.split()}


def argument(function, token):
    match = re.fullmatch(r"(\w+)(\??)(\*\d*)?(!?)", token, re.ASCII)
    if not match:
        raise ValueError(token)
    label, optional, repeat, skip = match.groups()
    kind = "Unknown"
    if function in results or function.startswith("INFO."):
        kind = overrides.get((function, label), labels.get(label, "Unknown"))
    arg = f'arg("{label}", {kind})'
    if optional:
        arg += ".optional()"
    if repeat:
        arg += f".repeat({repeat[1:] or '0'})"
    if skip:
        arg += ".skippable()"
    return arg


def generate():
    lines = {}
    # Confirmed by service calls, not returned by Discover. See the crate README.
    observed = [
        "observed HASH Value*",
        "observed GROUPCROSSAPPLY GroupBy_ColumnName?*1 FilterTable?*2 Name?*3 Expression?*3",
    ]
    for row in (crate / "tests" / "engine.txt").read_text("utf-8").splitlines() + observed:
        origin, name, *params = row.split()
        if origin == "1":  # MDX, including names shared with DAX
            continue
        if origin not in ("3", "4", "observed") or name in lines or not re.fullmatch(r"[A-Z0-9_.]+", name):
            raise ValueError(row)
        result = "Table" if name.startswith("INFO.") else results.get(name, "Unknown")
        args = ", ".join(argument(name, token) for token in params)
        lines[name] = f'    function("{name}", Return::{result}, &[{args}]),'
    if missing := results.keys() - lines.keys():
        raise ValueError(f"Review removed names: {sorted(missing)}")
    source = [
        "// Generated by tools/function-catalog/generate.py. Do not edit.",
        "use super::{Function, Kind::*, Return, arg, function};",
        "",
        "#[rustfmt::skip]",
        "pub(super) static FUNCTIONS: &[Function] = &[",
        *(lines[name] for name in sorted(lines)),
        "];",
    ]
    (crate / "src" / "catalog.rs").write_text("\n".join(source) + "\n", "utf-8", newline="\n")


if __name__ == "__main__":
    generate()
