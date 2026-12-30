# Live models and DAX execution

`Target::Desktop(port).load()` and `Target::Service { workspace, model }.load()`
open and close one session. `dax_live::load(&mut connection)` borrows an
existing `xmla_rs::Connection` with a single visible catalog. It reads metadata only. The convenience
connections use a 30-second engine timeout per request, no retries and, on
the service, Azure CLI tokens kept in memory. Each token renewal on a
standalone `Target::connect()` gets a fresh 30-second sign-in window.
`Runner` renewals still share the invocation deadline. On session loss discard the
connection and reload from the beginning. Never combine two sessions' IDs.

Desktop and the service request compressed binary XML (`SxXpress`) for metadata and
queries. It speeds up large reads, not necessarily small queries. If
`DAXWRIGHT_NO_BINARY_XML` is present (e.g. `DAXWRIGHT_NO_BINARY_XML=1`), new
connections request compressed text XML (`Xpress`) instead. No request is
replayed to switch formats. Binary can preserve a double's `-0`
where text returns `0`; they compare equal in row keys and values.
For XMLA `xsd:float`, text now rounds to single precision before widening
to a double, just like binary XML. For example, `0.1` becomes
`0.10000000149011612`. This does not change `xsd:double` values.

The MCP server keeps up to eight idle service connections. Checkout is
exclusive and requires less than a minute idle and the same Azure CLI token,
workspace URL, model and timeout. Desktop, requests over two minutes and
role or user overrides always get dedicated connections. After cancellation,
row truncation or a connection failure the session is discarded, not retried.
New connections use the time left after queuing and sign-in. A connection
can be pooled only if its effective whole-second timeout matches the requested
timeout. Closing an evicted or idle session is best effort in MCP and does
not change another call's outcome.

Eligible calls share one Azure CLI token acquisition. Each waiter can cancel
or time out independently. If the caller running `az` stops, Daxwright
terminates its process group (a Windows job on Windows) and another caller
can refresh. Reuse lasts less than
a minute and requires over two minutes until `expires_on`. Each call checks
the CLI account selection (`azureProfile.json` path, modification time and
contents). A changed or unreadable profile or missing expiry means asking
`az` again. Calls without a readable profile or with a known missing expiry
can sign in independently rather than queue for an unusable refresh.
Only sessions opened under the current cached login are
eligible, even if a new login returns the same token. Daxwright does not
read the CLI credential store.

[`profile`](../dax-profile/) checks out a separate kind of service session
over MCP. The application name is unique to that connection because
`ExecutionMetrics` has no session ID. Only a complete, successful series
with the trace deleted can return its connection to the pool. `cleanup`
always opens its own session.
Non-impersonated service opens clone the same `ConnectOptions` in this
process. For one minute the driver can reuse route information and the
HTTPS pool for the same token, workspace, model and network timeout,
independently of XMLA session reuse. The last resolution, including tokens, stays in memory
until replaced or the process exits. View As uses fresh options.

## What is read

The [projection](src/rows.rs) selects fields from 19 typed TMSCHEMA readers
in `xmla-rs` v0.10.0 on `main` (v0.8.0 in Daxwright 0.2.0). `TMSCHEMA_DATA_COVERAGE_DEFINITIONS` has no typed reader:
Discover reads ID, PartitionID and Expression only when referenced. Object IDs
join the rowsets across the full unsigned 64-bit range, not names or row
positions. The binding cache is in memory only. Test snapshots store query
results, not XMLA object IDs. Numeric enum decoding shares
the TOM values used by `dax-model`. Levels and calculation items use ordinals.
Item ordinals may have gaps; unspecified ordinals (-1) retain their relative
row order. Blank optional KPI bodies and permission filters mean no expression.

The boundary is the [binding model](../dax-model/src/lib.rs), not a backup:

- Hidden and private tables, hidden columns, hierarchies, functions, roles,
  filters and metadata permissions are included. Roles are not membership or
  evidence of the current user's rights. Membership and data sources are
  never requested.
- Calendars have names, not column groups or time units. Perspectives,
  translations, culture objects, refresh policies, annotations, variations,
  aggregation/grouping metadata and shared M expressions have no corresponding
  binding objects. The model culture itself is included.
