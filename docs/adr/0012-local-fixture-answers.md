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
scope. Do not infer calendar groups from column names: the compiler model
doesn't carry the primary, associated and time-related column bindings.

We compared 1,224 synthetic requests with Power BI Import 17.0.108.17
at compatibility level 1702 and the pinned `9c94465` compiler, including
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
