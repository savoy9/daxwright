# Test DAX without deploying changes

`test` checks explicit expectations. `equiv` compares two versions over
generated filter contexts. Both use Power BI for every value. Neither writes
to the model. Keep the suite and synthetic inputs beside the model in Git.
Keep live results, connection details and snapshots private.

## Run a suite

```powershell
daxwright test tests/cases.json --model definition --fixtures tests/data.json --check --format summary
daxwright test tests/cases.json --model definition --desktop 12345 --case units --format summary
daxwright test tests/cases.json --edits definition --config tests/targets.json --target hosted --case units --format junit
```

`--model` binds the tests to local TMDL, then queries the **deployed**
definitions. `--edits` binds to the candidate folder and injects its changed
measures, functions and all dependent measures with the same
[safety checks as run](../dax-live/README.md#previewing-edits). Use a complete
matching folder. Like `equiv`, `--edits` checks for model changes around
the run. A refresh marker alone, storage mode or the presence of roles
does not gate `test`. `--model` needs only query access.
One connection serves all dev cases. Repeat `--role` and/or use `--as-user`
to [override query identity](../dax-live/README.md#query-identity); otherwise
the caller's permissions apply.

`--check` needs no sign-in or Desktop, including on Linux and macOS. It
checks the whole JSON catalog before applying any repeated `--case` selectors
(exact IDs, catalog order). Unknown keys, duplicate IDs, invalid types,
unbound measures or columns diagnosed by `check`, and invalid expectations
stop execution before connection. This isn't proof of engine acceptance.
One case has one `EVALUATE`, even for a negative test. A measure takes one
reference and optional DAX filter expressions intersected with `KEEPFILTERS`;
it returns `[value]`. Use a full query for other contexts or projections.

Example `tests/cases.json` for a model with `[Units]` and `Lines[Qty]`:

```json
{
  "cases": [
    {
      "id": "units", "kind": "dev model",
      "input": {"measure": {"name": "[Units]", "filters": ["Lines[Qty] > 0"]}},
      "expect": {"structure": {"columns": [{"name": "[value]", "type": "integer"}], "minRows": 1, "maxRows": 1}}
    },
    {
      "id": "total", "kind": "fixture",
      "input": {"measure": {"name": "[Units]"}},
      "expect": {"value": {"kind": "integer", "value": "4"}}
    },
    {
      "id": "byQty", "kind": "fixture",
      "input": {"query": "EVALUATE SUMMARIZECOLUMNS(Lines[Qty], \"n\", [Units])"},
      "expect": {"table": {
        "columns": [{"name": "Lines[Qty]", "type": "integer", "key": true}, {"name": "[n]", "type": "integer"}],
        "rows": [[{"kind": "integer", "value": "2"}, {"kind": "integer", "value": "4"}]]
      }}
    },
    {
      "id": "reject", "kind": "dev model",
      "input": {"query": "EVALUATE ROW(\"n\", ERROR(\"invalid quantity\"))"},
      "expect": {"error": "invalid quantity"}
    }
  ]
}
```

**Assertions.** `value` requires one row and one column. `table` and
`snapshot` check count, exact XMLA labels and declared types by position
before matching values. `structure` checks just the required named columns
and/or inclusive bounds, including metadata on empty results. `error` is a
Rust regex against a query-local engine diagnostic (including its code if
present); success or a different rejection fails. Syntax, connection,
identity and budget failures never satisfy it. Under impersonation error
text is withheld, so engine rejections refuse the run.

Use [tagged cells](../../docs/adr/0006-shared-json-formats.md#cells-and-values)
everywhere: `integer` and `currency` are signed 64-bit **strings**, the latter
in ten-thousandths, `double` is round-trippable text, `dateTime` is the
engine's zone-free ISO text (e.g. `2025-01-01T00:00:00.003333`), `boolean`
is a JSON Boolean and `string` is text. A `variant` column can contain
different tagged types. `{"kind":"blank"}`, zero, empty text and **no row**
are distinct. A table with `rows: []` asserts an empty result; NaN cannot
establish equality. No untyped numbers or implicit conversions.

By default, group by exact typed `key` columns (none means one group).
Match duplicates one-to-one, maximizing matching pairs before classifying
leftovers as changed, missing or extra. For positional comparison, omit keys
and set `"compare":{"ordered":true}` on the case. Use `ORDER BY` for a
stable order. Defaults are exact. `"compare":{"currency":"2","double":"1e-9"}`
allows an absolute difference of 0.0002 in currency and a relative difference
of `1e-9` times the larger absolute double. Keys never use tolerance.
Exact matches use typed row counts. Tolerant matching allows four million
candidate slots per case, charging a full key group per search step. If it
exhausts that allowance the run is incomplete, not a mismatch. Add exact
keys or use ordered results to narrow the search.

## Fixtures and targets

`--fixtures tests/data.json` supplies **one complete input set per invocation**
for selected `fixture` cases. For the example, `Lines` has one physical
whole-number column; `Units = SUM(Lines[Qty])`.

```json
{
  "tables": [{
    "name": "Lines",
    "columns": [{"name": "Qty", "type": "integer"}],
    "rows": [[{"kind": "integer", "value": "2"}], [{"kind": "integer", "value": "2"}]]
  }]
}
```

Use exact TMDL **model names**, not source names. Include a typed header
even for empty tables. Don't supply calculated columns, calculated tables
or calculation groups. Use `integer` for Int64 and `currency` for Decimal.
`--check` reports stale tables and columns by file and name, mismatched
types and widths, blanks in keys or `isNullable: false` columns, and
duplicates in keys, unique columns and relationship one-sides. Nonblank
foreign keys must exist on the one-side, including for inactive relationships.
For intentional orphans add `"allowOrphans":["relationship-name"]` beside
`tables`. This does not waive uniqueness. For one-to-one relationships the
`from` side must reference `to`; many-to-many has no required parent.
Offline checks compare strings in lowercase, not with the engine's full
collation, and cannot verify membership against calculated data.
Use another fixture file for another set of inputs.

**Fixture execution is not available yet.** A selected fixture is `notRun`
and makes a live run incomplete (2), never a pass or a query against the
dev model. Offline success says `checked`, not `passed`.

Example `--config tests/targets.json` (no tokens or credentials):

```json
{
  "target": "local", "localPort": 12345,
  "workspace": "powerbi://api.powerbi.com/v1.0/myorg/Example", "model": "Development"
}
```

`--target local` selects Windows Desktop; `--target hosted` selects the
service using the existing Azure CLI session. `--desktop <port>` and
`--service <workspace URL> <model>` override both the setting and address.
Targets belong to the provider, not the catalog. Keep real addresses out of
public examples. The [GitHub Actions workflow](examples/github.yml) uses
OIDC; the [Azure Pipelines example](examples/azure-pipelines.yml) runs inside
an Azure CLI service-connection task. Both assume a trusted runner with
`daxwright` and `az` installed and an identity allowed to query the model
and read metadata for edits. They check fixtures before login, run only
`units` on an existing hosted dev model and publish JUnit. Both are examples,
not run on those CI services. Never run untrusted changes with model access.

## Snapshots and reports

Use `"expect":{"snapshot":[{"name":"[value]","type":"integer"}]}` in a
case. [DispatchLab](tests/dispatch.json) includes two such cases. On the
[disposable project below](#reproduce-on-desktop):

```powershell
$before = Join-Path $env:TEMP "before-$([guid]::NewGuid()).json"
$cases = @('crates/dax-test/tests/dispatch.json', '--desktop', $port, '--case', 'leaf', '--case', 'caller', '--format', 'summary')
daxwright test @cases --model "$lab/DispatchLab.SemanticModel/definition" --record $before
daxwright test @cases --edits "$lab/broken" --snapshot $before
daxwright test @cases --edits "$lab/good" --snapshot $before
Remove-Item -LiteralPath $before
```

No default write. `--record` requires a **new file outside Git** in an
existing private directory. Only selected snapshot cases are recorded,
and only after a successful run. Other selected assertions still run.
The snapshot contains actual rows, exact replay DAX, types and identity
overrides. `--snapshot` checks IDs, kind, input query, schema and overrides
before connecting. Use the same model and caller. A snapshot is private,
not a deployment artifact. Never upload it or raw JSON to CI logs.

`--format json` (default) includes private `engine.queries` replays and
`tests.cases` verdicts, observed types, query indices and zero-based
changed `[expected,actual]`, missing (expected) and extra (actual) indices.
`--format summary` and `--format junit` omit rows, queries and engine
messages. Use private JSON for detailed offline refusals too: invalid input
can include DAX or literals. `tests.comparisons` counts assertions evaluated, including failed,
structural, negative and empty-table assertions. Checks, recordings and
unavailable cases don't count and are skipped in JUnit. Exit **0** means
no failure (check or record alone is not a test pass), **1** a failed
assertion and **2** incomplete, including a clipped result. For a regression
gate require exit 0 **and** positive comparisons. The whole invocation shares
`--max-queries 16 --max-rows 1000 --timeout-ms 30000` unless overridden.

## Compare two versions of a measure

`equiv` asks the engine for each version separately. It never puts two
measures in the same row to save a request. A blank on one side cannot
keep a row alive on the other. Use full metadata access.

The same rules apply to Import, Direct Lake, DirectQuery, Dual and composite
models. You manage data loads between queries: an XMLA session is **not**
a snapshot. `equiv` checks available model, partition and measure metadata
before loading the model and after the last query. If it detects a model
change, it refuses the comparison. Missing version fields and partition
refresh timestamps or bookmarks alone cause no warning or refusal.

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

The `test` control records 22 for the leaf and 2 for the caller. Adding one
fails both; the rate-specific change keeps 22 but changes the caller to 3.
The `SUMX` rewrite and the untouched live model both match both snapshots.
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

[`run` and `equiv` over MCP](../../README.md#register-the-mcp-server) use
the same operations and `CommandResult`. Pass `target` on each call and
use `edits: true` instead of a path for the server's startup folder.
