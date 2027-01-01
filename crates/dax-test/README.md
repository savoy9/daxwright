# Test DAX without deploying changes

`test` checks explicit expectations. `equiv` compares measures over generated
filter contexts or [whole queries](../../docs/commands.md#compare-whole-queries)
over supplied parameters and filters. Power BI is the reference. For small synthetic
tests, [DuckDB](#duckdb-fixtures) can run locally without Power BI. Neither
command writes to a dev model. For larger data or repeated
measurements, [keep an imported fixture](#kept-import-fixtures) instead.
Keep the suite and synthetic inputs beside the model in Git.
Keep live results, connection details and snapshots private.

## Run a suite

For a live dev model or kept Import fixture, add [performance limits](../../docs/commands.md#test-performance)
beside `expect` to check scans, callback scans or time against a baseline.
These cases need trace permission, not just query access.

```powershell
daxwright test tests/cases.json --model definition --fixtures tests/data.json --check --format summary
daxwright test tests/cases.json --model definition --desktop 12345 --case units --format summary
daxwright test tests/cases.json --edits definition --config tests/targets.json --target hosted --case units --format junit
```

For **dev model** assertions, omit `--model` to bind to live metadata just
like MCP. This path checks the catalog's structure, IDs and expectations
but binds only selected cases to the live model or edit folder. With
`--edits`, binding happens before the connection opens.
With [visible names only](../dax-live/README.md#read-and-build),
whole queries leave unverified names to the engine. A `measure` input
requires a visible measure. Offline checks, snapshots and fixtures still
need a local model.

`--model` binds the tests to local TMDL, then queries the **deployed**
definitions. `--edits` binds to the candidate folder and injects its changed
measures, functions and all dependent measures with the same
[safety checks as run](../dax-live/README.md#previewing-edits). Use a complete
matching folder. Like `equiv`, `--edits` checks for model changes around
the run. A refresh marker alone, storage mode or the presence of roles
does not gate `test`. `--model` alone normally needs only query access.
With a [measure family recipe](../../docs/commands.md#generate-measure-families-in-memory),
even one selecting no bases, dev model tests require full metadata permissions
and a complete matching model. They compare the deployed definitions as for
`--edits` and refuse differences, including unrelated structural drift, rather
than run against stale measures.
One connection serves all dev cases. Repeat `--role` and/or use `--as-user`
to [override query identity](../dax-live/README.md#query-identity); otherwise
the caller's permissions apply.

Read the first line of `--format summary` or `tests.source` and
`tests.injectedDefinitions` in JSON and MCP. `offline` checks the suite
without running it, `deployed` runs the target's definitions and `edited`
requests preview. Zero injected definitions in edited mode means there
were no replacements on a successful run. Counts include dependent callers
once per target, not once per case. To inspect a failure privately, select
that case with `--case <id> --format json` or MCP `select` and `full: true`.

`--check` needs no sign-in or Desktop, including on Linux and macOS. It
checks the whole JSON catalog before applying any repeated `--case` selectors
(exact IDs, catalog order). Unknown keys, duplicate IDs, invalid types,
unbound measures or columns diagnosed by `check`, and invalid expectations
stop execution before connection. This isn't proof of engine acceptance.
One case has one `EVALUATE`, even for a negative test. A measure takes one
reference and optional DAX filter expressions intersected with `KEEPFILTERS`;
it returns `[value]`. Use a full query for other contexts or projections.

Both the CLI and MCP accept suite paths such as `tests/cases.json`.
Over MCP keep files inside `--root` or the startup model folder, without
links. You can also [pass the JSON inline](../../docs/commands.md#run-expected-results-over-mcp).

In a saved suite, `input.queryFile` reads a UTF-8 `.dax` file relative to
the suite, not the working directory. For example, with
`EVALUATE ROW("n", @n)` in `queries/count.dax`, use this case in
`tests/cases.json`:

```json
{
  "id": "count", "kind": "dev model",
  "input": {"queryFile": "../queries/count.dax"},
  "parameters": {"n": {"kind":"integer","value":"42"}},
  "expect": {"value":{"kind":"integer","value":"42"}}
}
```

Inline MCP suites use paths relative to the root (no `..`), or `input.query` for text. In both forms,
[parameters](../../docs/commands.md#query-files-and-parameters) belong
to the case, so two cases can use the same query with different values.
Snapshots store the bindings privately and reject mismatches. Engine
message text is withheld for bound queries; don't assert on that text.
DuckDB leaves these cases `notRun` and runs other supported cases.

With [CLI `--project`](../../docs/commands.md#run-a-test-suite), `queryFile`
cases can inherit scalar defaults and `expect.structure` can use the
ordered `expectedOutputs` from `dax-interact.config.json`. Case parameters
override individual defaults; explicit columns replace the projection.
This is separate from `--config`, which selects test targets.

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
of `1e-9` times the larger absolute double. `absoluteDouble` sets an absolute
double tolerance instead, as in `counterexample` exports. If both are set,
either bound suffices. Keys never use tolerance.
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

Use exact TMDL **model names**, not source names. By default include every
physical column and a typed header even for empty tables. Don't supply calculated
columns, calculated tables or calculation groups. Omit source tables
without physical columns, such as measure tables. The Power BI helper
replaces their sources with empty tables containing one hidden column.
Use `integer` for Int64 and `currency` for Decimal.
Fixture integers and currency units must be in `-9223372036854775807`
through `9223372036854775806` inclusive. Use 1900–9999 for calendar years,
1899-12-30 for time only and engine ticks (1/300 second) for fractions.
`--check` reports stale tables and columns by file and name, mismatched
types and widths, blanks in keys or `isNullable: false` columns, and
duplicates in keys and unique columns. On the one side of a relationship,
Power BI requires distinct nonblank keys, even for calendar rows. Nonblank
foreign keys must exist on the one-side, including for inactive relationships.
For intentional orphans add `"allowOrphans":["relationship-name"]` beside
`tables`. This does not waive uniqueness. For one-to-one relationships the
`from` side must reference `to`; many-to-many has no required parent.
Offline checks compare strings in lowercase, not with the engine's full
collation, and cannot verify membership against calculated data.
Use another fixture file for another set of inputs.

Both Power BI targets use the same complete TOM-readable `definition` folder
(including `database.tmdl`), generator and typed checks. No target falls
back to a dev model. Missing prerequisites mean `notRun` and exit 2;
offline success says `checked`, not `passed`.

### Partial fixtures

To test `[Units]` without maintaining empty headers for the rest of a large
model, opt in **in the fixture file**, not in the test suite or target:

```json
{
  "partial": true,
  "tables": [{
    "name": "Lines",
    "columns": [{"name": "Qty", "type": "integer"}],
    "rows": [[{"kind": "integer", "value": "4"}]]
  }]
}
```

Unlisted physical tables have **zero rows**. In listed tables each omitted
physical column gets **BLANK() in every row**, not zero or empty text.
`{"partial":true,"tables":[]}` makes all physical inputs empty. Derived
objects still calculate. Supplied headers stay typed, and rows must match
their width exactly. The model must declare a supported physical type for
each omission (not Binary, Variant or unspecified). Expansion is limited
to one million implicit blank cells per file.

`--check`, DuckDB (including MCP), Desktop and hosted tests expand the
same inputs before checking keys, nullability, types and relationships.
A nonblank foreign key still needs a matching row in its parent table or
an explicit `allowOrphans` entry. No local query guards change. For Power BI
allow at least one `--max-queries` slot per model table for readback **plus**
the selected cases, e.g. `--max-queries 100` for 84 tables and one case.
[Kept Import recipes](#kept-import-fixtures) define their own schema, so
they don't accept `partial` or a separate fixture file.

When defaults were applied, JSON and MCP list them once under
`tests.fixtureDefaults`: `emptyTables` lists table names, `blankColumns`
groups column names by table and `referencedBy` maps selected fixture case
IDs to defaulted inputs their DAX references. Check this last field **even
on a pass**. It follows bound references through model expressions and
can include whole-table reads. It isn't proof of execution or completeness:
implicit filters and unbound references can be missed. Summary and JUnit
show counts and up to five names per list, with separate case warnings.
If MCP sets `truncated`, use CLI JSON for the full list. MCP trims input
names before case warnings and keeps verdict counts within its 64 KiB limit.
Omit `partial` or set it to `false` to require complete inputs again.

### Choosing a target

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

### DuckDB fixtures

Use `--target duckdb` for small synthetic tests. No Power BI account,
Desktop, Windows, M refresh or .NET helper is involved. Example Linux CI
steps after checkout with `daxwright` on PATH and your fixture files in Git:

```yaml
- uses: actions/setup-node@v4
  with:
    node-version: '22'
- run: daxwright test tests/cases.json --model definition --fixtures tests/data.json --target duckdb --case total --format summary
```

Provide Node.js 22+, npm and Git. First use fetches the
[tested dax-sql v0.7.0 revision](https://github.com/djouallah/dax-sql/commit/d1382d35253900de7eca7dfc08de519541aaf56a)
([MIT](LICENSE-dax-sql)) over HTTPS with Git, and installs
`@duckdb/node-api@2.0.1-r.2` with its platform library via npm. No DuckDB code is
linked into the CLI. Use a user-level npm registry or `npm_config_registry`
that serves the DuckDB packages, including platform dependencies. Git's
`url.<base>.insteadOf` can point to a mirror with the pinned commit. To run offline,
prime `DAXWRIGHT_DUCKDB_HOME` (default `~/.daxwright/duckdb`) with one
successful run on the same platform. A standalone `duckdb` executable does
not provide the typed Node library. Only use trusted package caches.

Supply physical inputs with `--fixtures`, using [partial fixtures](#partial-fixtures)
to omit unused inputs or `{"tables":[]}` for an entirely calculated model.
The worker receives model definitions and typed
synthetic rows, not source partitions or credentials. Model functions are
injected alongside query functions. Use `--edits` for a candidate or
`--next` for a batch of independent argument lists. One worker serves all
cases and variants, replacing only changed input tables. Each variant has
its own budget, JSON line and verdict; the largest exit code wins.
For the [MCP `test` tool](../../docs/commands.md#run-expected-results-over-mcp),
save the edited TMDL and call again with `target: {"duckdb":"data.json"}`.
Only the worker stays warm between calls, not the database.

```sh
daxwright test tests/cases.json --model definition --fixtures tests/data.json --target duckdb \
  --next tests/cases.json --model definition --fixtures tests/changed.json --target duckdb
```

For a synthetic recipe, pass `--model recipe.json --target duckdb` with
the same `dev model` cases used against the kept model. This generates the
seeded rows locally; it never connects to the deployment. Prefer
[`fixture deploy`](#kept-import-fixtures) for large or durable test models.

`tests.source` is `localDuckDb`. `tests.semantics` follows the physical
partitions or model default (Import for recipes). Set `--semantics import`
or `--semantics directlake` to override it, or use
`{"target":"duckdb","semantics":"import"}` in the config. Mixed modes
require a choice. Import trims trailing spaces and adds the blank row for
unmatched keys, checked again after edits. Direct Lake can expose a blank
row even with complete keys. Neither option changes storage.

The [Power BI Import replay](../../benchmarks/import-answers/README.md)
matched 4,255 of 4,256 requests and all 18 key controls. A literal catalog
name differed. That compiler replay is independent of this runner's checks.

This is a local comparison, **not** a Power BI result. Confirm by changing
the target to `local` or `hosted` and removing any semantics override.
Only Power BI can record snapshots, test roles or users, or measure engine
performance. Unsupported queries are `notRun`, not expected errors or
passes. A calendar declaration does not block the whole model. You can
read or filter its columns normally. The runner follows measure references. Unused
measures do not trigger this check. Calculated tables, calculated columns,
calculation items and injected definitions are checked conservatively.

For Import fixtures, `FIRSTDATE`, `LASTDATE`, `DATESINPERIOD`, `DATESBETWEEN`,
`PREVIOUSMONTH`, `DATESYTD`/`DATESQTD`/`DATESMTD` and
`TOTALYTD`/`TOTALQTD`/`TOTALMTD` can run
with a direct physical date column and no optional arguments. Use nonempty,
nonblank midnight dates in 1901-9998, without key or uniqueness flags,
on a table that isn't the one side of a relationship.

For a single calendar with a unique physical date and integer month,
quarter and year as its only four primary columns, with no associated
columns or key flags, the runner can use the day column as a filter,
calculate the three basic totals by column **or calendar name**, and
rank under a tagged period filter. For example,
`CALCULATE(TOTALYTD([Days], Dates[Stamp]), Dates[Mo]=202402)` can count
January days too. `RANKX` also works on a physical unique date key in
the same date range without relationship blank rows. Other calendar shapes
still require Power BI for these operations. Named calendar **tables**
need Power BI even for the four groups above. You can still return a
classic date table directly, e.g.
`EVALUATE CALCULATETABLE(DATESYTD(Dates[Stamp]), Dates[Mo]=202402)`.
`counterexample` can also supply a complete date key with matching,
nonblank foreign dates on one-way relationships. Its `calendars` map
expands the empty input table from `firstYear` through `lastYear` inclusive:
one rule per column in header order (`day`, `year`, `yearQuarter`,
`yearMonth`, one-based `ordinal` or its `parity`). These rules generate
values, not tags.
The limit is one million calendar cells per fixture.

For these calendars `DATEADD` and `SAMEPERIODLASTYEAR` can run inside
`CALCULATE` in a simple `ROW` comparison with a generated contiguous date
filter or no filter. Scalar wrappers such as `IF` and `DIVIDE` preserve
that selection. Other nested `DATEADD` selections need Power BI;
direct `EVALUATE DATEADD(...)` is still supported. Its intervals and those of `DATESINPERIOD`
are `DAY`, `MONTH`, `QUARTER` or `YEAR`. Start `DATESINPERIOD` at a stored
date (for example `dt"2024-02-29"`) or `MAX` of the same column. These
checks don't certify generated recipes or Direct Lake.
See [the Import comparisons](../../docs/adr/0012-local-fixture-answers.md).

`TOPNSKIP` can page stored Import rows with a single sort column. Direct
Lake, unsupported table expressions and count or skip arguments that read
an outer row stay `notRun`. Metadata, identity, clock and random functions
still require Power BI. Constant `DATE` offsets, including folded
`DATE` + `TIME`, use Power BI's 300 ticks
per second. The runner refuses arithmetic involving `MIN` and a physical
date column in either mode: a fractional offset can survive locally even
when Power BI rounds it. It also refuses currency results returned as
doubles that cannot safely represent the signed ten-thousandths and DuckDB
`VARIANT` columns. Fixed-decimal division now runs in ten-thousandths,
including in selected `IF` and `SWITCH` branches. Quotients that still
require a lossy intermediate and selected out-of-range floating-point
`DIVIDE` alternatives stay `notRun`; unused alternatives can run.
Checks can also reject unused definitions and cannot catch every implicit
conversion, overflow, collation difference or rounding inside an expression.
Only literal `ERROR` messages can satisfy a local error expectation.

Numeric output uses the Power BI type in the expectation, not DuckDB's
physical type. For example, `2.0` can satisfy an integer expectation but
`2.5` cannot. An unsafe conversion, including a double outside the exact
integer range, refuses before tolerances apply. Currency uses signed
ten-thousandths. A blank stays blank, distinct from an empty string.
When no output type is specified, the reported type describes the local
result, not a guarantee about Power BI metadata.

### If the fixture helper stops responding

The CLI waits up to 10 minutes without a reply or phase timing from the
helper (30 minutes for kept-model operations). Phase timings restart that
clock, up to three times the original limit per reply. Time spent running
queries does not count against the next reply. Writing a request and exiting
after a reply each have a 30-second limit.

Interrupting the CLI during setup closes the helper's input to cancel
provisioning, then waits for cleanup even if only the CLI got the signal.
On a timeout the CLI closes the helper's input and allows up to five more
minutes for cleanup before stopping the helper. A missing final reply or
an unsuccessful exit is not confirmation of cleanup. If a temporary model
may remain, run the `daxwright cleanup --fixture <run-id>` command from the
error on the same account. For [kept models](#reuse-and-removal), check
`fixture list` and use `fixture remove` instead.

### Local fixtures

Use an interactive Windows session with Power BI Desktop, PBIP support,
Desktop Bridge and at least 6 GiB free physical memory before launch.
Publish the helper with the .NET 8 SDK or newer and keep its output together:

```powershell
dotnet publish helper -c Release -o target/fixture-helper
$env:DAXWRIGHT_HELPER = (Resolve-Path target/fixture-helper/Daxwright.Helper.dll).Path
daxwright test tests/cases.json --model definition --fixtures tests/data.json --target local --case total --case byQty
```

The helper finds the standard Program Files or Microsoft Store install.
For another installation set `DAXWRIGHT_DESKTOP` to the absolute path of
`PBIDesktop.exe`. No Azure sign-in, open project or port is needed.
`localPort` and `--desktop` addresses are only for selected dev cases.

One local fixture runs at a time per account. Desktop opens a new, cache-free
PBIP under `~/.daxwright/desktop` with an empty enhanced PBIR report and
the disconnected TMDL. No refresh or processing command is sent. Don't edit
or save this window. A refresh banner is not evidence of failure or success:
the helper checks the generation and calculated objects, then Rust reads
back the typed inputs and calculations before testing, just as on hosted.
Use small fixtures for correctness, not performance.

By default the helper requests a normal close, waits for exit and removes
the project. For a faster edit loop, use `--config` with
`{"target":"local","reuseDesktop":true}`. This leaves the window, memory
and generated files in place between invocations. The next run replaces
the entire generated definition, matches the live compatibility level on
that copy and asks Bridge to reload. Run `daxwright cleanup --fixture <run-id>`
with the ID printed on stderr when finished or after a killed helper.
Clean up a retained fixture before switching back to one-shot runs.

The locked intent and `.desktop` record under `~/.daxwright/models` identify
the process and start time, project, loopback port, catalog and independent
owner marker. Before reload or close the helper checks these against Bridge,
TOM and the generated files. It refuses dirty or changed projects and never
answers a save prompt or kills Desktop. On exit 2, inspect the private JSON
reason. If Bridge is unavailable, resolve any startup dialogs or close only
the generated window yourself, then retry cleanup. If the saved files changed,
preserve the edits and investigate rather than deleting the directory.

Run `uv run --no-project python crates/dax-test/tests/hosted.py --local`
with the CLI on `PATH` and the helper configured for the same synthetic
controls as hosted, plus changed rows on reuse and killed-helper recovery.
On Desktop 2.161.602.0 cold opens took 15–31 s and reloads took 1.4–4.6 s.
Changing the second product to red changed the red order count from one to
two in the same window. These are setup timings, not model benchmarks.

### Hosted fixtures

Supply a complete TOM-readable `definition` folder, including `database.tmdl`,
and a config such as `{"target":"hosted","workspace":"powerbi://api.powerbi.com/v1.0/myorg/Example"}`.
Use the unique, exact workspace name. Only selected dev cases need `model`.
Use a dedicated trusted workspace: **this writes a temporary model** and
other workspace users may see the synthetic rows and model logic.

From the repo root with the .NET 8 SDK or newer, publish the optional helper
and keep its output together. It restores Microsoft.AnalysisServices from
NuGet. Run with a compatible .NET runtime (8 or newer), Azure CLI signed in
with `az login`, and the Rust CLI. No Desktop, Tabular Editor, gateway,
lakehouse or source credentials. On Linux/macOS set `DAXWRIGHT_HELPER` to
the absolute DLL path with `export` instead of `$env:`.

```powershell
dotnet publish helper -c Release -o target/fixture-helper
$env:DAXWRIGHT_HELPER = (Resolve-Path target/fixture-helper/Daxwright.Helper.dll).Path
daxwright test tests/cases.json --model definition --fixtures tests/data.json --config tests/targets.json --target hosted --case total --case byQty
```

Use an XMLA **Read Write** capacity with tenant XMLA access enabled,
workspace discovery and create/process/read/delete permissions. For a
[user](https://learn.microsoft.com/fabric/enterprise/powerbi/service-premium-connect-tools)
start with Contributor, workspace read and dataset read/write access
(`Workspace.Read.All`, `Dataset.ReadWrite.All` for delegated REST).
Build alone is insufficient. Memberships are removed, not role filters:
use a user Admin for `--role` with unassigned roles. For
[service principals](https://learn.microsoft.com/fabric/enterprise/powerbi/service-premium-service-principal)
enable Fabric API access for the identity and grant Member or Admin on a
dedicated capacity workspace. Don't use app-only identities for impersonation.
The live checks used a user Admin, not an app or a least-privilege account.

One model serves all selected fixtures. TOM replaces physical partitions,
source expressions, data sources and refresh policies with constant DAX
calculated tables. Existing calculations, relationships and roles stay.
Unrecognized source shapes are refused. XMLA `create` (never replace) and
model-wide `calculate` precede an owner readback of typed rows including
duplicates, empty inputs and blanks. The runner also checks calculated object
states and reads derived columns and tables before assertions. Verification
consumes query and row budgets, but owner rows never appear in case replays.
The runner checks the model schema across the switch from owner readback
to the case session and again before publishing results.
Use `--model definition --edits candidate` to compare complete folders
and inject supported changes with `DEFINE MEASURE` rather than deploying
the candidate. A case can also supply query-local definitions directly.
Use small inputs for correctness only: these tables don't reproduce
ingestion, compression, folding or Direct Lake performance.

The helper prints the run ID and phase timings to stderr. It locks a private
intent in `~/.daxwright/models` before creating anything. Keep that directory
on persistent storage for a CI runner; never upload it as a public artifact.
On success, failure, interrupt or timeout it checks the workspace, exact
service ID and independent owner annotation, deletes by ID and confirms
absence. Cleanup can outlast the test deadline. If killed or cleanup is
unconfirmed, use the run ID (the `.json` stem) on the same account:

```powershell
daxwright cleanup --fixture <run-id>
```

Recovery takes the same lock. `engine.cleanup.models.confirmedAbsent`
lists the recovered run ID, not a service ID. If interrupted before ID capture, it reconciles
the exact random name with the marker and service ID. An unknown outcome or
identity mismatch keeps the record and exits 2. Investigate rather than
pruning by name. No token or fixture data is in the ledger.

Run `cargo test -p daxwright-test --lib suite::helper` and
`dotnet run --project helper/tests -c Release` offline. The Rust tests
script helper replies and run a local stand-in that stalls during input,
setup, cleanup or exit. If both the work and cleanup fail, the work error
comes first, followed by the cleanup error and any recovery instructions.
Only the live exercise checks removal after interrupting the helper.

With a dedicated workspace and the helper configured,
`uv run --no-project python crates/dax-test/tests/hosted.py --workspace <XMLA-URL>`
runs the opt-in service controls. Correct and Direct Lake shaped inputs
returned one red and two total orders. An inactive relationship gave two
red; counting lines instead of distinct orders gave three total. The
memberless role saw one order. The same readback checked empty and all-blank
columns, Int64 limits, currency in ten-thousandths (including
`9007199254740991234`), floats, timestamps, Booleans and blank versus empty
text. This engine rejected positive currency `9223372036854775807` at
materialization, despite successful Calculate; `9223372036854775806` and
`-9223372036854775807` loaded exactly. Never round an unsupported value.

### Kept Import fixtures

Use the [hosted helper, sign-in and permissions](#hosted-fixtures) above.
`fixture deploy` creates **only** a synthetic model in a dedicated service
workspace. It never reads a model folder or accepts a source, M expression,
connection or credentials. Only deploy trusted recipes: measures contain DAX,
and other workspace users can see the rows, model and measures.

The [sales recipe](examples/sales.json) imports ten million sales and a
thousand stores. From the repo root:

```powershell
$workspace = 'powerbi://api.powerbi.com/v1.0/myorg/Example'
$recipe = 'crates/dax-test/examples/sales.json'
$cases = 'crates/dax-test/examples/sales-tests.json'
daxwright test $cases --model $recipe --check
$deployment = daxwright fixture deploy $recipe --workspace $workspace | ConvertFrom-Json
if ($LASTEXITCODE) { throw $deployment.reason }
daxwright fixture list --workspace $workspace
$target = @('--service', $workspace, $deployment.engine.fixtures[0].model)
daxwright run @target --query 'EVALUATE ROW("rows", COUNTROWS(Sales), "returns", MIN(Sales[Units]))'
daxwright test $cases --model $recipe @target
daxwright equiv @target '[Slow Units]' '[Fast Units]' --tolerance 0 --timeout-ms 120000
daxwright profile @target --query 'EVALUATE ROW("value", [__equiv])' --equiv '[Slow Units]' '[Fast Units]' --runs 5
```

`test --model recipe.json` uses the helper to bind **dev model** cases
offline, without deploying or checking freshness. Supply the deployed
target explicitly. Don't use `--fixtures` or `--edits` with a recipe.
The slow measure rounds every price to cents before testing the threshold.
The fast measure filters the exact currency range with `KEEPFILTERS`, so
existing price filters still apply. Equivalence covers only tested contexts.
For cold timings append `--clear-cache` to `profile` **only on an isolated
model**: it clears cached results for all users of that model.

#### Shape recipes

[`fixture generate`](../../docs/commands.md#make-a-shape-recipe) produces
`shape: 1` recipes for the kept Import helper, not DuckDB. `--scale` defaults
to 1 (at most six decimal places, greater than zero through 1). Rows and
distinct unmatched keys round up. Other distinct counts stay as high as
the remaining rows and matching keys allow. The default seed is 1.

Supply 1–32 nonempty tables, each with 1–100,000,000 rows and 1–64 columns.
`distinct` is a positive count up to `rows`. No auxiliary `RowId` is added.
The generator uses consecutive integers starting at 1, text labels `V1` and
up, `double` eighths, `currency` ten-thousandths or `boolean` (at most
two values). `dateTime` uses consecutive days from 2000-01-01. If a range
including unmatched keys would exceed 9999-12-31, that column and all
columns linked to it use consecutive seconds instead. No blanks or measures.

For correlation give columns with the same distinct count the same `stream`
(1–64) and `hotEvery`. They'll visit corresponding values together. Different
streams aren't independent random draws. `hotEvery: null` cycles through
a permutation; a positive interval selects the first value every Nth row
**after** the first complete cycle, so no values disappear.

Use many-to-one, same-type, full-value relationships. `active` and
`bothDirections` control filtering. The target key must be unique. To
generate `unmatchedKeys`, the helper shifts the foreign range so that many
distinct values fall beyond the target. Shared columns need compatible
ranges. Refresh checks every row count, distinct count and unmatched key
count, not frequencies or timings.

#### Recipe format

```json
{
  "name": "tiny", "seed": 7,
  "tables": [
    {"name": "Shop", "rows": 3, "columns": []},
    {"name": "Orders", "rows": 10000, "columns": [
      {"name": "ShopId", "type": "integer", "min": "1", "count": 3, "hotEvery": 5},
      {"name": "Amount", "type": "currency", "min": "10000", "count": 200,
       "blankEvery": 31, "set": [{"row": 51, "value": "-1234"}]}
    ], "measures": [{"name": "Total", "expression": "SUM(Orders[Amount])"}]}
  ],
  "relationships": [{"fromTable": "Orders", "fromColumn": "ShopId", "toTable": "Shop"}]
}
```

Use a stable lowercase key (1–48 letters, digits, `_` or `-`, starting with
a letter), an unsigned 32-bit seed, 1–32 tables, 1–100,000,000 rows per
table and up to 64 generated columns per table. Use letters, digits, spaces
and underscores in model identifiers; start with a letter or underscore.
Each table gets a one-based integer `RowId`. Relationships go from an
integer column to that key on the one side. Choose compatible ranges.

`min` is a string. `count` is the number of consecutive values starting
there (1–100,000,000). For `integer` and `currency` supply signed whole
numbers within ±10¹², in **ten-thousandths** for currency. `dateTime`
uses calendar dates (`yyyy-MM-dd`, 1900–9999) at midnight. For `string`
use `values` instead of `min` and `count`: nonempty Unicode strings without
control characters. Avoid labels that differ only in case under model
collation. A given column cycles through the range in a fixed permutation
based on its position and the seed, not independent random draws. Repeated
values in a list give weights. `hotEvery` picks the first value every Nth
row, then `blankEvery` sets every Nth row to blank. `set` overrides both
at specific row IDs, with a typed string or JSON `null` for blank.

The helper targets compatibility level 1702 so `equiv` can read selection
expressions, calendars and functions. It generates only M Import partitions and runs a full refresh
(15-minute command timeout). No gateway or external storage. Before
marking the model ready, it checks the definition and object states; the
CLI checks ownership, row and distinct key counts, key sums, complete
range aggregates, samples and every planted value. Limit checks to 512
values per table. This is not a full row comparison. The service's TOM
`estimatedBytes` is an estimate, not an on-disk file size.

#### Reuse and removal

Read `engine.fixtures` for the key, generated model name, state, fingerprint
and size. A repeated deploy reads metadata only (`current`). A changed
seed, shape, model definition or generator version is **stale** (exit 2).
The service annotation is sufficient to check freshness without a local
cache. Changing `name` creates a different fixture. Listing shows marked
models, including `incomplete` imports, not a grant of deletion rights.

```powershell
# Only when replacing a stale model. Deletes first; no rollback.
daxwright fixture deploy $recipe --workspace $workspace --rebuild
# When finished, or to recover an interrupted deployment:
daxwright fixture remove sales-lab --workspace $workspace
```

Rebuilding changes both the generated model name and service ID, and can
break reports tied to the old model. Read the new name from the deployment.
Keep `~/.daxwright/kept` private and persistent. Removal requires the
local exclusive lock and verifies workspace, generated name, service ID,
kept key and independent owner annotation before deleting by ID and
confirming absence. Missing ownership or ambiguous identity stops the
operation; never prune by prefix. After interruption before ID capture,
`remove` can reconcile the exact name and owner. `cleanup --fixture`
uses a separate ledger and cannot remove a kept model.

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
The default timeout is 120000 ms for fixtures and the DuckDB target.

## Compare two versions of a measure

`equiv` asks the engine for each version separately. It never puts two
measures in the same row to save a request. A blank on one side cannot
keep a row alive on the other. Use full metadata access.

The same rules apply to Import, Direct Lake, DirectQuery, Dual and composite
models. Keep data stable throughout the comparison, including writes to
external sources: an XMLA session is **not** a snapshot, and source changes
may not update any visible version. `equiv` checks model, partition and measure metadata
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
   The total is relative to those filters. The first generated pair counts
   distinct nonblanks in that total, without another query or extra rows.
   `engine.comparison.skipped` reports values sampled and omitted per side,
   not the number of matching keys. If that pair fails, only the three-value
   limit is known. Counts are not comparison keys.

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

With `--edits`, filters and the part of a custom query outside `[__equiv]`
must not depend on edited definitions, even through another measure or
function. Otherwise the two sides could select different rows.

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

Offline: `cargo test --locked -p daxwright-test`. For the opt-in CLI test, use
Windows with Desktop PBIP support. From the repo root:

```powershell
cargo build --locked -p daxwright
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

[`run` and `equiv` over MCP](../../docs/commands.md#register-the-mcp-server) use
the same operations and `CommandResult`. Pass `target` on each call and
use `edits: true` instead of a path for the server's startup folder.
