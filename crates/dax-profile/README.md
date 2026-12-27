# Profile DAX queries

Use `--desktop <port>` on Windows or `--service <workspace URL> <model>`
with the same sign-in as [`run`](../dax-live/). Tracing can require more
access than querying. Neither `profile` nor `cleanup` supports `--role`
or `--as-user`. `profile` also runs over MCP. `cleanup` is CLI-only.

```powershell
$target = @('--service', 'powerbi://api.powerbi.com/v1.0/myorg/Example', 'DispatchLab')
$q = 'EVALUATE ROW("units", [Total Units], "bill", [Billed])'
daxwright profile @target --query $q --runs 5
daxwright profile @target --query $q --without '[Billed]'
daxwright profile @target --query $q --compare $q --edits $folder
daxwright profile @target --query 'EVALUATE ROW("value", [__equiv])' --equiv '[Total Units]' 'SUM(Dispatch[Units])'
```

Use `-` for one query on stdin. Never log queries, results or trace fields.
The report contains column names, so treat it as model metadata.

## What runs

**Warm (default)** discards one warm-up per version, then runs each version
five times without clearing the cache. A warm run need not hit the cache.
**Cold (`--clear-cache`)** clears cached results immediately before every
measured query. This affects **everyone using the model**. It does not unload
resident columns or measure their first load. A failed clear fails the run.

`--runs` accepts 1 to 100 per version. The default budget is 32 queries,
100,000 rows and 120,000 ms, including warm-ups and any equivalence check.
Override it with `--max-queries`, `--max-rows` and `--timeout-ms`. The driver
buffers each query result before the row check. The driver trace stops after
five minutes; raising the command timeout does not extend the trace.

Comparisons alternate AB then BA. `savedMs` is the baseline median total
minus the candidate median total. Use one of:

- `--compare <query>` measures another query. With `--edits`, only the
  candidate uses the edited definitions. Supply the same query twice to
  isolate an edit.
- `--without <alias|[measure]>` removes one unambiguous name/expression pair
  from a result projection in `ROW`, `SUMMARIZECOLUMNS`, `SUMMARIZE`,
  `SELECTCOLUMNS` or `ADDCOLUMNS`. Keep another output. This can change
  which rows survive; the difference is not an additive per-measure cost.
  This mode and single-query profiling use edits throughout.
- `--equiv <left> <right>` substitutes scalar expressions into a query with
  one `[__equiv]` placeholder and a `value` output. Use `--equiv '[Measure]'`
  with `--edits` instead of a right expression to compare a deployed measure
  with the edited version. Only this mode can emit `hint`. It requires at
  least three complete runs per side, identical typed result sets throughout,
  a median saving greater than both the sum of the two total-time ranges and
  17 ms, and a complete [equivalence check](../dax-test/) with zero tolerance
  and no difference found. No hint means no recommendation.

`--edits` uses the same query-scoped definitions for changes and dependents
as `run`. Structural changes must be deployed separately. Profiling never
writes to the model.

## Profile over MCP

