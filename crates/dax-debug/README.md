# One scalar in a visual cell

Use `--desktop <port>` or `--service <workspace XMLA URL> <model>` with full
metadata access. The same query rules apply to Import, Direct Lake, DirectQuery,
Dual and composite models. You manage data loads between queries; `probe`
reports a change when the available model or partition versions show one.
On a disposable copy of [DispatchLab](../../benchmarks/agent-eval/),
this PowerShell 7 example filters to West but reads the child after `REMOVEFILTERS`:

```powershell
$q = 'DEFINE MEASURE Dispatch[Demo] = CALCULATE([Total Units]+2,REMOVEFILTERS(Dispatch[Depot])) EVALUATE SUMMARIZECOLUMNS(TREATAS({"West"}, Dispatch[Depot]),"Score",IGNORE([Demo]))'
$cell = '{"resultSet":0,"column":"[Score]","row":{}}'
$argsForCell = @('probe','--desktop',$port,'--query',$q,'--cell',$cell,'--node')
$list = daxwright @argsForCell list | ConvertFrom-Json
$child = $list.engine.nodes | Where-Object expression -eq '[Total Units]'
$path = ConvertTo-Json -InputObject $child.path -Compress
$result = daxwright @argsForCell $path | ConvertFrom-Json
$result.engine.queries[1].resultSets[0].rows[0][0]  # integer 21, not West's 3
```

`--query -` reads the original UTF-8 DAX from stdin. `--edits` takes a complete
[matching TMDL folder](../dax-live/README.md#previewing-edits) on both invocations.
No deployment or model writes. The command is not an MCP tool.

`list` reads metadata but runs no DAX. Each `path` is a JSON array of opaque
[node IDs](../../docs/adr/0006-shared-json-formats.md): each call site on the
way into another measure, then the selected node. Query definitions use the
original query text; model and edited bodies use their exact expression text.
Choose by path and span, not by matching text when an expression repeats.
An optional `refusal` explains why that occurrence cannot be selected.
`dax_debug::analyze` exposes the same analysis without I/O.

Use exact output labels as in `run`, with the zero-based `resultSet` and every
typed grouping key, e.g. `"row":{"Dispatch[Depot]":{"kind":"string","value":"West"}}`.
For the supported prefix matrix, specify **both** axes and all Boolean subtotal
flags, not `[ColumnIndex]`. The command resolves the index through result 0.

The baseline and one companion share `--max-queries` (2), `--max-rows` (2,000)
and `--timeout-ms` (30,000). Both exact DAX texts are in `engine.queries`.
Only the selected scalar and its node ID are returned, at the original result
ordinal in the second replay; other result sets are empty after comparison.
`ok` (0) and `degraded` (1, with reason) may carry a typed `blank`. `refused`
(2) carries usage but never values. **Never log stdout:** even discovery and
replay text can contain private definitions.

## Limits

Only the tested compositions in [visual.rs](src/visual.rs) are candidates:
ignored cards, deterministic `TOPN` summaries with optional title and padding,
two count-filtered month lists, and a three-by-two prefix matrix. Month pairs
need a text month label, an integer sort-by column and a date column on the
same table. Single-key value filters and the paired month predicate stay in
place. An unknown composition, unresolved dependency, unsupported function or
uncertain lazy variable use is `probe-untested`. `TOPN` does not imply `WINDOW`.

| Code | Meaning |
|---|---|
| `probe-partial-group` | Inside an iterator, a tuple is partly grouped at some level, even if another level was selected. |
| `probe-iterator`, `probe-table` | Otherwise unsupported iteration rows or non-scalar nodes. |
| `probe-calculation-value`, `probe-measure-identity`, `probe-calculation-context` | Calculation items may change values or test identity, or activation cannot be proved. No calculation-group model is certified. |
| `probe-volatile` | A volatile dependency prevents a stable comparison. |
| `probe-rls-untested` | The model has roles. |
| `probe-metadata` | Required model or security metadata is unavailable. [Inapplicable features](../dax-live/README.md#what-is-read) do not count as missing. |
| `probe-missing`, `probe-ambiguous`, `probe-padded`, `probe-unreached` | No unique evaluated node in the requested cell. |
| `probe-changed`, `probe-truncated`, `probe-snapshot` | Incomplete or changed evidence; no prefix is an answer. |
| `probe-root`, `probe-sentinel`, `probe-recombination` | A copied root, constant measure or parent reconstructed with the child disagreed. |

The [offline corpus](src/tests.rs) is **kind: fixture**: invented DAX, model
metadata and typed results, not captured visual queries. `cargo test -p dax-debug`
needs no engine. For the opt-in Desktop check, open and refresh a disposable
DispatchLab copy (use level 1702 or set `compatibilityLevel` to 1606 in the
copy before opening), set `DAX_PORT` to that instance only and run:

```sh
cargo test --locked -p dax-debug --features live-tests desktop_probe -- --ignored
```

The independent live oracle wraps one occurrence in `EVALUATEANDLOG` in its
original parent, checks that the original result did not change and compares
only unambiguous logged cells. Missing logs are not successes. Don't assume
that sibling probes can be batched; that requires a separate comparison.

On the eight-row fixture the first CLI comparison matched 16 hand-written and
80 seeded variations with unique logs. One blank had no log; three skipped
branches were refused. Removing the frame in 82 changed replays gave 38
contradictions, all detected by reconstruction. The gated test includes a
broken `CALCULATE` replay. These are fixture observations, not evidence for
service targets or arbitrary visual queries.
