# Run small synthetic fixtures locally; confirm with Power BI

Opening a fresh model for every variant dominates a small test. In three cold
runs of an eight-row fixture, median time to the first answer was 23.5 s on
Desktop and 24.6 s hosted, versus 1.3 s with cached local dependencies.
Linux CI also needs a path without a workspace, sign-in, Windows or TOM.

Give `test` an explicit `duckdb` target. Reuse the suite, typed assertions and
fixture checks. A long-lived Node worker compiles DAX with
[dax-sql](https://github.com/djouallah/dax-sql) and runs it in an external
DuckDB library. Reuse unchanged tables within a batch. A recipe generates
rows locally, not by executing M. Neither a Rust port nor a second DAX
implementation would resolve disagreements with Power BI.

Fixture semantics are independent of storage. Default to the model's mode
where unambiguous, allow an override, and report the local source and rules.
Import must account for unmatched keys after each edit, not just at startup.

Local answers are evidence about the fixture, not a reference, security
check or performance measurement. Apply [the refusal rule](0005-refuse-rather-than-guess.md)
to unsupported cases, including known differences in arithmetic and result
types. Keep Power BI as the independent reference for snapshots and final
confirmation. Use [kept fixtures](0011-kept-import-fixtures.md) for larger
models or repeated engine measurements.

## Check time intelligence per case

The fixture can declare a calendar without every query using its tags. Bind
the date argument and follow measure references before compiling each case.
Ordinary projections, filters, calculations and relationships can then run
even if another measure uses a calendar. Keep implicit calculations in
scope. Do not infer calendar groups from column names. Pass resolved groups
only when we can represent the whole verified calendar.

### Recheck at dax-sql v0.7.0

The [Import replay](../../benchmarks/import-answers) recovered 14 of 15
differences. Metadata still needs Power BI: a fixture cannot reproduce a
deployed catalog. Let the compiler handle stored-row `TOPNSKIP` in Import;
it rejects unsupported inputs and count or skip expressions reading an
outer row. Neither compiler errors nor implicit arithmetic errors count as
an expected `ERROR`.

We also repeated the four-day example below against Power BI Import at
compatibility level 1702. With one calendar containing only primary date,
month, quarter and year groups, v0.7.0 returned **3** for the February
year- and quarter-to-date counts and **2** for month-to-date, by column or
calendar name. A separate flag excluding January still reduced the year
count to **2**. Ranking dates by the sum of their year under the month
filter gave rank **2** with tags, **3** without. A marked date key also
gave **2**. Only use these rules for verified physical dates without a
possible relationship blank row. Keep the simple classic projections for
other calendar shapes.

The named `FIRSTDATE` column order and the missing classic `DATESINPERIOD`
start below **still disagree**. The missing-start change upstream applies
to a calendar argument, not a column. Keep named table calls, optional
arguments, old dates, year 9999, blanks and uncertain selections out.
Constant `DATE` + `TIME` now folds correctly; `MIN` of the physical day
plus `0.000001` still compares unequal to adding `26/25920000` locally,
unlike Power BI.

Use the compiler's fixed-decimal division in ten-thousandths. For
`(CURRENCY(900719925474099)+CURRENCY(0.1234))/2`, both engines now return
`450359962737049.5488`. Selected branches and varying amounts agreed too.
Keep checking for a quotient widened before conversion and refuse DuckDB
`VARIANT` output. For example, in
`SELECTCOLUMNS({1,2},"x",IF([Value]=1,CURRENCY(900719925474099)+CURRENCY(0.1234),"a"))`
Power BI preserves the currency but DuckDB now stores a double ending in
`.1`. A value-only comparison on smaller amounts can hide the type change.

### Evidence at the previous pin

We compared 1,224 synthetic requests with Power BI Import 17.0.108.17
at compatibility level 1702 and the `9c94465` compiler, including
probes with explicit calendar groups supplied directly to the compiler.
Another 11 Power BI probes checked the regression fixture and an absent
start date. We checked ordered labels, types, rows, blanks and errors. The fixtures
covered a complete leap quarter, sparse periods, year and quarter boundaries,
tagged and unrelated filters, empty selections, duplicates and old dates.

- On untagged physical dates, the basic classic first/last date, period,
  previous month and month/quarter/year-to-date calls agreed on modern
  midnight values. This is not evidence for arbitrary date expressions,
  optional arguments, generated dates, date keys or relationship blank rows.
  With a blank and January 1 in a column, `FIRSTDATE` under an empty filter
  returned no rows in Power BI but one blank row locally. An epoch date
  could likewise match an empty selection. The [Import replay](../../benchmarks/import-answers)
  also records old-date errors that the compiler misses.
- Tags matter even with a **column** argument. For January 31, February 1,
  February 29 and March 1 of 2024, tag `Dates[Stamp]`, `[Mo]`, `[Qtr]` and
  `[Yr]` by date, month (`YYYYMM`), quarter (`YYYYQ`) and year. With
  `EVALUATE ROW("v", CALCULATE(TOTALYTD(COUNTROWS(Dates), Dates[Stamp]), Dates[Mo]=202402))`,
  Power BI returns `[v]` Int64 **3**, not the compiler's **2**. Without
  tags both return **2**. A classic `DATESINPERIOD` filter can also leave
  a month filter in place locally that Power BI clears. Returning the
  classic date table itself agreed, including inside `CALCULATETABLE`;
  distinguish the result argument from filter arguments.
- On the same four untagged dates, `EVALUATE DATESINPERIOD(Gaps[Stamp],
  dt"2024-02-15",-1,MONTH)` returned January 31 and February 1 in Power BI,
  but no rows locally. Require evidence that the start is in the column.
- Named calendar totals agreed in these probes when given the full groups,
  but that did not extend to tables. With groups declared date, year,
  quarter, month, `FIRSTDATE('Dates Cal')` returned Stamp, Mo, Qtr, Yr
  in Power BI and Stamp, Yr, Qtr, Mo locally. Missing endpoints also
  changed row counts for `DATESINPERIOD` and `DATESBETWEEN`.
- `DATEADD` over odd days of the month in a complete series returned an empty
  table locally instead of Power BI's contiguity error. The visible dates
  depend on filter context, not just the fixture's stored values.
