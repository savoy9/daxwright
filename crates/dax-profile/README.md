# Profile DAX queries

Use `--desktop <port>` on Windows or `--service <workspace URL> <model>`
with the same sign-in as [`run`](../dax-live/). Tracing can require more
access than querying. Neither `profile` nor `cleanup` supports `--role`
or `--as-user`. `profile` also runs over MCP. `cleanup` is CLI-only.

```powershell
$target = @('--service', 'powerbi://api.powerbi.com/v1.0/myorg/Example', 'DispatchLab')
$q = 'EVALUATE ROW("units", [Total Units], "bill", [Billed])'
daxwright profile @target --query $q --runs 5
daxwright profile @target --query $q --rank
daxwright profile @target --query $q --runs 1 --details
daxwright profile @target --query $q --without '[Billed]'
daxwright profile @target --query $q --compare $q --edits $folder
daxwright profile @target --query 'EVALUATE ROW("value", [__equiv])' --equiv '[Total Units]' 'SUM(Dispatch[Units])'
```

Use `-` for one query on stdin. The default report contains column names.
**Treat `--details` and MCP `details: true` replies as business data.**
Storage queries can include model names, filter values and DAX inside
callbacks. Never log queries, results or trace fields.

## What runs

**Warm (default)** discards one warm-up per version, then runs each version
five times (three for `--rank`) without clearing the cache. A warm run need not hit the cache.
**Cold (`--clear-cache`)** clears cached results immediately before every
measured query. This affects **everyone using the model**. It does not unload
resident columns or measure their first load. A failed clear fails the run.

`--runs` accepts 1 to 100 per version. The default budget is 32 queries,
100,000 rows and 120,000 ms, including warm-ups and any equivalence check.
Override it with `--max-queries`, `--max-rows` and `--timeout-ms`.

`profile` streams rows. At the cap it requests
cancellation immediately, without reading ahead to see if that was the
last row. The interrupted query has no timing, even if final events arrive.
Allow more rows than the whole series returns. A capped warm-up refuses
the profile; a capped measured run keeps earlier verified timings. An
incomplete equivalence check cannot produce a hint.

