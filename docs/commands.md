# CLI and MCP reference

[Install and try Daxwright](../README.md) first. Run `daxwright --help` for
all flags. These PowerShell examples use the synthetic DispatchLab model;
replace the sample port or workspace and model with your own target.

| Task | Command | MCP |
|---|---|---|
| [Check a model, expression or query](#check-dax) | `check` | Offline only |
| [Find definitions](#register-the-mcp-server) | None | `lookup` |
| [Evaluate DAX or preview edits](#run-dax) | `run` | Yes |
| [Test expected values or snapshots](#run-a-test-suite) | `test` | No |
| [Deploy, list or remove a kept Import model](../crates/dax-test/#kept-import-fixtures) | `fixture` | No |
| [Compare two versions](#compare-a-rewrite) | `equiv` | Yes |
| [Debug a visual cell](#explain-a-visual-cell) | `probe`, `explain`, `diverge`, `why_blank` | Yes |
| [Measure a query](#profile-a-query) | `profile` | Yes |
| Recover a [trace](../crates/dax-profile/#recovering-a-trace) or [fixture](../crates/dax-test/#fixtures-and-targets) | `cleanup` | No |

## Connect to Desktop

On Windows, enable Power BI Project (PBIP) support. Open a copy of
`benchmarks/agent-eval/DispatchLab.pbip` with its adjacent report and
model folders in a fresh Desktop instance. Refresh if the calculated
table hasn't loaded. Keep Desktop open while running the examples.

If this is the only local Analysis Services process, run
`Get-NetTCPConnection -State Listen -OwningProcess (Get-Process msmdsrv).Id`
in PowerShell. Use the `LocalPort` for that instance. With the Microsoft
Store edition, you can also [read the port file](../benchmarks/agent-eval/README.md#run-a-trial)
created when you opened the sample. Close the sample without saving.

## Check DAX

Point at the `definition` folder, not a whole repository. The command reads UTF-8 `.tmdl` files recursively, including hidden model objects, and refuses links within the folder.

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright check $model
daxwright check $model --expression 'SUM(Dispatch[Units])'
daxwright check $model --query 'EVALUATE { [Billed] }'
'Dispatch[Units] * Dispatch[Rate]' | daxwright check $model --expression -
```

With no flag, check the model's DAX bodies and measure dependencies. Either flag checks **only** that input against the loaded model. Use `-` to read UTF-8 from stdin. A standalone expression has no home table or current row; use `DEFINE MEASURE` or `DEFINE COLUMN` in a query to supply that context. No query runs. `dax-interact check` answers a different question: whether a query supports interactions.

Replace the folder with one live source. Use the local Desktop instance's port and your Windows sign-in, or a full XMLA workspace URL and model name with your existing `az login`. The service needs XMLA capacity and permission to read model definitions. `check` only reads metadata; it never executes the supplied DAX, changes or refreshes the model.

```powershell
daxwright check --desktop 12345 --expression 'SUM(Dispatch[Units])'
daxwright check --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' --query 'EVALUATE { [Billed] }'
```

Desktop and the service request compressed binary XML (`SxXpress`) for queries
and metadata. Set `$env:DAXWRIGHT_NO_BINARY_XML = '1'` before running a
command or starting the MCP server to use compressed text XML (`Xpress`).
Remove the variable to restore the default. A failed request is never
replayed automatically in the other format.

Live model spans identify the `object`, `property` and, where applicable, `table` in `source` (`kind: model`). Offsets are bytes within that DAX body, not a file. An unavailable versioned rowset is named in `reason` and makes an otherwise successful check `degraded`, except for calendars below level 1701 and functions below 1702. See [coverage and comparison](../crates/dax-live/README.md).

Stdout is one compact [CommandResult](../crates/dax-contract/daxwright.schema.json).

- `ok` (0): no proven errors, not a guarantee of engine acceptance.
- `degraded` (1): read the warnings. A parser limitation skips semantic checks for that body.
- `refused` (2): errors or an input problem. Read `reason` and `diagnostics`. A load error stops checking because declarations could be missing.

Branch on `code`, not message text. Spans are half-open UTF-8 byte ranges in the original file (including BOM and CRLF) or supplied DAX. Suggestions are hints, never automatic replacements. See [coverage and missed errors](../crates/dax-semantics/README.md#checking).

## Run DAX

Use the same live target as `check` and supply one query or scalar expression.
For a table expression use `--query 'EVALUATE ...'`. `-` reads UTF-8 stdin.

```powershell
daxwright run --desktop 12345 --expression '[Billed]'
daxwright run --desktop 12345 --edits $model --query 'EVALUATE { [Billed] }'
'EVALUATE Dispatch' | daxwright run --desktop 12345 --query - --max-rows 5
daxwright run --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' --expression '[Billed]' --timeout-ms 5000
```

`--edits` takes the **whole matching definition folder**, not a patch.
It applies all measure and function expression differences and their transitive
callers for this query only. It never writes or refreshes a model. Deploy
structural changes first. See [edit coverage and refusals](../crates/dax-live/README.md#previewing-edits).

Stdout contains **business data and replay DAX**. Don't log it. Read
`engine.queries[0].dax` and `resultSets` together. Each row is an array
of [typed values](adr/0006-shared-json-formats.md#cells-and-values)
in column order. `--expression` produces one `[value]` column.
Defaults: one request, 100 rows total (`--max-rows`), 30 seconds
(`--timeout-ms 30000`). `engine.budget` and `engine.used` report those
units. Check `truncated` even on `ok` (0). `degraded` (1) has values
and a reason. `refused` (2) has no values, even after a late engine error.

## Run a test suite

Use [typed cases](../crates/dax-test/#run-a-suite) to check a scalar, table,
result shape, expected error or [private snapshot](../crates/dax-test/#snapshots-and-reports).
With the example files in that guide, check the suite offline first:

```powershell
daxwright test tests/cases.json --model definition --fixtures tests/data.json --check --format summary
daxwright test tests/cases.json --model definition --desktop 12345 --case units --format summary
```

The second command queries a running dev model. Use `--edits` instead of
`--model` to test a candidate folder against it without deploying.

### Run a synthetic fixture

**Hosted fixtures write to the workspace.** Use a dedicated workspace.

`daxwright test tests/cases.json --model definition --fixtures tests/data.json --config tests/targets.json --target hosted --case total`
creates one disconnected model, verifies the loaded rows and calculations,
runs the selected fixture cases and deletes it. Only the workspace is needed,
not an existing model. See [hosted permissions and recovery](../crates/dax-test/#hosted-fixtures).
On Windows, switch to `--target local` for a [disposable Desktop project](../crates/dax-test/#local-fixtures).
No open model, port or workspace is needed. Both targets use the optional
.NET helper for fixture setup and cleanup. Add `--check` for an offline
check without the helper, sign-in or writes. Fixtures test answers, not performance.
For an interrupted run, use `daxwright cleanup --fixture <run-id>` from the same account.

For repeated performance measurements, use
`daxwright fixture deploy recipe.json --workspace <workspace URL>` instead.
This [kept Import model](../crates/dax-test/#kept-import-fixtures) stays
until `fixture remove`. Query the returned model name with `--service`.

## Test as a role or user

`run`, `test`, `equiv` and the debugger commands use your own access by default. To
test a different view, add `--role <name>` once per role, `--as-user <UPN>`
once, or both. Use exact role names, not a comma-separated list.

```powershell
daxwright run --desktop 12345 --role East --role West --expression '[Total Units]'
daxwright equiv --desktop 12345 '[Total Units]' 'SUM(Dispatch[Units])' --role Viewer --as-user West@example.invalid
```

Desktop requires a role with `--as-user` and accepts fictitious users.
The service requires a real user and workspace admin rights for `--as-user`.
The signed-in caller still needs access to any required metadata.
To reproduce a result, replay `engine.queries` **with** `engine.identity.roles`
and `engine.identity.user` when present. Keep the arguments and output private.
See [verification and limits](../crates/dax-live/README.md#query-identity).

## Explain a visual cell

Use `explain --desktop <port> --query <DAX|-> --cell <JSON>` for a whole
measure. Add `--node <JSON path>` to explain just that subtree. Follow
`engine.nodes` for each step's parent and either its replay column or the
reason it could not be evaluated. Check `truncated` for a budget stop.

Use `probe --desktop <port> --query <DAX|-> --cell <JSON> --node list` to find
the path to a scalar. For the service, replace `--desktop <port>` with
`--service <workspace URL> <model>`. Pass that JSON path to `--node` with the same query,
cell and optional `--edits` folder. The [example and refusal codes](../crates/dax-debug/)
show how to distinguish a blank from a padded cell or a skipped branch.
Never log the result, definitions or replay text.

Use [`diverge` and `why_blank`](../crates/dax-debug/#find-a-difference-or-a-blank)
for a short answer instead of a tree. Read `engine.finding` and `engine.nodes`.
A `gap` means the reported step is a checked observation, not a proven origin.

```powershell
daxwright diverge --desktop 12345 '[Total Units]+2' '[Total Units]+3' --column 'Dispatch[Depot]'
daxwright why_blank --desktop 12345 --query 'EVALUATE ROW("v",DIVIDE([Total Units],0))' --cell '{"resultSet":0,"column":"[v]","row":{}}'
```

## Compare a rewrite

Supply two scalar expressions (including measure references), or a deployed
measure and a matching edited TMDL folder. The second form also compares
affected callers, using query-scoped definitions only.

```powershell
daxwright equiv --desktop 12345 '[Total Units]' 'SUMX(Dispatch, Dispatch[Units])'
daxwright equiv --desktop 12345 '[Billed]' --edits $model --column 'Dispatch[Depot]' --column 'Dispatch[Sku]'
daxwright equiv --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' '[Billed]' '[New Bill]' --tolerance 0
```

Only `ok` (0) means **no difference found in the reported contexts**.
That is evidence, not proof. On `degraded` (1), inspect
`engine.comparison.verdict`: `different` reports a counterexample,
`inconclusive` means insufficient evidence, and a warning can qualify a
`noDifferenceFound` result. A refusal (2) has no values. Never log stdout:
it includes result rows, replay queries and possibly model definitions.
See [sampling, budgets and replay](../crates/dax-test/README.md).

## Profile a query

```powershell
$query = 'EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot], "units", [Total Units], "bill", [Billed])'
daxwright profile --desktop 12345 --query $query
daxwright profile --desktop 12345 --query $query --details --runs 1
daxwright profile --desktop 12345 --query $query --without bill
daxwright profile --desktop 12345 --query $query --compare $query --edits $model
daxwright cleanup --desktop 12345
```

Read `engine.profile.baseline.runs` and `median`. The default is five warm
runs after one discarded warm-up per version. **`--clear-cache` drops cached
results for everyone using the model** before each cold run. It does not
unload columns already in memory. Tracing may need more permissions than
querying and does not support View As. After a killed run, use `cleanup`
from the same local account and target. See [scan summaries, comparisons,
hint criteria and failed runs](../crates/dax-profile/). Only `cleanup` is CLI-only.

Use **`--details` or MCP `details: true`** to inspect a slow run.
`topScans[].query` shows xmSQL or DirectQuery source text when available.
Look for `callback`, `estimatedRows`, `estimatedBytes` and `queryTruncated`.
`plan.topOperators` ranks physical operators by record count. This is
**business data**: queries can contain filter values and model names.
Never log these replies. See [limits and estimates](../crates/dax-profile/#inspect-a-slow-scan).

Over MCP, call `profile` with `target` and `query`. To compare a deployed
measure with an edit in the startup folder, repeat the query as `compare`:

```json
{
  "target": {"desktop": 12345},
  "query": "EVALUATE ROW(\"bill\", [Billed])",
  "compare": "EVALUATE ROW(\"bill\", [Billed])",
  "edits": true
}
```

Read `engine.profile.savedMs` (positive means faster), `savingAboveNoise`
and each side's `median`, `rangeMs`, `slowestScan` and warnings. Timing
alone doesn't establish equivalence. Instead of `compare`, use `without`
to omit a projection or `equiv` to test a rewrite. See the [MCP arguments
and evidence rules](../crates/dax-profile/#profile-over-mcp).
**`clearCache: true` clears cached results for everyone using the model.**

## Register the MCP server

Use the same installation. `daxwright mcp [TMDL folder]` speaks MCP over
stdio (2025-11-25 or 2025-06-18). Let the agent launch it. For Copilot CLI,
save this as `daxwright.json`, replacing the example folder with the absolute
path to your model's `definition` folder:

```json
{
  "mcpServers": {
    "daxwright": {
      "type": "local",
      "command": "daxwright",
      "args": ["mcp", "C:\\Reports\\Example.SemanticModel\\definition"],
      "tools": ["check", "lookup", "run", "equiv", "probe", "explain", "diverge", "why_blank", "profile"]
    }
  }
}
```

Start `copilot --additional-mcp-config=@daxwright.json`. For another stdio
client, register the same command and arguments. Omit the folder for live-only
use. `check` and `lookup` always work offline with the startup folder, without
sign-in. They read it afresh and return definitions to the agent. No tool
accepts a file path. To expose only offline tools, list just `check` and `lookup`
in your client configuration.

**Choose models in your team's instructions.** Live calls can read any
model the signed-in user can reach. The server doesn't enforce a model
list or prompt for consent. Results, definitions and requested replay DAX go
back to the agent. Use a client permitted to handle this data and disable
transcript and tool logging. Example guidance for `AGENTS.md` or a skill:

> For this project query only the DispatchLab model in the Example development
> workspace. If the target is unclear, ask for the workspace XMLA URL and model
> name before running DAX. Never paste query results into issues or commits.

Supply `target` on **each** live call. For Desktop on Windows, use
`"target":{"desktop":12345}` with the open model's port. For the service,
run `az login` first and use the XMLA URL from workspace settings and the
model name. The server doesn't discover models or accept tokens. For example,
pass these arguments to `run`:

```json
{
  "target": {"workspace": "powerbi://api.powerbi.com/v1.0/myorg/Example", "model": "DispatchLab"},
  "query": "EVALUATE ROW(\"v\", [Billed])",
  "maxRows": 5
}
```

| Tool | Example arguments | Result |
|---|---|---|
| `check` | `{}`, `{"expression":"[Billed]"}` or `{"query":"EVALUATE { [Billed] }"}` | Same result as the CLI. Omit both fields to check the whole model. |
| `lookup` | `{"kind":"measure","table":"Dispatch","name":"units"}` | Matching `objects` with declarations, DAX and source spans where available. |
| `run` | `{"target":{"desktop":12345},"expression":"[Billed]"}` | Get typed rows. For debugging, run the original `query` and note the exact output labels. |
| `equiv` | `{"target":{"desktop":12345},"left":"[Billed]","edits":true}` | Compare with local edits or supply `right` instead. Inspect `engine.comparison`. |
| `diverge` | `{"target":{"desktop":12345},"left":"[Billed]","right":"[Billed]+1"}` | Follow a difference to a checked step. Optionally select a `cell`. |
| `probe` | `{"target":{"desktop":12345},"query":"EVALUATE ROW(\"v\", [Billed])","cell":{"resultSet":0,"row":{},"column":"[v]"},"node":"list"}` | Discover paths, then replace `"list"` with an `engine.nodes` path array to inspect one occurrence. |
| `explain` | Same as `probe`, omitting `node` or supplying a path | Inspect the whole tree or a subtree, including refusals. |
| `why_blank` | Same as `probe`, omitting `node` | Trace a typed blank. A gap in `engine.finding` isn't a proven cause. |
| `profile` | `{"target":{"desktop":12345},"query":"EVALUATE { [Billed] }"}` | Time five warm runs. Use `full: true` for individual runs or `details: true` to include storage queries and top physical operators. |

Live tools accept positive integer `maxRows` (total across result sets and
replays) and `timeoutMs`. All except `run` take `maxQueries`. Only the four
debugger tools take `rowLimit` (1 to 1,000 rows per row probe).
All except `profile` accept `roles` (array of exact role names) and `asUser`
(UPN; Desktop also needs a role). Use `edits: true` to preview the complete
startup folder against the matching live model.
As on the CLI, changed definitions and their callers are scoped to the query.
Nothing is deployed. Keep the same target, identity and edits across steps.

For `equiv`, supply **either** `left` and `right` (scalar DAX strings)
**or** a deployed measure such as `"left":"[Billed]"` and `"edits":true`
without `right`. Only `ok` means no difference was found in the tested
contexts. `tolerance` is absolute and applies only to doubles. Repeat the
pair with `diverge` to investigate a difference. Both tools accept `columns`
(up to four qualified grouping columns) and `filters` (DAX expressions)
for generated contexts. For a custom `query`, use one `EVALUATE` with one
`[__equiv]` reference and a `value` output, e.g. `EVALUATE ROW("value", [__equiv])`.
With `diverge`, omit `columns` and `filters` when supplying `query` or `cell`.

For a visual, copy the whole original `query`. Use a zero-based `cell.resultSet`
and the exact measure output label as `cell.column`. In `cell.row`, map the
other labels to the typed values from `run` that identify one row, including
subtotal flags. For example, `{"Dispatch[Depot]":{"kind":"string","value":"West"}}`.
Use `{}` for a single row. `probe` with `"node":"list"` lists paths without
executing DAX.

All lookup filters are optional. `kind` is `table`, `column` or `measure`;
`table` matches a whole name and `name` a substring, both case insensitive.
An empty `objects` list means no matches. When `truncated` is true, add
the number returned to `offset` (initially 0) for the next page of up to
100. Physical columns can have a `sourceColumn` and `dataType` instead of
DAX. Lookup does not return M or SQL partition expressions.

`tools/list` describes inputs, using examples for `target` and `cell`.
The server validates their full shapes. For output schemas, use the
[published contract](../crates/dax-contract/daxwright.schema.json) rather
than `tools/list`. Read **one** of `structuredContent` or the identical JSON text block.
`isError` marks `refused`, not `degraded`. Invalid arguments are JSON-RPC
errors. CLI budgets apply by default, including 100 rows for `run`, except
that `profile` defaults to 45,000 ms instead of 120,000 ms.
**Check `truncated` even on `ok`.**

Offline tools return `CommandResult`. Live tools return
[`McpResult`](../crates/dax-contract/daxwright.schema.json): by default,
successful and degraded answers omit the budget, usage and replay DAX.
They keep diagnostics, explicit identity overrides and the same typed cells
as the CLI. Read `engine.queries[0].resultSets` for `run`. Debugger replay
indices still address `engine.queries`; an empty `{}` has no displayed data.
`equiv` keeps coverage and counts for the entire comparison, but only rows
cited by `firstDifferences`. Its `leftRow` and `rightRow` index the returned
rows, not the original result order. Refusals retain usage but omit attempted
DAX by default.

To reproduce, repeat the same arguments with **`"full":true`** for the CLI
result including exact DAX and all comparison rows. `profile` returns
measurements instead, never replay DAX, result rows or raw events. Only
`details: true` adds storage query text. This runs the tool again,
not a saved result: keep the model, startup folder, sign-in and overrides
unchanged. Each result is limited to 64 KiB before the two MCP encodings.
An oversized full reply falls back to compact with `truncated: true`.
Lookup can return a shorter page, explanations a preorder prefix and
comparisons fewer examples. An oversized iterator difference can show just
the matched witness row on each side, with `iteration` rebased to `[0,0]`.
Use a subtree, tighter filters, a lower `rowLimit` or the CLI for more.
If even the indivisible evidence won't fit, the tool refuses rather than
cutting a value in half.

Up to eight calls can run concurrently. Match replies by ID, not order.
`notifications/cancelled` with the original `requestId` interrupts the
active engine request and stops further replays. Cancelled calls have no
tool reply. The server keeps up to eight idle service sessions for reuse
with the same target, sign-in and timeout. It checks the Azure CLI profile
on each eligible call and reuses a token for at most one minute. Desktop,
impersonated calls and profiling are isolated. Closing stdin cancels active
profiles; keep it open until the reply. See [live models](../crates/dax-live/)
for freshness checks.
