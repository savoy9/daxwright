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