- Partitions retain DAX or M bodies and coverage, not SQL, entity connection
  information or refresh ranges. KPI target, status and trend expressions
  are included, not graphics. There are no file locations.

Missing required values, broken links, unknown enum values, unexpected permissions errors
and other failed reads refuse the load. A versioned rowset explicitly reported
unavailable by the engine is listed in `LiveModel.unavailable`; references into
it still fail. Two exceptions apply only to the compatibility/edition error:
[calendars](https://learn.microsoft.com/en-us/dotnet/api/microsoft.analysisservices.tabular.calendar?view=analysisservices-dotnet)
below 1701 and [functions](https://learn.microsoft.com/en-us/dotnet/api/microsoft.analysisservices.tabular.function?view=analysisservices-dotnet)
below 1702 cannot exist. `DBSCHEMA_CATALOGS` must identify one stable catalog
and compatibility level before and after the operation. Service targets restrict
the request to the named model; Desktop must expose just one catalog.
The CLI reports this even if another diagnostic already refused the check.
Separate requests are not a transaction; compare a stable model.

## Read and Build

[Read and Build](https://learn.microsoft.com/en-us/power-bi/connect-data/service-datasets-permissions)
include XMLA query access. They need not expose definitions. If opening a
model fails with `0xC114004C`, check the model name, workspace, and your
Read and Build permissions. The engine doesn't distinguish a missing
model from missing access.

On a synthetic service model we connected as a workspace admin **restricted to a read role
for every request**, including metadata. Unlike the CLI's `--role`, this
tested what the engine let a reader discover. It did **not** test sign-in,
workspace discovery or trace rights for a separate account with only Read
and Build.

| Read under the role | Observed |
|---|---|
| `DBSCHEMA_CATALOGS`, `MDSCHEMA_CUBES` | Catalog, compatibility level and schema timestamp available. |
| `TMSCHEMA_MODEL` and the other tested `TMSCHEMA_*` rowsets | Administrator required (`0xC1180076`). |
| `INFO.VIEW.TABLES`, `COLUMNS`, `MEASURES`, `RELATIONSHIPS` | Visible names, calculation group precedence and relationship endpoints available. Object security hid a column and its dependent measure. Ordinary hidden columns were still listed. |
| `INFO.VIEW.MEASURES`, `MDSCHEMA_MEASURES` | No readable measure expressions, even for measures that ran. |
| `INFO.MODEL`, `INFO.MEASURES`, `INFO.USERDEFINEDFUNCTIONS`, `INFO.CALENDARS`, `INFO.CALCULATIONGROUPS`, `INFO.CALCULATIONITEMS`, `INFO.ROLES` | Denied. `INFO.FUNCTIONS` listed built-ins, not the deployed function we could call. |

Only the administrator-required error on `TMSCHEMA_MODEL` switches the
loader to [visible names](src/visible.rs). One XMLA DAX request projects
tables, group precedence, columns with visible types, and measure names. No definitions are inferred
from missing rows or blank fields. `LiveModel::visible_only()` distinguishes
this projection from a full load. Don't use it to infer dependencies,
relationships, security rules, calendars, functions or calculation items.
The restricted projection isn't cached. Full loads add no metadata requests.

The restricted path checks the base cube's `MDSCHEMA_CUBES.LAST_SCHEMA_UPDATE`
around model-dependent work. Perspective rows name a `BASE_CUBE_NAME` and
do not count as additional cubes. A full data refresh left it unchanged; editing and
then restoring a measure changed it twice. A missing, ambiguous or changed
stamp refuses the result. This is a drift check, not a transaction.

### Saved schema evidence

[`schema`](../../docs/commands.md#check-app-queries-without-signing-in)
uses that same timestamp and catalog guard even for a writer. It requests
only the fields in the shared format, including key, hidden and sort
metadata, the calculation-group flag and relationship endpoints, cardinalities,
direction and active state. It excludes system row-number columns.
`DBSCHEMA_CATALOGS` under the read role did not report collation, so
the caller must confirm case sensitivity.

On a disposable two-table service model, the `reader_schema` live test
ran all requests as an admin restricted to `Reader`. Object security hid
`Dispatch[Fee]` and its measure. After a JSON round trip, the reader's
live and saved checks gave identical diagnostics for a visible column,
a measure, a misspelling and a model function. This is not a test of a
separate Build-only login.

The [app schema](../../fixtures/app/schema.json) came from the unrestricted
projection of the same synthetic model. Passing those four projections to
[`dax-interact schema import` at bf51c45](https://github.com/savoy9/dax-interact/tree/bf51c4589d046e4b22a952eab0ec92b4cee17ef8)
produced identical bytes. Its `check --strict` accepted `by-part.dax`
with Daxwright's output; `schema diff` found no changes. Daxwright checked
the import against the same queries as a full live load:

| Input | Full live check | Saved schema |
|---|---|---|
| `queries/by-part.dax` and `top.dax` with integer `n` | No findings | No findings; degraded because definitions are absent |
| `typo.dax` | Error with a spelling suggestion | Same `unknown-member` span, warning without a fix because the reader may not see the column |
| `EVALUATE { Lab.Twice(2) }` | Deployed function bound | `unknown-function` warning; the format has no functions |
| `EVALUATE [Total Units]` | `evaluate-table` error | Same error: a known measure is scalar even without its expression |

These are the default checks. The [strict CI gate](../../docs/commands.md#check-app-queries-without-signing-in)
passes the valid queries and reports the function as not checked. The
missing column fails the gate without claiming the live column is absent.

## Query identity

By default, the signed-in caller runs every request on one connection.
`Target::view_as` accepts the same role names and optional user as the CLI's
repeatable `--role <name>` and single `--as-user <UPN>`. With either option:

- The driver verifies the user and exact requested role set when opening the
  query session. Match spelling and case. If the engine silently drops an
  unknown role or cannot confirm the role set unambiguously, the whole
  connection fails. Session loss ends the invocation;
  start again to verify a fresh session. Never retry as the caller.
- One verified session runs all DAX, including `DEFINE` overrides, sampling
  and replays. Both Desktop and the service accepted `DEFINE MEASURE` under
  read roles in synthetic tests. This changes neither the model nor its roles.
- When needed, a separate connection as the caller reads the catalog,
  binding metadata and snapshots. A read role may be denied those rowsets.
  This tests query results, **not** which definitions a viewer can discover.
  Object-level security may hide an object that bound successfully. Engine
  errors then refuse the invocation, never yielding a comparison or partial
  values. Diagnostics retain available codes and locations, not engine text.
- `engine.identity` records only verified overrides, even on a later refusal.
  `roles` is empty for a user alone; no `user` means no user override.
  The field is absent by default or if verification failed. Keep names, rows
  and replay text out of logs.

Desktop simulates `USERPRINCIPALNAME()` but not membership. A user alone
exposed every row, so Desktop requires an explicit role with `--as-user`.
Fictitious names work for testing dynamic filters.

On the service, `--as-user` requires a workspace admin and a real UPN.
A fictitious UPN failed (`0xC114004C`). The signed-in admin's own UPN alone
kept full access; combining it with an unassigned role failed (`0xC1180096`).
Another real user, a successful service user-plus-role combination and a
non-admin caller remain unverified. [Desktop fixture instructions](../dax-test/README.md#reproduce-on-desktop)
cover the four commands and refusal cases.

## Equality test

The [test](src/tests.rs) compares the existing [TOM facts](../dax-model/src/facts.rs)
without digesting text. It reports differing objects and fields, not their
values. It compares the binding model, not every engine property. Normalizations:

1. Source paths, offsets and indentation maps are file-only. Compare expression
   text, converting CRLF to LF as the TMDL reader does. No DAX reformatting,
   case folding or whitespace trimming.
2. Match named objects by exact spelling, including their parent. XMLA has no
   TMDL `ref` order. Hierarchy levels and calculation items **remain ordered**.
3. Drop only type 3 internal row-number columns and type 7 calculation-group
   partitions. They are engine machinery; the group itself lives on the table.
4. Resolve null/zero optional IDs as absent. Resolve explicit column names and
   types before inferred ones; Automatic and Unknown have no concrete type.
   Only for a measure or calculated column with a body and **no TMDL type**,
   exclude the engine-inferred result type. Explicit types must match.
5. The TOM facts encode absent and empty optional text alike because TOM can
   omit empty strings, and encode default flags and enum values by absence
   on both sides. Non-default settings, permissions and relationship endpoints
   still compare. A missing required expression fails before comparison.

**Fixture (offline):** `cargo test --locked -p dax-live` replays
`tests/rows.json`, projected from a disposable, synthetic DispatchLab Desktop
model at level 1702. It includes populated function, calendar, hierarchy,
relationship, role, KPI, detail rows, dynamic format and calculation group rows.
Only fields used for assembly are recorded, not connection details, timestamps,
lineage or data. `tests/fixture` overlays the benchmark's database and Dispatch
table. To reproduce, copy the three `DispatchLab*` entries from
`benchmarks/agent-eval` outside git, overlay the contents of `tests/fixture`
on the copy's `DispatchLab.SemanticModel/definition`, then open that PBIP
in a new Desktop instance. Set `DAX_RECORD_PORT` to **that instance only**
and `DAX_RECORD_PATH` to a new absolute file outside git. Run:

```sh
cargo test --locked -p dax-live --features live-tests record_desktop -- --ignored
```

The recorder also checks the calendar column group and reference readers,
and requires a match before writing. Review the file before replacing the
recording. Never record a real model.

**Live (opt-in):** set `DAX_TMDL` to the matching definition folder and
either `DAX_PORT` for Desktop or `DAX_WORKSPACE` (full XMLA URL) and `DAX_MODEL`
for an approved dev model. Keep real definitions and failure output private.

```sh
cargo test --locked -p dax-live --features live-tests compare_engine -- --ignored --nocapture
```

CI does not enable `live-tests`, even when running ignored public-model tests.

## Previewing edits

`run` without `--edits` needs no metadata reads. With `--edits`, use a
stable model, full metadata permissions and its complete TMDL definition.
All detected measure and function changes are intentional, even unrelated
ones. This is **not** a deployment diff.

The query uses the deployed data and identity. It never applies or compares
data sources, credentials, shared M expressions and parameters, physical
source column mappings, storage defaults, refresh policies or role membership.
Source partitions can differ in name, count, kind, mode, coverage and source
text without a warning. For example, a single Import partition can correspond
to service-generated refresh ranges or a Direct Lake entity. Calculated tables
must still match, including their DAX and output column mappings. Unknown
partition kinds fail the load. Annotations, translations, lineage and
perspectives are not previewed.

Edit requests supplement the binding projection above. For the Rust API,
use `Runner::with_model` with `edits` set to `true` and call `Edits::between`
inside it. A pooled service session reuses edit metadata only when its
catalog and snapshot still match.

- `Edits::between` accepts new measures on existing tables, new functions
  and changed bodies. It binds the edited model, follows reverse measure
  **and** function edges until no new callers remain, and includes those
  bodies. Defining only the leaf leaves deployed callers using the old leaf.
- Deploy first for deletions, renames, moves, explicit type, visibility or
  format changes, calculated columns or tables, relationships, calculation
  groups, role filters, permissions or other structural drift. A new definition can't
  set a type, format or hidden flag. Affected measures with dynamic formats,
  detail rows or KPIs, and callers like calculation items, sets and role filters,
  cannot be reproduced by `DEFINE`. Description and display-folder drift
  uses live presentation metadata and reports `degraded`.
- Refuse incomplete metadata, syntax recovery and unresolved or ambiguous
  names: a missing edge could silently return a deployed value. Compare model
  collation, default measure, auto-exists, value-filter and selection behavior;
  calculated sets and column expression context; date variations and their
  targets; group-by columns, `alternateOf`, calendar groups and relationship
  `relyOnReferentialIntegrity`. An omitted `isNullable` means true and an
  omitted `isUnique` means false. Missing versioned fields use defaults only
  below their compatibility level. An unreadable setting or a difference
  that `DEFINE` can't override stops the preview.
- `Query::prepare` preserves the user's `DEFINE`, adding definitions before
  theirs. With injected bodies it refuses shadowing model names or adding
  query tables or columns. Functions use bare, optionally dotted identifiers.
  Diagnostics map inclusive engine locations to half-open input bytes,
  including indented TMDL bodies. A `dax` span of `0..0` means no original
  range was available.

`Runner` shares a budget across prepared queries. `with_model` brackets
discovery and execution on the same session. It returns the result only
after verifying the catalog and comparing model, partition and measure
metadata (or the [reader's schema timestamp](#read-and-build)).
This covers probes (including listing), explanations, findings,
comparisons, tests that load a live model, and edited runs and profiles.
Live `check` uses `Runner::load` in both the CLI and MCP. It checks the
same fields with [one deadline](../../docs/commands.md#check-dax) across
all metadata requests. A detected change prevents an
answer; missing version fields and changes to partition refresh times or
bookmarks alone do not. This is not isolation from changes to the data.
Debugging also checks the original visual results on each replay.

On pooled MCP sessions, `with_model` reuses binding metadata only
when the catalog and fresh snapshot match exactly, including a present
model version. It never caches values. Between explanation or finding
replays the versioned path checks the entire model row, then checks the
full snapshot again before publishing. Without a version it reloads the
model and checks full snapshots after each replay. The last such check
also covers publication if no further query ran. All reads use the same
deadline and the [query identity](#query-identity) rules above.
[`equiv`](../dax-test/README.md) uses `Edits::measures` to enumerate the
affected measures and `execute_side` to keep query-local rejections as
replays with no result sets. `run` still discards all results on error.
A query is one DAX Execute
with 1–16 `EVALUATE` statements. `run` allows one Execute; Discover calls
consume time, not DAX queries or result rows. Time starts before preparation
and connection, after reading local input. On deadline, stop issuing work
and request cancellation. Connection, cancellation and cleanup can take
longer than the budget; elapsed time includes them. Never retry on a lost
session or combine plans across sessions.

Rows stream in result order. `used.rows` counts rows accepted against the
cap, excluding one lookahead. If another row exists, mark `truncated`, ask
the engine to cancel and return only the prefix, including columns of any
started result. Later errors or sets beyond that prefix are unknown. This
is not a limit on engine computation or bytes per row. Unsupported types,
inexact currency conversions or errors before truncation discard all values.
Warnings and cleanup failures with usable results are `degraded`.

### Reproduce the dependent test

Outside git, make two copies of the three benchmark `DispatchLab*` entries.
In both, add these measures to `definition/tables/Dispatch.tmdl`:

```tmdl
	measure 'Run Base' = 4
	measure 'Run Mid' = [Run Base] + 1
	measure 'Run Final' = [Run Mid] * 3
	measure 'Run Via Function' = Lab.Adjust( [Run Final] )
```

Add `definition/functions.tmdl` in both:

```tmdl
function 'Lab.Twice' = (n : NUMERIC VAL) => n * 2
function 'Lab.Adjust' = (n : NUMERIC VAL) => Lab.Twice(n) + 1
```

Only in the second copy change `Run Base` to `9` and `n * 2` to `n * 4`.
Open the two PBIPs in separate fresh Desktop instances. Set `DAX_PORT` to
the original port, `DAX_DEPLOYED_PORT` to the second and `DAX_TMDL` to the
second definition folder. The test checks the original (15, 31), the preview
(30, 121), identical deployed results and the unchanged original.

```sh
cargo test --locked -p dax-live --features live-tests run_dependent -- --ignored
```

`run_service_literal` is a separate opt-in test for `DAX_WORKSPACE` and
`DAX_MODEL` on an approved capacity. It requests a single literal, no edits.
`a_changed_service_version_discards_the_binding_and_stops_replay` uses the
same settings with a versioned synthetic model. It changes only the cached
version and binding in memory, not the model on the service.

For the [command drift tests](../dax-cli/tests/drift.rs), use a versioned
synthetic service model with trace access, compatibility level 1702,
`en-US` culture and the test's `T` table with `Base = 4` deployed instead
of `9`. Set `DAX_WORKSPACE` and `DAX_MODEL` and run:

```text
cargo test --locked -p dax-cli --features live-tests --test drift -- --ignored --test-threads=1
```

These tests change a measure or a refresh bookmark in memory on the
closing read, leaving the model row and the deployed definitions alone.

Offline CI replays projected events for a literal-only Desktop query in
[run.rs](src/run.rs), plus the synthetic metadata recording above.