Queueing, trace discovery and readiness, cache clears, queries, event waits
and trace stop share one deadline. Queries and event waits leave the last
10% (up to two seconds) for cleanup. The deadline bounds the client's wait
for trace operations, not work in flight. The row cap limits rows read,
not work the engine has done. Neither is a wall-clock guarantee.
An overdue or failed session close degrades a completed report rather than
discarding it. The driver trace stops after five minutes; raising the command
timeout does not extend the trace.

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
- `--rank` tries all named outputs against one shared baseline, with edits
  applied throughout. See [ranking](#rank-a-slow-report).
- `--equiv <left> <right>` substitutes scalar expressions into a query with
  one `[__equiv]` placeholder and a `value` output. Use `--equiv '[Measure]'`
  with `--edits` instead of a right expression to compare a deployed measure
  with the edited version. Only this mode can emit `hint`. It requires at
  least three complete runs per side, identical typed result sets throughout,
  a median saving greater than both the sum of the two total-time ranges and
  17 ms, and a complete [equivalence check](../dax-test/) with zero tolerance
  and no difference found. Every requested context must match at least one
  row. No hint means no recommendation.

`--edits` uses the same query-scoped definitions for changes and dependents
as `run`. Differences in descriptions or display folders keep the deployed
presentation and return `degraded` with the measurements. Structural changes
must be deployed separately. Profiling never writes to the model.
With edits, metadata reads precede warm-up and follow trace deletion and
any equivalence check. They count against the deadline, not the timings.
A model change discards the entire profile and asks for a rerun. A partition
refresh marker alone does not. Without edits, only comparisons eligible
for an `--equiv` hint check the model before and after profiling. If the
check fails or the model changes, timings remain available without a hint.
The optional equivalence check leaves at least two seconds or the observed
connection and metadata setup time, whichever is longer, for closing checks.

Queries run **one at a time** on one connection. As each result finishes,
a separate reader collects its trace events in issue order while the next
query runs. At most two queries await verification: a stalled subscription
can allow one more query (and one more cold cache clear), not the rest of
the series. No queries run in parallel. The driver still
checks each activity, request and event pair. A broken subscription fails
that run and any already-issued runs after it; earlier verified runs survive.
The driver's 4,096-event buffer can still overflow, for example during a
single very large query. That is a trace failure, not a partial measurement.

## Rank a slow report

Use `--rank` or make **one** `profile` call:

```json
{
  "target": {"desktop": 12345},
  "query": "EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot], \"units\", [Total Units], \"bill\", [Billed])",
  "rank": true
}
```

Use one `EVALUATE` with the same named projections as `without`. The
profiler follows the result through variables, `TOPN`, `FILTER` and
`CALCULATETABLE`. If a reference binds to an output (for example, a `TOPN`
sort key), `--rank` skips that omission and `--without` refuses it. The
profiler leaves grouping keys, filters and unnamed columns in place.
Each omission is a separate statement, not a second result set.
Removal can change which rows survive. If two outputs use the same work,
neither omission may save time. **Do not sum the savings.**

Read `engine.profile.ranking.columns`. Each `column` is an alias.
`savedMs` is the baseline median minus the median without that output.
Only `savingAboveNoise: true` entries are ranked, largest saving first.
This requires all requested measurements, at least three per version, and
a saving greater than both 17 ms and the sum of the two ranges. Other
entries stay in projection order. If none passes, there is no clear lead.
The test compares each omission with the baseline, not with other omissions.
It says nothing about equivalence.

`ranking.complete: false` means the ranking is partial. Check `reason` on
the result and each affected column. A failed warm-up due to an invalid
omission (for example, `ORDER BY` needs the column) skips just that version.
A failure to execute under trace stops the series. Missing timings are not
zero. `truncated` can also mean scan details were omitted.

Each pass times the original and each variant once. Passes reverse order,
rotating the starting point between pairs. Six outputs cost **28 queries**
by default: seven warm-ups and three passes of seven. Each extra pass
costs seven more. Raise `maxQueries` above 32 for wider reports or more
runs. A tight budget reserves all requested passes for as many versions as
fit, marking remaining outputs untried. For example, with eight outputs
and default settings, the baseline and seven omissions fit. If even one
complete comparison cannot fit, the profiler reserves a single measured
pass before adding more warm-ups.
Compact MCP reports include `engine.profile.used` (`queries`, `rows`,
`timeMs`); full reports use `engine.used` and include each column's `runs`.

## Profile over MCP

Call `profile` with the same [target](../../docs/commands.md#register-the-mcp-server)
as `run` and a complete `query`. Omit `roles` and `asUser`. Choose at most
one comparison:

| Argument | What changes in the candidate |
|---|---|
| `"rank":true` | Rank named outputs of a slow report against one baseline. |
| `"compare":"EVALUATE { [Billed] }"` | Run this query instead. With `edits: true`, only the candidate uses the startup folder's edits. Repeat `query` as `compare` to isolate an edit. |
| `"without":"bill"` | Drop this output. As with a single query, `edits: true` applies throughout. |
| `"equiv":{"left":"[Total Units]","right":"SUM(Dispatch[Units])"}` | Substitute each scalar in `EVALUATE ROW("value", [__equiv])`. To compare with an edit, omit `right` and set `edits: true`. |

`runs`, `maxQueries` and `maxRows` follow the CLI. Warm runs are the
default. **`clearCache: true` affects everyone using the model.** The
default `timeoutMs` is 45,000 to leave room for cleanup before a one-minute
client deadline. With a slow
query, reduce `runs` or raise both timeouts. A `degraded` result keeps
valid measurements; check `measured`, `failed`, `reason` and `truncated`.

Compact `engine.profile` includes medians, ranges, warnings and the
longest observed scan per side (`slowestScan`, not a median). When both
medians exist, `savingAboveNoise` says whether `savedMs` passed the
same sample-count and timing checks as a hint. It does **not** check
results. Only `hint` recommends a rewrite. Repeat with `full: true` to
collect the CLI report below, including each run and its top scans.
`details: true` includes the full report **and** [storage text and
operators](#inspect-a-slow-scan). `full` alone does not include them.
An oversized report falls back to compact without query text, with
`truncated: true`. Try `runs: 1` or the CLI for a large plan or query.

Each call creates and deletes its own trace. Eligible service calls reuse
an [exclusive profiling session](../dax-live/), never an active trace.
The MCP server serializes profiles, including cache clears, by Desktop
port or service model name. Equal model names wait even across workspaces
so an ID-qualified URL cannot bypass a profile using the plain URL.
Waiting counts against the time budget. Other clients or workloads
can still affect timings. `notifications/cancelled` or closing stdin
stops the series without a reply. Cancellation
interrupts trace startup and event waits without waiting for the deadline.
If startup wins the race, Daxwright still stops the returned trace.
Missing events do not imply zero work.

Each query reserves its activity ID before the timer can cancel it. If
cancellation wins registration, no query is sent. Once registered, Power BI
cancels the whole session. Cancel can still reach the engine before the
query. If ordering is uncertain or the Cancel reply is lost, Daxwright
closes the session rather than pooling it. The trace has its own stop
handle. If a trace may remain after cancellation, the server writes
recovery instructions to stderr. See the [driver guide](https://github.com/savoy9/xmla-rs/blob/v0.10.0/docs/driver.md#profiling-with-a-deadline).

## Reading `engine.profile`

`baseline` and, for comparisons, `candidate` contain all attempted `runs`,
the per-field `median` of measured runs only, and the total-time `rangeMs`.
A run is `measured` or `failed`, with its cache mode. A failure has a reason
and no timings. Partial success is `degraded`; no valid runs is `refused`.
A lost subscription stops the series. `truncated` marks unattempted runs
or omitted scans, columns, query text or operators. There is no replay DAX
or result data.

- `totalMs` and `cpuMs` come from QueryEnd, not client wall time. `seMs`
  counts overlapping VertiPaq and DirectQuery work only once. Storage
  intervals extending more than 16 ms outside the query fail the run.
  `feMs` is the remainder, including time between scans.
  `vertipaqCpuMs` does not count source waits as CPU. Timings can genuinely
  round to zero; the observed clock step was about 17 ms.
- `scans` counts outer scans, batches and source queries, not internal scans.
  `callbackScans` counts VertiPaq scans containing `CallbackDataID` before
  limiting details. Both can be [test limits](../../docs/commands.md#test-performance).
  `cacheHits` counts cache matches. `sourceQueryMs` lists individual
  DirectQuery durations; `directQueryMs` sums them, including parallel time.
- `topScans` lists up to five scans by duration, then CPU. VertiPaq scans
  include up to 32 recognized qualified columns. DirectQuery timings are
  retained, but source SQL is never used to infer model column names.
  `warnings` flags row-by-row `CallbackDataID` work even outside the
  top five. `plan` counts logical, physical and source-tree lines and cache
  nodes, with the largest reported record count when present.

The driver matches request and activity IDs and pairs storage boundaries.
The profiler requires query boundaries, metrics and plans, checks internal
work and hits against outer scans, and reconciles CPU, elapsed time, source
work and single-result row counts with available metrics. Discrepancies
beyond timer rounding fail the run. A plan cache node with no storage events
also fails. There is no event sequence number: a missing optional event or
entire pair that leaves no contradictory evidence cannot always be detected.

### Inspect a slow scan

Use `--details` or MCP `details: true` and read `runs[i].topScans` on
either side. `query` holds the engine's xmSQL, or source text when
`directQuery` is true, if supplied. Internal IDs are left intact. This is
diagnostic text, not an executable replay. `queryTruncated: true` marks a
prefix of at most 4,096 UTF-8 bytes, split at whitespace where possible.
`callback` and column detection use the entire xmSQL scan, even beyond that prefix.
`estimatedRows` and `estimatedBytes` come from the VertiPaq estimated volume
and marshalling size footer when present. Neither is an actual row count or
a memory measurement.

`plan.topOperators` lists up to five physical operators by descending
`#Records`, with ties in plan order. `line` counts nonempty physical lines
from one. `moreOperators: true` means some counted operators were omitted,
including names longer than 128 bytes or missing a `:` separator.
Compare the largest record counts with the size of your result; a large
intermediate result can explain expensive formula engine work.

## Recovering a trace

After a series, Daxwright explicitly stops the trace and waits for the
subscriber to exit. Cancellation before Create
leaves no ownership record or cleanup warning. An explicit access denial
on Create (`0x80070005`) reports the engine message and trace permission
advice, not a cleanup problem.

If Create may have run, Daxwright keeps the local ownership record and
reports unconfirmed cleanup. This includes cancellation with a trace ID,
a lost reply, other Create errors and failed subscriptions. The same
applies if deletion cannot be confirmed. A pending Create can finish
after an early cleanup check; a pending Delete may already have succeeded.
Recheck after work in flight settles.

Run `daxwright cleanup @target` from the same local account. It opens
a fresh connection and uses one deadline for discovery and deletion. Read
`engine.cleanup.traces.removed` and `.active`. `--id <trace ID>` narrows
the search; it does not override ownership or an active lock. If a later
deletion fails, the degraded, truncated report retains confirmed removals.
Retry cleanup to process the remaining ownership records.

Before the server create request, Daxwright writes and syncs the generated
ID under `~/.daxwright/traces/` and holds an exclusive file lock. A killed
process releases that lock. Cleanup requires a matching server name and ID,
an exact local ID record and an available lock. It never relies on age or
prefix alone. Missing local records and other tools' traces are left alone.
If a create never reached the server, a local record alone causes no delete.

## Evidence and limits

On two synthetic Import models in the service, a six-measure report grouped
by region had one expensive per-row `ROUND` calculation. These are elapsed
seconds and compact JSON bytes before MCP duplication, one sequential
trial per configuration. Both approaches identified only that calculation.

| Rows | Six `without` calls before pooling (72 queries) | One `rank` call (28 queries) |
|---|---|---|
| 250,000 | 42.68 s / 8,133 bytes | 11.14 s / 1,498 bytes |
| 10,000,000 | 78.03 s / 8,252 bytes | 25.35 s / 1,519 bytes |

Repeating the ranking on the same connection took 6.54 and 21.06 s.
Neither the all-cheap control nor the control with two outputs sharing
the expensive calculation produced a saving above noise on either model.
On five repeat one-run cold profiles of the small control, median time
from request to local trace registration fell from 2.19 to 0.16 s with
reuse. This includes sign-in and trace discovery, not trace creation.
Median end-to-end time fell from 4.48 to 4.18 s; event delivery and
cleanup vary. These are tool measurements, not agent evaluation results.

Before the two-query limit, three release CLI calls per case on the same
disposable 200,000-row Import model in the service measured the following
wall times in seconds.
The comparison replaced a per-row `ROUND` with a sum in a query-scoped
measure. Each measured query reported one scan in both versions.

| Workload | Wait after each query | Ordered reader | Blocking event wait, median before / after |
|---|---|---|---|
| Five warm runs | 17.08, 20.99, 20.96 | 7.58, 6.27, 6.39 | 10.79 / 1.75 |
| Five edit pairs | 45.58, 27.83, 27.31 | 8.45, 10.42, 8.45 | 19.52 / 2.46 |

The new calls spent 2.84–3.27 s connecting, 1.17–2.78 s loading metadata
for edits only, 0.10–0.20 s warming up, 0.41–0.62 s on trace discovery,
creation and subscription together, 0.65–1.10 s executing measured
requests and 0.15–0.26 s deleting the trace. Only the wait after the last
response counts as blocking with the reader. Connection times varied and
one earlier deletion took 14.42 s, so the entire wall-time difference is
not attributable to the reader. Per-call engine medians were 31–47 ms
before and 47 ms after for the original, 5–17 ms before and 0 ms after for
the edit, within one observed clock step.

On a disposable synthetic Import model, separate AMO listeners recorded
query and scan ends by database and cache matches by session. The last
three measured requests in each of five workloads (cold, warm, callback,
formula-only and multi-scan) matched on total, FE, SE, query CPU, VertiPaq
CPU, scans and hits. Request IDs joined the recordings. The observer did
not use profiler timings to derive its expected numbers.

Over stdio the compact warm and comparison replies took 6.16 and 8.43 s
and occupied 660 and 1,019 bytes before MCP duplication. On a separate
three-scan query, both CLI and MCP details identified one `ROUND` callback,
estimated at 74 rows and 1,184 bytes, and a physical spool with 71 records.
Cancellation and stdin closure each removed a trace confirmed active by
ID. A 9.5-second budget on a 100-run request kept 51 verified runs, marked
seven attempts failed and left no trace.

Killing before subscription readiness and during a run left traces that
cleanup removed. The same command skipped an active owner. Offline tests
drop events, remove timing fields, exercise batch and overlapping source
work, and check noise and ownership rules. DirectQuery and batch accounting
have synthetic tests, not independent live measurements. These timings do
not attribute exact milliseconds to individual DAX subexpressions.