Call `profile` with the same [target](../../docs/commands.md#register-the-mcp-server)
as `run` and a complete `query`. Omit `roles` and `asUser`. Choose at most
one comparison:

| Argument | What changes in the candidate |
|---|---|
| `"compare":"EVALUATE { [Billed] }"` | Run this query instead. With `edits: true`, only the candidate uses the startup folder's edits. Repeat `query` as `compare` to isolate an edit. |
| `"without":"bill"` | Drop this output. As with a single query, `edits: true` applies throughout. |
| `"equiv":{"left":"[Total Units]","right":"SUM(Dispatch[Units])"}` | Substitute each scalar in `EVALUATE ROW("value", [__equiv])`. To compare with an edit, omit `right` and set `edits: true`. |

`runs`, `maxQueries` and `maxRows` follow the CLI. Warm runs are the
default. **`clearCache: true` affects everyone using the model.** The
default `timeoutMs` is 45,000 to leave room for cleanup before a one-minute
client deadline. This isn't a hard wall-clock limit: connecting, waiting
for trace events and stopping the trace can take extra time. With a slow
query, reduce `runs` or raise both timeouts. A `degraded` result keeps
valid measurements; check `measured`, `failed`, `reason` and `truncated`.

Compact `engine.profile` includes medians, ranges, warnings and the
longest observed scan per side (`slowestScan`, not a median). When both
medians exist, `savingAboveNoise` says whether `savedMs` passed the
same sample-count and timing checks as a hint. It does **not** check
results. Only `hint` recommends a rewrite. Repeat with `full: true` to
collect the CLI report below, including each run and its top scans.
An oversized report falls back to compact with `truncated: true`.

Each trace uses a new session and application name because execution
metrics lack a session ID. `notifications/cancelled` or closing stdin
stops the series without a reply. The worker stops the trace before
exiting. After a forced shutdown or failed deletion, use CLI recovery.

## Reading `engine.profile`

`baseline` and, for comparisons, `candidate` contain all attempted `runs`,
the per-field `median` of measured runs only, and the total-time `rangeMs`.
A run is `measured` or `failed`, with its cache mode. A failure has a reason
and no timings. Partial success is `degraded`; no valid runs is `refused`.
A lost subscription stops the series. `truncated` marks unattempted runs
or omitted scans or columns. There is no replay DAX or result data.

- `totalMs` and `cpuMs` come from QueryEnd, not client wall time. `seMs`
  accounts for overlap separately within VertiPaq and DirectQuery, preserving
  the time before the first and after the last scan. `feMs` is the remainder.
  `vertipaqCpuMs` does not count source waits as CPU. Timings can genuinely
  round to zero; the observed clock step was about 17 ms.
- `scans` counts outer scans, batches and source queries, not internal scans.
  `cacheHits` counts cache matches. `sourceQueryMs` lists individual
  DirectQuery durations; `directQueryMs` sums them, including parallel time.
- `topScans` lists up to five scans by duration, then CPU. Each has up to
  32 recognized qualified columns. Unrecognized source syntax may yield no
  names. `warnings` flags row-by-row `CallbackDataID` work even outside the
  top five. `plan` counts logical, physical and source-tree lines and cache
  nodes, with the largest reported record count when present.

The driver matches request and activity IDs and pairs storage boundaries.
The profiler requires query boundaries, metrics and plans, checks internal
work and hits against outer scans, and reconciles CPU, elapsed time, source
work and single-result row counts with available metrics. Discrepancies
beyond timer rounding fail the run. A plan cache node with no storage events
also fails. There is no event sequence number: a missing optional event or
entire pair that leaves no contradictory evidence cannot always be detected.

## Recovering a trace

Run `daxwright cleanup @target` from the same local account. Read
`engine.cleanup.traces.removed` and `.active`. `--id <trace ID>` narrows
the search; it does not override ownership or an active lock.

Before the server create request, Daxwright writes and syncs the generated
ID under `~/.daxwright/traces/` and holds an exclusive file lock. A killed
process releases that lock. Cleanup requires a matching server name and ID,
an exact local ID record and an available lock. It never relies on age or
prefix alone. Missing local records and other tools' traces are left alone.
If a create never reached the server, a local record alone causes no delete.

## Evidence and limits

On a disposable synthetic Import model, separate AMO listeners recorded
query and scan ends by database and cache matches by session. The last
three measured requests in each of five workloads (cold, warm, callback,
formula-only and multi-scan) matched on total, FE, SE, query CPU, VertiPaq
CPU, scans and hits. Request IDs joined the recordings. The observer did
not use profiler timings to derive its expected numbers.

On a synthetic 200,000-row Import table, five warm runs and a five-pair
edit comparison over stdio matched the CLI's run structure and scan counts
(one per run). Separate requests varied in elapsed time. Cancellation and
stdin closure each removed a trace confirmed active by ID. An eight-second
budget returned one measured run and a failure, not a fabricated zero.

Killing before subscription readiness and during a run left traces that
cleanup removed. The same command skipped an active owner. Offline tests
drop events, remove timing fields, exercise batch and overlapping source
work, and check noise and ownership rules. DirectQuery and batch accounting
have synthetic tests, not independent live measurements. These timings do
not attribute exact milliseconds to individual DAX subexpressions.
