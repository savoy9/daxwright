# Daxwright roadmap

**[0.4.0 alpha](releases/v0.4.0.md).** You can check and [lint DAX offline](commands.md#lint-dax), test edits against Power BI, investigate a
visual cell, profile a query and match saved queries across models offline.
You can [format DAX inside TMDL](commands.md#format-dax), [rename objects](commands.md#rename-an-object)
and [stage generated measures](commands.md#stage-measure-families-as-tmdl) offline.
[Check app queries
against saved schemas](commands.md#check-app-queries-without-signing-in)
without a sign-in or local model definitions.
The [command reference](commands.md) covers
what you can run now. The [phases](#phases) below describe the order of work,
the exit tests and the evidence so far. A command can be available before
every test in its phase has passed.

**Still open:** [permission and performance checks](#still-unknown).
Supply the live target explicitly. There is no general workspace browser,
live storage inventory or live-to-TMDL export in this release.
[VPAX statistics](commands.md#trace-change-impact) describe the model
at export time, not its current storage or query cost.
The [agent pilot](../benchmarks/agent-eval/pilot.md) tested the grader without
Daxwright. It doesn't establish gains in agent speed, cost or accuracy.

## Goal

Give coding agents a reliable way to change DAX in a Power BI semantic model or an app: edit a measure or query, check it against the model, test it, find out why a value is wrong, and see what it costs to run. People use the same tools through the same CLI.

The loop we are building for:

**edit → check → test → debug → profile**

Tests show which cases a rewrite preserved and where it changed a result. They cannot prove equivalence in every filter context.

Two principles shape everything else:

- **Power BI is the reference for values.** We parse, bind and generate queries. Only synthetic tests can opt into [local fixture answers](adr/0012-local-fixture-answers.md) from an external engine.
- **Refuse rather than guess.** If a subexpression can't be probed faithfully, the tool says so and says why.

## What the experiments decided

| Question | Answer | Effect on the plan |
|---|---|---|
| Can a generated query return a subexpression's true value? | **Yes, with conditions.** 25,181 random checks against values logged by a local engine, none wrong under the final rules. On the service only indirect checks were possible, and they passed. | The debugger goes ahead, with refusal rules decided before probing |
| XMLA or REST? | **XMLA for engine work.** Speed is about equal, and XMLA also gives metadata, traces and local Desktop. | REST for discovery and exact-ID fixture deletion |
| Is a Rust XMLA driver practical? | **Yes.** The prototype matched Microsoft's client on about 247,000 values, apart from date rounding on Microsoft's side. | We build our own driver |
| Can Rust do traces? | **Yes, on the service.** Events arrive while the trace runs, and every one was matched to its query. | Profiling needs no .NET |
| Can we reproduce DAX Studio's timings? | **Yes.** Identical on all 59 recorded runs where `dscmd` kept its timings. | We write our own profiler and use `dscmd` only as a cross-check |
| Which TMDL parser? | **Port DashCraft's syntax layer.** It matched Microsoft's library on all 37 independent public models that library accepts, and gives exact source positions. | No parser from scratch, and no dependency on a young project |

Two assumptions in the first draft were wrong:

- **"The whole measure still matches" is not a safety check for the debugger.** It passed in every case where a part was wrong.
- **Cost per DAX subexpression is not realistic.** The engine reports time per query and per storage engine scan, not per expression.

## Where it sits

| Repo | Owns | Does not own |
|---|---|---|
| [DaxParse-RS](https://github.com/savoy9/DaxParse-RS) | Lexing, lossless syntax tree, syntax diagnostics, references, text rewriting, structural fingerprints | Models, evaluation |
| [xmla-rs](https://github.com/savoy9/xmla-rs) | Connecting to a model: sign-in, queries, cancel, raw metadata, traces | DAX meaning, models, anything that interprets results |
| **daxwright** | Model loading, binding, context analysis, tests, debugger, profiler | Syntax features, the XMLA protocol, interaction rewriting |
| [dax-interact](https://github.com/savoy9/dax-interact) | Rewriting visual queries for slicers and cross-filtering | General semantics, running queries |

## Repo layout

| Crate | Purpose |
|---|---|
| `dax-tmdl` | Read TMDL with source positions and recover from errors. The CLI uses those positions to edit DAX without rewriting the rest of the file. |
| `dax-contract` | Rust types and [JSON Schema](../crates/dax-contract/daxwright.schema.json) shared by the CLI and MCP server. |
| `dax-model` | Load tables, columns, measures, relationships, calculation groups and functions from TMDL or BIM. Keep optional VPAX statistics with their extraction dates. |
| [dax-live](../crates/dax-live/) | Read model metadata and run queries over XMLA. |
| [dax-semantics](../crates/dax-semantics/) | Function catalog, name binding and checks for argument counts, types, row context and measure cycles. |
| [dax-lint](../crates/dax-lint/) | Offline conventions, relationship rules and team-defined syntax patterns. |
| [dax-test](../crates/dax-test/) | Measure tests, fixtures, snapshots and equivalence comparisons. |
| [dax-debug](../crates/dax-debug/) | Probe generation and refusal rules for `probe`, `explain`, `diverge` and `why_blank`. |
| [dax-profile](../crates/dax-profile/) | Timings, scans and cache use from trace events. |
| [dax-cli](commands.md) | The `daxwright` binary and stdio MCP server, including CLI-only formatting and project resolution. |

`dax-tmdl`, `dax-model` and `dax-semantics` do no I/O, so `dax-interact` could later use them in WASM.

### How the repos fit together

- `daxwright` pins release tags of `xmla-rs` and the DaxParse-RS packages.
- A driver change lands in `xmla-rs` first, gets a tag, and then `daxwright` updates its pin. For local work, a Cargo path override avoids waiting for a tag.

**Optional .NET helper.** The [helper](../helper/) uses TOM to rewrite complete TMDL for synthetic fixtures and manage Desktop and hosted fixture models. Rust keeps validation, query planning, execution, comparison and reporting. Formatting, offline checks and existing-model tests need no .NET.

## Engine access

| Route | Works with | Use |
|---|---|---|
| **XMLA from Rust, service** | Premium, Fabric and Embedded capacity | Queries, metadata, traces |
| **XMLA from Rust, local** | Power BI Desktop on Windows, using your Windows sign-in | Queries, metadata and tracing. Independent timing comparisons used the service |
| **REST** | The service | Resolve a specified workspace and delete verified fixture models by ID |
| **.NET helper** (optional) | Desktop and hosted fixtures | Fixture generation, readback and lifetime |

- **Plain Pro workspaces are out of scope** for engine commands, because Microsoft's documentation says XMLA needs a capacity. `check` still works on their TMDL files. PPU is untested.
- **Finding the service address** depends on calls outside the published XMLA protocol. The driver handles these calls. The .NET fallback is not implemented.
- **Sign-in** starts with your existing `az` login. Tokens stay in memory.
- **Encoding:** Desktop and the service default to compressed binary XML (`SxXpress`). Service checks covered Discover, the signed-in user as effective user, a restrictive role, and cancellation followed by reuse. Set `DAXWRIGHT_NO_BINARY_XML=1` for compressed text (`Xpress`); never retry automatically in another format. The Desktop [`response_formats` check](../crates/dax-test/tests/desktop.py) verifies that both preserve `900719925474099.1234` exactly as currency.

Query results and replay DAX are business data. Row caps are on by default. Keep both out of logs.

### Batching experiments

On synthetic Desktop visuals, separate typed columns matched single probes in 38,907 comparisons, including 15,536 with unambiguous independent logs. Only two reached blanks had independent confirmation. JSON packing lost numeric precision. `explain` groups up to eight independently eligible occurrences at one visual core, each with its own checks and label. It keeps month lists single and discards a failed batch before retrying individually against a stable baseline. Matching only roots or final rows is insufficient.

## Command contract

Commands return JSON by default. The CLI and MCP server share one schema.
`profile` keeps only a local trace ownership record for crash recovery.

The [stdio MCP server](commands.md#register-the-mcp-server) exposes offline
`lookup` and `impact`, offline or live `check`, `test` on existing models or local DuckDB fixtures, plus `run`, `equiv`, `probe`, `explain`, `diverge`,
`why_blank` and `profile` through the CLI operations. Each live call names a Desktop port
or a service XMLA URL and model, or selects a named Rayfin semantic model connector.
Any model accessible to the signed-in user
can be queried; teams specify which to use in their own agent guidance.
Results and replay DAX return to the agent. Disable client logging. The startup
model supplies definitions and edits. `--root` can point to a separate app
folder for queries, suites and Rayfin configuration.
With a [saved schema](adr/0013-share-the-app-schema.md) instead of a folder,
offline MCP checks query text or a `.dax` file under `--root`. Cancellation
interrupts the active request without blocking other calls. The MCP response
limit shortens lookup pages or explicitly refuses oversized evidence.

| Command | Answers |
|---|---|
| `check` | What errors can be found without running this DAX? |
| `schema` | Which names and types can I save for offline query checks, and has that projection changed? |
| `lint` | Which DAX or relationships merit review under the team's rules? |
| [`format`](commands.md#format-dax) | Which model expressions or standalone queries need formatting? |
| `lookup` | Where is this table, column or measure defined in TMDL, BIM or VPAX? |
| [`lsp`](commands.md#use-the-language-server-in-an-editor) | What diagnostics, definitions and references can the editor show offline? |
| [`impact`](commands.md#trace-change-impact) | Which model objects, app queries, tests and report fields could a change affect? How much did storage grow between exports? |
| [`rename`](commands.md#rename-an-object) | Which name edits preserve bindings across TMDL and app queries, and which result names change? |
| [`library`](commands.md#share-private-functions) | Which private or DAX Lib packages does each model have, and would an update break callers or fixture tests? |
| [`generate`](commands.md#stage-measure-families-as-tmdl) | Which TMDL files would change if I staged the current measure families? |
| `run` | What does this query return? |
| `test` | Do these measures still give the expected values and meet [performance expectations](commands.md#test-performance)? |
| [`mutate`](commands.md#find-gaps-in-measure-tests) | Which changes to a measure escape the fixture assertions? |
| [`counterexample`](commands.md#search-for-a-counterexample) | Which small made-up dataset separates two expressions or violates a chosen additivity rule? |
| `equiv` | Do two measures or [whole queries](commands.md#compare-whole-queries) agree across the tested cases? |
| `probe` | What is this subexpression's value in this cell? |
| `explain` | What is the value at each step of this measure? |
| `diverge a b` | Which subexpression is the first to differ? |
| `why_blank` | Where does the blank start? |
| `profile` | How expensive is this query, and which scans cost the most? |
| `match` | Which query shapes recur in saved queries or Performance Analyzer captures, and how do their timings differ? |
| `cleanup` | Which abandoned traces did this local account remove, or which fixture model did it confirm absent? |
| `fixture` | What [shape recipe](commands.md#make-a-shape-recipe) can I generate from a VPAX, and which kept Import models are deployed or current? |

Shared rules:

- **Outcomes:** `ok`, `degraded` or `refused`, matching `dax-interact`. Exit codes are 0, 1 and 2.
- **Diagnostics:** a stable code, a source span, a message, and a fix where one is safe.
- **Node IDs:** stable for the same source text, so an agent can call `explain` and then `probe` one node.
- **Budgets:** the CLI and full MCP replies report limits and usage for engine calls. Most compact MCP replies omit them. Truncated output says so.
- **Replay:** the CLI and full MCP replies include replay DAX with engine values and any verified role or user overrides. Compact MCP replies omit replay DAX. Profiling returns measurements, not replay DAX, cells or raw events. `--details` can include storage queries.

### How edited measures are tested

Agents edit TMDL files directly. `run`, `test`, `equiv`, `profile` and the debugger then work on those edits without deploying them:

1. Compare the TMDL files with the live model.
2. Define the changed measures and functions inside the query.
3. Also define every measure that depends on them. A model measure ignores a query's version of another measure, so without this step the old definition would still be used and nothing would report it.

This preview never changes the live model. Deploy structural changes first. The
[edit comparison](../crates/dax-live/#previewing-edits) detects changes to calculated
columns, calculated tables, calculation groups and relationships, but doesn't
see every model property.

### How a probe works

The debugger starts with the **whole original query** and a cell in its result. Run that baseline first. Keep every result, sort, predicate and projected measure. A replacement can change which rows survive, their order and even whether the cell was evaluated.

Suppose `[Margin %]` looks wrong for Bikes in 2026, and the agent wants the value of `Cost` inside it:

```dax
DEFINE
    MEASURE Sales[__probe] =
        VAR Rev = [Revenue]
        VAR Cost = SUM ( Sales[Cost] )
        RETURN Cost
EVALUATE
SUMMARIZECOLUMNS (
    Product[Category],
    'Date'[Year],
    "value", [Margin %],
    "__witness", IGNORE([__probe])
)
```

The [CLI](../crates/dax-debug/) addresses one result by zero-based ordinal, output alias and typed grouping keys including subtotal flags. Decode a matrix column through its ordered axis result or verify a complete engine-sorted key-to-index mapping when the axis has no order. Never rebuild a cell as filters: one `ALLSELECTED` ratio was 0.79 in the visual and 1 with explicit filters.

Copy only the measure path under fresh names. Keep earlier variables, `CALCULATE` filters, context transition and branch conditions. Keep inline expressions inline. Add an ignored column inside `SUMMARIZECOLUMNS`, an ordinary column in row projections, and carry diagnostics through `SELECTCOLUMNS`. With `ADDMISSINGITEMS`, add a presence marker to the core. A padded cell and a skipped branch are distinct refusals, not an evaluated blank.

Follow variable demand backwards from `RETURN`. Replay a conditional use's reachability in its own context, not the initializer there. Keep period filters around their expression and evaluate lookup arguments and explicit date bounds in the caller. For a Boolean calculation filter, probe the predicate over `ALL` of its same-table row columns, retaining `KEEPFILTERS` on reconstruction. The [Desktop controls](../crates/dax-debug/src/tests/everyday.rs) compare typed values and complete predicate rows against independent queries.

Strip only diagnostic columns and compare **all** original sets, columns, row order, multiplicity and typed values, including blanks. Refuse incomplete, changed or ambiguous results and model drift. Check the root, constant sentinel and reconstruction as extra safeguards.

[Row probes](../crates/dax-debug/#inspect-rows) preserve the entire iterator table and original body, never filter to one iteration. Run one row probe at a time. Check a separate full count and re-aggregate the captured bodies. Under partial grouping even a matching maximum and count can hide a missing row. Require the source and grain checks below and compare complete typed bags before display. Refuse clipped partly grouped bags.

[Calculation items in iterators](../crates/dax-debug/#where-an-item-applies-in-an-iterator) distinguish an item wrapping the projected measure from one selected at a model call in a row. For two-argument `SUMX`, `MINX`, `MAXX`, `MEDIANX` and `AVERAGEX` over single-column `VALUES` or `DISTINCT`, expand the consumed body's references before collecting contexts. Apply arithmetic once, higher precedence outside; apply `REMOVEFILTERS` to the domain of both replays. For a new arithmetic application inside one iterator, verify the same selection, seed and reconstruction on every reached row after transition. Require complete independently checked bags. Mixed selections, group writes inside a transformed body and clipped item bags still refuse the affected step.

### What the debugger refuses

Analyze context before sending any probe. In addition to the runtime checks above:

| Refuse when | Why |
|---|---|
| A split filter or parent key can change the iterator's domain | For a direct same-table `TREATAS` pair, independently replay the selected grain with the tuple intact. At a split grain require a direct `COUNTROWS` input or a flat, filter-preserving body over both or neither key. A unique split parent in an unfiltered summary can transition as a whole with disjoint descendant keys. Otherwise [refuse just the affected step](../crates/dax-debug/#why-a-matching-maximum-is-not-enough). |
| A calculation item cannot be proved transparent or [replayed as an application](../crates/dax-debug/#calculation-items) | Check selection at the call. Keep the selection visible and expand all references in scalar captures so the item cannot apply twice. Check the transformed seed, the application and its caller. |
| The selected value, its filters or branch decision depend on a volatile function such as `RAND` | Stable siblings can still be tried. A changed original result invalidates the replay. |
| No traceable projection or context, or a required check is inconclusive | No guessing at visual calculations, lossy axis mappings or unknown argument evaluation. |

Desktop and service probes use the same rules for Import, Direct Lake, DirectQuery,
Dual and composite models. Require complete applicable metadata and compare
available model and partition versions. Missing versions and refresh markers
alone do not show model drift.

Follow the requested projection through definitions, filters and windows rather than matching a generated query template. The number of `EVALUATE`s, grouping columns, filter arguments, sort directions and words in column names are not gates. Preserve predicates, ordering and all other result sets. A matrix needs matching `SUBSTITUTEWITHINDEX` and axis ordering with all secondary keys and subtotal flags.

If the cell is missing, ambiguous, padded or truncated, do not report a value. A checked value containing an unclassified call is `degraded`, not evidence for the call's arguments. See [ADR 0009](adr/0009-probe-the-projection.md).

## Phases

The driver and the offline checker can evolve independently. Live tests, the debugger and profiling depend on the driver.

### Phase 0: settle the risky unknowns (done)

Five experiments settled the questions in "What the experiments decided". See "Sources" for what they covered.

### Phase 1: foundations

**Track A, the driver (`xmla-rs`)**

- Connect to the service and to local Desktop
- Queries with typed results, several results per request, errors with positions, cancel
- Metadata readers
- Long-running behaviour the prototype skipped: token renewal, throttling, retries, streaming large results

**Move on when:** values match Microsoft's ADOMD.NET client on a fixed query set, on both the service and Desktop, and a session outlives its first token.

**Track B, model and binder**

- `dax-tmdl`: port the lexer, syntax tree and expression code. Write error recovery ourselves, because DashCraft drops the whole file on some syntax errors.
- `dax-model`, loading from TMDL, BIM, VPAX and live metadata.
- A function catalog covering argument types, whether each function iterates, and how it changes filters
- Binding of tables, columns, measures, variables, functions and columns created inside a query

**Move on when:** `dax-tmdl` matches Microsoft's library on the 37 public models, every measure in the test models binds with no false errors, and a model loaded from TMDL equals the same model loaded live.

### Phase 2: `check`

Available offline on TMDL, [BIM and VPAX](commands.md#check-dax) or against live metadata without running the supplied DAX.
For app queries, `schema` saves visible names and types, not TMDL.
[`check --project --strict`](commands.md#check-a-dax-interact-project)
checks each selected query against its configured schema and scalar defaults.
Live checks default to [30 seconds](commands.md#check-dax). For some syntax
errors, `check` suggests a verified insertion but doesn't edit the source.
See [coverage and known gaps](../crates/dax-semantics/#checking).

- Unknown or ambiguous names, with suggestions
- Wrong argument counts and clear type errors
- Column used without a row context
- Circular measure dependencies
- Offline [language server](commands.md#use-the-language-server-in-an-editor) for model and app projects
- MCP server with `check`, model lookup and `impact`. The [impact index](commands.md#trace-change-impact) compares model properties, traces callers, suggests test cases and compares query output names. The CLI also searches PBIR report folders, shows VPAX sizes and checks storage growth limits in CI.

**Move on when:** on a set of valid and deliberately broken expressions, `check` agrees with the engine. False errors block the release. Missed errors are recorded as known gaps.

### Phase 3: `run`, `test` and `equiv`

- Batching and budgets. Live tools use the caller's access unless asked to [test as a role or user](../crates/dax-live/README.md#query-identity) with `--role` or `--as-user` (`roles` and `asUser` over MCP). Tracing does not support View As.
- Supply a Desktop port or service workspace URL and model. `fixture list` lists kept fixtures in a specified workspace, not every accessible model.
- `test --project` can inherit scalar defaults and expected output columns for `queryFile` cases, not the live target.
- Testing undeployed edits, as described in "How edited measures are tested"
- [Typed JSON cases](../crates/dax-test/#run-a-suite) beside the model: a measure and filters or a query, with scalar, table, expected error, structure or snapshot assertions. Check bindings and input types offline before authentication.
- Every case names its kind: **fixture**, using made-up rows kept in Git, or **dev model**, querying an existing development model. [Fixture management](../crates/dax-test/#fixtures-and-targets) checks typed inputs, stale schema, keys and relationships offline. Choose Desktop, hosted or [local DuckDB](../crates/dax-test/#duckdb-fixtures) independently of the fixture cases.
- [Hosted fixtures](../crates/dax-test/#hosted-fixtures) share one temporary model of constant calculated tables per invocation. Verify rows and calculated objects before cases; recover interrupted deletion with `cleanup --fixture`. These test answers, not storage performance.
- [Kept Import fixtures](../crates/dax-test/#kept-import-fixtures) generate seeded rows in Power Query for repeated service measurements. Deploy once, check freshness from the model, and explicitly rebuild or remove only owned models.
- [Shape recipes](commands.md#make-a-shape-recipe) from a VPAX keep counts and relationships, not data or DAX. [The comparison](#what-carried-over-to-a-shape-recipe) found limits even at full size.
- [Local fixtures](../crates/dax-test/#local-fixtures) use the same generator and readback in a disposable Windows Desktop project. Open without refresh, verify ownership before close or optional Bridge reload, and recover abandoned windows and projects with `cleanup --fixture`. No dev-model fallback.
- [Private snapshots](../crates/dax-test/#snapshots-and-reports): record selected values outside Git before a change and compare after
- `equiv`: compare two versions over a generated set of contexts, always including totals, blanks and single-value filters
- [Counterexamples](commands.md#search-for-a-counterexample): search seeded physical rows on DuckDB, shrink the first difference, confirm it in a temporary Power BI model and save a normal fixture test. This tests small examples, not realistic data volumes or proofs.
- Value-free summaries and JUnit, with [GitHub Actions](../crates/dax-test/examples/github.yml) and [Azure Pipelines](../crates/dax-test/examples/azure-pipelines.yml) examples for existing hosted models

`equiv` can only report "no difference found in N contexts". That is strong evidence, not proof, and the output must say so.

**Move on when:** an agent can rewrite a measure without deploying it, catch a deliberately introduced regression, including one that only shows in a dependent measure, and pass a correct rewrite, using only the CLI.

**Exit test met on synthetic Desktop data.** The [CLI control](../crates/dax-test/#reproduce-on-desktop) recorded a leaf of 22 and caller of 2. A direct regression failed both. A filtered regression left the leaf at 22 but changed the caller to 3. Both matched for the correct rewrite and for the untouched live model. This proves the edit loop, not temporary model provisioning.

### Phase 4: the debugger

Widen coverage by testing each context rule against independent engine values, including blanks and totals. Admission to a probe attempt alone does not establish child coverage.

The debugger builds on these steps:

1. **Context analysis and refusal rules** (available independently of execution)
2. **`probe`** for scalars, known table inputs and per-row children of `SUMX`, `AVERAGEX`, `MINX`, `MAXX`, `MEDIANX` or `FILTER`, including implicit Boolean filters in `CALCULATE` and `CALCULATETABLE`. [Checked row probes](../crates/dax-debug/#inspect-rows) cover conditional variable uses, up to three levels with unique parent keys, selected partly grouped inputs, unpadded matrices with a verified index and direct constructors with one uniquely identifiable expression per selected column. Deeper nesting and unknown lineage remain out.
3. **[`explain`](../crates/dax-debug/#explain-the-tree)** for a whole measure or selected subtree in one cell. Reports per-occurrence values, bounded row sets or refusals and explicit budget stops. Scalar batches run before single row probes.
4. **[`diverge`](../crates/dax-debug/#find-a-difference-or-a-blank)** combines `equiv` cell selection with paired explanations. Unchecked steps and structural gaps qualify the result.
5. **[`why_blank`](../crates/dax-debug/#find-a-difference-or-a-blank)** traces a reached blank in the selected cell.

**Move on when:** random comparison against values logged by a local engine finds no wrong value and no incomplete breakdown that wasn't refused, and `diverge` finds the planted difference in a set of broken rewrites.

**Exit test met on synthetic Desktop models.** In the [composed comparison](../crates/dax-debug/#composed-queries-against-desktop-logs), the original 958 selections went from 230 logged matches, 429 refusals and 299 unverified to **804 logged matches and 154 refusals**. A fresh seed added 403 logged matches and 76 refusals. No returned value or row bag was wrong, incomplete or unverified. Keyed logs confirmed all 299 previously unverified selections and all [229 previously native-only comparisons](../crates/dax-debug/#unsorted-axes-third-levels-and-constructors) in an overlapping subset. No native-only result counts as a log match.

[`diverge` localized all 13 original differences](../crates/dax-debug/#reproduce-the-findings) (previously 9) and four additional plants. Unsupported children and insufficient evidence still produce gaps. The exit test does not establish coverage for arbitrary models, partially grouped inputs or the service.

### Phase 5: `profile` and optimization hints

- Total, formula engine, storage engine and CPU time, scans and cache hits, with every run and the median
- The most expensive scans, with recognized columns for VertiPaq only. [Estimated scan bytes](../crates/dax-profile/#inspect-a-slow-scan) aren't the storage size of a table or column. Query plans are summarised, never returned whole: one was 658,000 characters.
- Direct warnings, starting with row-by-row callbacks, which were never answered from the cache
- [Performance expectations](commands.md#test-performance) on dev models and kept Import fixtures. Across four synthetic million-row workloads, five repetitions each on Desktop and the service with both cold and warm caches gave stable scan and callback-scan counts. Timing comparisons use a baseline from the same run and report differences within noise as inconclusive.
- Comparison of two versions of a query, or a query with one measure removed
- [Offline capture matching](commands.md#match-queries-offline) by the same versioned query IDs that `run` and `profile` report. Compare normalized text across models, not result equality.

The profiler must never report a lost measurement as a zero. `dscmd` did that in 15 of 110 runs. A run with missing events counts as failed.

An optimization hint suggests a rewrite only when `equiv` finds no difference and the median saving exceeds both series' combined ranges and the timer resolution.

**Move on when:** timings match an independent recording of the same runs, a killed run leaves a trace that `cleanup` can find and remove, and missing events always fail the run.

**[CLI and MCP profiling, CLI cleanup](../crates/dax-profile/) implemented.** Independent AMO listeners matched all seven timing and count fields on 15 service executions across five synthetic workloads. Cleanup protected a running trace and removed the exact abandoned trace after kills during startup and execution. Missing boundaries, plans, timing fields, unpaired events and discrepancies with reported work fail a run. There is no sequence number to prove the engine sent every optional event. Live DirectQuery validation remains open.

#### What carried over to a shape recipe

We exported a synthetic million-row Import model with three unmatched keys.
Two columns had 11 values each and always agreed. We made two full-size
copies: one with the defaults and one with `stream: 2` and `hotEvery: 2`
on both columns, as in the source. All three used the same Power Query
generator. This tests a distribution we knew, not one inferred from VPAX.

| Measurement | Source | Default | Edited |
|---|---:|---:|---:|
| Distinct pairs | 11 | 121 | 11 |
| Rows where both values were 1 | 545,449 | 8,265 | 545,451 |
| Column data bytes | 5,784,536 | 6,321,032 | 5,784,528 |

The copies used seed 1 instead of 4283. The different order of values
accounts for the two extra matches after editing. Each model had ten column
segments, nine hash-encoded columns, one value-encoded column and 1,144,760
dictionary bytes.

Five cold service runs per query gave these ranges. Storage query counts
and estimated result sizes agreed on all three models. Bytes are for passing
results to the formula engine, **not** bytes read from storage.

| Query | Source ms | Default ms | Edited ms | Storage queries | Estimated rows / bytes |
|---|---:|---:|---:|---:|---:|
| Sum | 0–16 | 0–17 | 0–17 | 1 | 1 / 16 |
| Sum with both filters | 0–0 | 0–17 | 0–17 | 1 | 1 / 16 |
| Distinct count | 0–17 | 0–16 | 0–17 | 0 | — |
| Grouped sum with a left join | 0–17 | 0–17 | 0–16 | 1 | 8 / 128 |
| Iterate distinct prices | 94–110 | 94–110 | 93–125 | 1 | 250,000 / 1,000,000 |
| Round each price before filtering | 234–282 | 250–281 | 250–313 | 1 with callback | 1 / 16 |
| Filter the equivalent currency range | 0–26 | 0–17 | 0–16 | 1 without callback | 1 / 16 |

The last two returned equal totals within each model. Removing the callback
won on all three, even when the default distribution missed the skew.
Short runs near timer resolution don't establish a ranking.
In a separate five-run warm comparison of part of a development model we
own and its Import copy, dictionary sizes and distinct-count scans differed.
Use a copy to try query shapes. Recheck selectivity, storage queries and
relative timings on the source before choosing a rewrite.

### Later

Kept fixtures on Desktop, incremental refresh and live Direct Lake fixtures.
Local Direct Lake semantics do not provision a lake or measure its performance.

General workspace and model discovery (`find`), live storage statistics (`stats`)
and TMDL export from a live model (`export`) are possible future commands.
Full model-level semantic diff remains open.
Comparing agent performance with and without the language server remains open.
Which CLI size, growth and report options to expose over
[MCP `impact`](https://github.com/savoy9/daxwright/issues/169) is still open.

### Not planned

Our own DAX engine, a full IDE, authoring or deploying users' own models, and a general Power BI MCP server. Temporary and kept synthetic models and an optional external compiler for local tests are in scope. A Rust port is not planned.

## Still unknown

| Question | Evidence still needed |
|---|---|
| Does a separate Read and Build account see the same metadata? | A [synthetic service read role](../crates/dax-live/README.md#read-and-build) could query measures and a function, read `INFO.VIEW` names and check the schema timestamp, but not read definitions. Repeat without workspace admin rights. |
| Who can run hosted fixtures? | Verify creation, calculation, readback and deletion under a service principal and a less privileged user. The live checks used a workspace admin. |
| How can we observe a transition that replaces only part of a grouped filter tuple? | Even a keyed table log can lose a nonwinning row while every visual result still matches. |
| What is the minimum permission for traces? | Repeat the service tests without workspace admin rights. |
| Are DirectQuery timings accurate? | Compare with independent measurements against a real source. Current DirectQuery tests use synthetic events. |
| What does the first load of Direct Lake columns cost? | Cold runs cleared cached results with the columns already in memory. |

## Testing the toolchain

- **[CI](../.github/workflows/ci.yml)** uses synthetic responses and [pinned public models](../fixtures/README.md). It needs no Power BI account. The TMDL tests compare against facts generated with Microsoft's TOM library.
- **[Live checks](../crates/dax-live/#equality-test)** are opt-in. Desktop on Windows can log subexpression values independently of the debugger. We couldn't get those logs on the service.
- **[Agent evaluation](../benchmarks/agent-eval/)** needs repeated trials with and without the tools on the same repair tasks. Offline replay checks the controls, not agent performance.

## Risks

| Risk | Response |
|---|---|
| Context analysis misses a case, so values mislead | Keep independent comparisons and deliberately broken rewrites in the local engine suite |
| The debugger refuses too many real visuals | Add general context rules and prove them with synthetic variants of those shapes |
| Microsoft changes the undocumented service calls | Isolate routing in the driver and compare against Microsoft's client |
| Microsoft supports only its own client libraries | Accept it, and compare against ADOMD.NET in tests |
| The driver's scope grows | Hold it to what daxwright needs. No MDX, model writes or remote Analysis Services at first. |
| Two repos slow down changes that touch both | Path overrides for local work, small frequent tags, and a narrow driver interface |
| Incompatible licensing | [Reuse only MIT or Apache-2.0 code](adr/0004-reuse-only-permissive-code.md) and include attribution |

## Sources

**Experiments.** The measurements above come from five experiments. Their full reports are kept outside this repo, because some describe private environments. What this project relies on is restated here and in the [decision records](adr/). They covered:

- Whether a generated query can return the true value of a subexpression
- XMLA or REST for engine access
- A Rust XMLA driver, including traces
- DAX Studio traces, benchmarking and VertiPaq
- Reusing, porting or writing a TMDL parser

**Projects and documentation:**

- [DaxParse-RS](https://github.com/savoy9/DaxParse-RS), [dax-interact](https://github.com/savoy9/dax-interact)
- [DashCraft](https://github.com/Jxck-S/dashcraft), [BIcraft](https://github.com/digorpeptra/BIcraft), [pbi_scanner](https://github.com/crazy-treyn/pbi_scanner), [DAX Studio](https://github.com/DaxStudio/DaxStudio)
- [Tabular Editor 3 DAX debugger](https://docs.tabulareditor.com/en/features/dax-debugger.html)
- [XMLA protocol specification (MS-SSAS)](https://learn.microsoft.com/openspecs/sql_server_protocols/ms-ssas/) and [XMLA endpoint documentation](https://learn.microsoft.com/power-bi/enterprise/service-premium-connect-tools)
