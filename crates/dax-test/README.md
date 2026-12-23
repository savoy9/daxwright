# Compare two versions of a measure

`equiv` asks the engine for each version separately. It never puts two
measures in the same row to save a request. A blank on one side cannot
keep a row alive on the other. Use full metadata access.

The same rules apply to Import, Direct Lake, DirectQuery, Dual and composite
models. You manage data loads between queries: an XMLA session is **not**
a snapshot. `equiv` checks available model, partition and measure metadata
before loading the model and after the last query. If it detects a change,
it refuses the comparison. Run it again once the model is stable. Missing
version fields alone cause no warning or refusal.

```powershell
daxwright equiv --desktop 12345 '[Total Units]' 'SUMX(Dispatch, Dispatch[Units])'
daxwright equiv --desktop 12345 '[Sample]' --edits $folder --max-queries 24
daxwright equiv --desktop 12345 '[Billed]' '[New Bill]' --column 'Dispatch[Sku]' --column 'Dispatch[Depot]' --filter 'Dispatch[Units] > 0'
daxwright equiv --desktop 12345 '[Billed]' '[New Bill]' --query 'EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot], "value", [__equiv])'
```

Replace `--desktop 12345` with `--service <workspace-xmla-url> <model>`
for an approved service model. No deployment, refresh or sign-in prompt.
Keep the output private: even a small comparison returns business data.
Add `--role <name>` once per role and/or `--as-user <UPN>` to compare
under a [verified identity](../dax-live/README.md#query-identity).
Both sides, including the `VALUES` samples and custom queries, run in that
one session. The caller loads metadata and checks versions separately.

## What runs

With two expressions, compare them as written against the same live model.
With `--edits`, give **one affected, deployed measure** and the complete
matching `definition` folder. The right side uses the same
[edit checks and transitive definitions as run](../dax-live/README.md#previewing-edits).
Compare the named measure first, then **all** other affected deployed
measures by qualified name, including callers through model functions
and unrelated edits in that folder. New measures can be dependencies but
have no deployed counterpart and are listed as skipped. An unchanged
folder, an unaffected target or unsafe edits cause a refusal.

Both sides and all subjects use the same column list:

1. Repeat `--column 'Table[Column]'` for one to four columns in caller
   order. Otherwise follow bound measure and function dependencies from
   both versions, filters and the custom query. From referenced tables
   follow active relationships toward the filtering table, and both ways
   for bidirectional relationships. With no table references consider all
   tables. Exclude private or hidden tables, hidden columns, binary and
   variant columns.
2. Choose up to three columns, sorting by non-key first, then string,
   Boolean or date before other types, then referenced columns, then
   related tables before directly accessed tables, then qualified spelling.
   This is a heuristic, not a cardinality estimate. Override it for slicers
   and inactive relationships that matter.
3. For each subject generate a total, an explicit `TREATAS({BLANK()}, ...)`
   per column (an empty selection if no blank exists), single-column groups
   and every pair of columns. Use the first three distinct nonblank values
   of each column in engine order. `SUMMARIZECOLUMNS` uses the engine's
   existing combinations within a table; a constant `__keep` retains groups
   with a blank measure. This does not cover all values, blank combinations,
   larger groups or arbitrary subtotals. Repeated `--filter` arguments
   intersect the generated contexts via `KEEPFILTERS` in `CALCULATETABLE`.
   The total is relative to those filters.

`--query` adds a separate pair per subject, **not** a replacement for the
generated contexts. Use `-` for UTF-8 stdin. Supply one `EVALUATE`, optionally
with `DEFINE VAR`, and one unqualified `[__equiv]` reference for the scalar.
The engine must return `[value]` and unique key columns including any
subtotal flags. Put filters for this query in the query itself. Only the
reference is replaced with the parenthesized expression; do not put it in
a key or use an unrelated output as the value. No keep column is added.
A suppressed row on just one side is a difference. Two absent rows provide
no evidence. Keep the original visual shape for `ALLSELECTED`: reconstructing
filters from a result row need not reproduce its value.

## Reading a result

Use `engine.comparison` together with `engine.queries`. Each `pairs` entry
identifies its `subject`, zero-based `left` and `right` replay indices,
`coverage` in `EVALUATE` order, a difference count and the first five
differences in result-set then serialized key order. For example, for a
difference `d` in pair `p`, read `engine.queries[p.left].dax` and
`engine.queries[p.left].resultSets[d.resultSet].rows[d.leftRow]`.
Read the right row analogously. A null row index means absent. Never
join by position. All columns except `[value]` form the exact typed key,
independent of column order. Duplicate keys, duplicate labels, different
key columns, non-finite keys or a NaN value refuse comparison.

* Types must match. Blank, empty text and zero differ. Strings, dates,
  Booleans, 64-bit integers and fixed-point currency compare exactly.
  Doubles compare exactly or within **absolute** `--tolerance` (default
  `1e-9`, finite and nonnegative; `0` disables it). No relative scaling.
  `coverage[].tolerated` counts unequal values accepted by tolerance.
  `matched` counts common keys, including `bothBlank`. Context counts are
  paired rows across subjects and queries, not globally distinct filters.
* `ok` (0) means **no difference found in N contexts**, not proof.
  As with `check`, a finding is nonzero and has an error diagnostic.
  Unlike a refusal, a counterexample is usable evidence: `degraded` (1),
  `equiv-difference`, verdict `different` and the replays. A query-local
  DAX rejection has an empty `resultSets` array and diagnostics. One
  rejection is a difference for that Execute, not an inferred failing
  row (`resultSet` is null). Two rejections do not establish agreement.
  Under impersonation, engine errors are redacted and refuse the comparison
  instead: an object hidden by security isn't evidence of a bad rewrite.
* `degraded` (1), `equiv-inconclusive` means insufficient evidence when
  there is no counterexample: e.g. no matched rows, a pair blank throughout,
  no sampled singles, incomplete binding or metadata, uncertain volatility,
  `ALLSELECTED`, `INDEX`/`OFFSET`/`WINDOW` (query shape), `USERCULTURE`
  (session language) or cut coverage. Warnings
  from `run` can also degrade a result. Read `reason`, `skipped` and
  `truncated`; gate a rewrite on **exit 0**.
* `refused` (2) returns no values. Examples: known volatile or selected
  measure functions, any calculation group (cannot rule out implicit
  selection), unsafe edits, malformed inputs, transport or session failure,
  throttling and time exhaustion. The command never retries.

Defaults are `--max-queries 16 --max-rows 1000 --timeout-ms 30000`.
One generated pair costs two Executes, each with up to 15 `EVALUATE`s.
Metadata reads consume time, not DAX queries or rows. `engine.used` includes
rows consumed even if a later error discards them. Never infer missing
rows from a truncated prefix. A query or row cut lists unpaired work as
skipped and sets `truncated`; a deadline aborts the comparison and retains
only usage and the reason. See [runner limits](../dax-live/README.md#previewing-edits).

## Reproduce on Desktop

Offline: `cargo test --locked -p dax-test`. For the opt-in CLI test, use
Windows with Desktop PBIP support. From the repo root:

```powershell
cargo build --locked -p dax-cli
$lab = Join-Path $env:TEMP "equiv-$([guid]::NewGuid())"
uv run --no-project python crates\dax-test\tests\desktop.py $lab
```

Open only that copy of `DispatchLab.pbip` in a fresh instance. Set `$port`
to [its port](../../benchmarks/agent-eval/README.md#run-a-trial), then run:

```powershell
uv run --no-project python crates\dax-test\tests\desktop.py $lab --port $port
```

The synthetic copy adds a blank depot, a caller that filters a rate not
in the leaf's sample and four read roles. The test checks typed literals
in both response formats, including the sign of zero. Set
`$env:DAXWRIGHT_NO_BINARY_XML = '1'` to run the remaining checks with
text XML instead of binary. The identity checks cover separate
and combined roles, a dynamic user, a dropped role, a hidden column, edited
measures, restricted samples and both debugger commands. Close without
saving. On Desktop, **9/9 correct**
(seven benchmark alternatives, a two-key lookup and a folder edit) and **8/8 broken**
(four benchmark value/blank mistakes, total-only, blank-only, pair-only
and dependent-only) were judged correctly. The last edit changed zero
sampled leaf cells but nine caller cells. The CLI also checks the original
caller before and after, blank suppression, errors and budget cuts. The
`LOOKUPVALUE` comparison previously had unverified volatility; it now
reports no difference found in 15 contexts on this model.

MCP remains offline. Live `run` and `equiv` would need a server-configured
approved target and edit root, credentials outside tool arguments, enforced
budget ceilings and cancellation, explicit consent to return rows and
definitions, and no result logging. Reuse these operations and the shared
`CommandResult`; expose the verdict separately from protocol errors.
