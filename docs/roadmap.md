# Daxwright and xmla-rs: roadmap and plan

Status: revised 2026-12-21 after the phase 0 experiments. **`daxwright`** is the DAX toolchain. **`xmla-rs`** is the Rust XMLA driver it runs on. Both start as private repos.

## Goal

Give coding agents a reliable way to change DAX in a Power BI semantic model: edit a measure, check it against the model, test it, find out why a value is wrong, and see what it costs to run. People use the same tools through the same CLI.

The loop we are building for:

**edit → check → test → debug → profile**

Testing matters most. Without it, an agent cannot show that a rewrite kept the results the same.

Two principles shape everything else:

- **The Power BI engine produces every value.** We parse, bind and generate queries. We do not evaluate DAX ourselves.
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
| **DaxParse-RS** | Lexing, lossless syntax tree, syntax diagnostics, references, text rewriting | Models, evaluation |
| **xmla-rs** (new) | Connecting to a model: sign-in, queries, cancel, raw metadata, traces | DAX meaning, models, anything that interprets results |
| **daxwright** (new) | Model loading, binding, context analysis, tests, debugger, profiler | Syntax features, the XMLA protocol, interaction rewriting |
| **dax-interact** | Rewriting visual queries for slicers and cross-filtering | General semantics, running queries |

Syntax-only requests go to DaxParse-RS. Its open issues already cover several things this project wants: [#3 dependency and complexity analysis](https://github.com/savoy9/DaxParse-RS/issues/3), [#4 actionable diagnostics](https://github.com/savoy9/DaxParse-RS/issues/4), [#7 a syntax CLI](https://github.com/savoy9/DaxParse-RS/issues/7) and [#9 editor primitives and safe rename](https://github.com/savoy9/DaxParse-RS/issues/9). A formatter would belong there too.

`dax-interact` stays independent. It can adopt the shared semantics crate once that crate is stable, and nothing here depends on it doing so.

## Repo layout

### `xmla-rs`

One library crate plus a small command-line example for trying connections. The crate has the same name as the repo, and is unclaimed on crates.io.

It returns typed rows, metadata rowsets and trace events, and leaves their meaning to the caller. That boundary keeps it useful to other Rust projects.

### `daxwright`

A Rust workspace:

| Crate | Purpose |
|---|---|
| `dax-tmdl` | TMDL reading and editing, ported from DashCraft with attribution. |
| `dax-contract` | Rust types and [JSON Schema](../crates/dax-contract/daxwright.schema.json) shared by the CLI and MCP server. |
| `dax-model` | Typed model: tables, columns, measures, relationships, calculation groups, functions. Includes the TMDL loader. BIM follows. |
| `dax-live` | Read the same typed model over XMLA, keeping engine I/O out of `dax-model`. |
| `dax-semantics` | Function catalog, name binding, types, row and filter context at each expression. |
| `dax-test` | Measure tests, snapshots, equivalence comparison. |
| `dax-debug` | Probe generation and refusal rules, `probe`, `explain`, `diverge`, `why_blank`. |
| `dax-profile` | Timings, scans and cache use, worked out from trace events. |
| `dax-cli` | The `daxwright` binary with every command, the MCP server over the same operations, and the REST helper. |

`dax-tmdl`, `dax-model` and `dax-semantics` do no I/O, so `dax-interact` could later use them in WASM.

### How the repos fit together

- `daxwright` pins release tags of `xmla-rs` and of `dax-core` from DaxParse-RS.
- A change that spans both new repos lands in `xmla-rs` first, gets a tag, and then `daxwright` updates its pin. For local work, a Cargo path override avoids waiting for a tag.
- While `xmla-rs` is private, `daxwright`'s CI needs a read-only deploy key to fetch it.
- `daxwright` reaches the engine through its own small interface, so the .NET helper or recorded responses can stand in for the driver.

**Optional .NET helper.** The [helper](../helper/) uses TOM to rewrite complete TMDL and manage Desktop and hosted fixture models. Rust keeps validation, query planning, execution, comparison and reporting. Offline checks and existing-model tests need no .NET. Planned uses include TMDL export, VertiPaq storage statistics through the MIT-licensed VertiPaq Analyzer library and a fallback if a service change breaks the Rust driver.

## Engine access

| Route | Works with | Use |
|---|---|---|
| **XMLA from Rust, service** | Premium, Fabric and Embedded capacity | Queries, metadata, traces |
| **XMLA from Rust, local** | Power BI Desktop on Windows, using your Windows sign-in | Queries and metadata. Local traces are untested |
| **REST** | The service | Finding workspaces and models, deleting a verified fixture by ID |
| **.NET helper** (optional) | Desktop and hosted fixtures | Fixture generation and lifetime; export, storage statistics and fallback planned |

- **Plain Pro workspaces are out of scope** for engine commands, because Microsoft's documentation says XMLA needs a capacity. `check` still works on their TMDL files. PPU is untested.
- **Finding the service address is the driver's main risk.** It takes three calls that we did not find in Microsoft's protocol specification. They are isolated in one module, covered by a scheduled live test, and backed by the .NET helper.
- **Sign-in** starts with your existing `az` login. Tokens stay in memory.
- **Encoding:** Desktop and the service default to compressed binary XML (`SxXpress`). Service checks covered Discover, the signed-in user as effective user, a restrictive role, and cancellation followed by reuse. Set `DAXWRIGHT_NO_BINARY_XML=1` for compressed text (`Xpress`); never retry automatically in another format. The Desktop [`response_formats` check](../crates/dax-test/tests/desktop.py) verifies that both preserve `900719925474099.1234` exactly as currency.

Query results contain real business data. Row caps are on by default and results are never logged.

### Batching experiments

On synthetic Desktop visuals, separate typed columns matched single probes in 38,907 comparisons, including 15,536 with unambiguous independent logs. Only two reached blanks had independent confirmation. JSON packing lost numeric precision. `explain` groups up to eight independently eligible occurrences at one visual core, each with its own checks and label. It keeps month lists single and discards a failed batch before retrying individually against a stable baseline. Matching only roots or final rows is insufficient.

## Command contract

Commands return compact JSON. The CLI and MCP server share one schema.
`profile` keeps only a local trace ownership record for crash recovery.

The [stdio MCP server](../README.md#register-the-mcp-server) exposes offline
`check` and `lookup`, plus `run`, `equiv`, `probe`, `explain`, `diverge` and
`why_blank` through the CLI operations. Each live call names a Desktop port
or a service XMLA URL and model. Any model accessible to the signed-in user
can be queried; teams specify which to use in their own agent guidance.
Results and replay DAX return to the agent, never to a log. Only the startup
folder can supply offline definitions or query-scoped edits. Cancellation
interrupts the active request without blocking other calls. The MCP response
limit shortens lookup pages or explicitly refuses oversized evidence.

| Command | Answers |
|---|---|
| `find` | Which workspaces and models can I reach? |
| `check` | Is this DAX valid against this model? |
| `run` | What does this query return? |
| `test` | Do these measures still give the expected values? |
| `equiv a b` | Do two measures agree across a set of filter contexts? |
| `probe` | What is this subexpression's value in this cell? |
| `explain` | What is the value at each step of this measure? |
| `diverge a b` | Which subexpression is the first to differ? |
| `why_blank` | Where does the blank start? |
| `profile` | How expensive is this query, and which scans cost the most? |
| `cleanup` | Which abandoned traces did this local account remove, or which fixture model did it confirm absent? |
| `stats` | Which tables and columns use the most storage? (needs the .NET helper) |
| `export` | What is the TMDL of this live model? (needs the .NET helper) |

Shared rules:

- **Outcomes:** `ok`, `degraded` or `refused`, matching `dax-interact`. Exit codes are 0, 1 and 2.
- **Diagnostics:** a stable code, a source span, a message, and a fix where one is safe.
- **Node IDs:** stable for the same source text, so an agent can call `explain` and then `probe` one node.
- **Budgets:** every engine command has limits on queries, rows and time, and reports what it used. Truncated output says so.
- **Replay:** engine result values come with the exact DAX query and any verified role or user overrides. Profiling returns measurements, never DAX, cells or raw events.

`dax-interact` also has a `check` command, which tests whether a query supports interactions. The docs need to keep the two apart.

### How edited measures are tested

Agents edit TMDL files directly. `run`, `test`, `equiv`, `profile` and the debugger then work on those edits without deploying them:

1. Compare the TMDL files with the live model.
2. Define the changed measures and functions inside the query.
3. Also define every measure that depends on them. A model measure ignores a query's version of another measure, so without this step the old definition would still be used and nothing would report it.

The live model is never changed. Edits to calculated columns, calculated tables, calculation groups, relationships or anything else that a query can't safely redefine are refused, with a message that the change must be deployed first.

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

[Calculation items in iterators](../crates/dax-debug/#where-an-item-applies-in-an-iterator) distinguish an item wrapping the projected measure from one selected at a model call in a row. For `SUMX`, `MAXX` and `AVERAGEX` over single-column `VALUES` or `DISTINCT`, expand the consumed body's references before collecting contexts. Apply arithmetic once, higher precedence outside; apply `REMOVEFILTERS` to the domain of both replays. For a new arithmetic application inside one iterator, verify the same selection, seed and reconstruction on every reached row after transition. Require complete independently checked bags. Mixed selections, group writes inside a transformed body and clipped item bags still refuse the affected step.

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

Phase 1 has two tracks that can run side by side. After that, phases are in dependency order, except that profiling needs only the driver and could move earlier.

### Phase 0: settle the risky unknowns (done)

Five experiments settled the questions in "What the experiments decided". See "Sources" for what they covered.

### Phase 1: foundations

**Track A, the driver (`xmla-rs`)**

- Connect to the service and to local Desktop
- Queries with typed results, several results per request, errors with positions, cancel
- Metadata readers
- Long-running behaviour the prototype skipped: token renewal, throttling, retries, streaming large results

**Move on when:** values match Microsoft's ADOMD.NET client on a fixed query set, on both the service and Desktop, and a session outlives its first token. `xmla-rs` then gets its first tag. Traces follow in a later tag, before phase 5.

**Track B, model and binder**

- `dax-tmdl`: port the lexer, syntax tree and expression code. Write error recovery ourselves, because DashCraft drops the whole file on some syntax errors.
- `dax-model`, loading from TMDL and from live metadata. BIM follows.
- A function catalog covering argument types, whether each function iterates, and how it changes filters
- Binding of tables, columns, measures, variables, functions and columns created inside a query

**Move on when:** `dax-tmdl` matches Microsoft's library on the 37 public models, every measure in the test models binds with no false errors, and a model loaded from TMDL equals the same model loaded live.

### Phase 2: `check`

The first release an agent can use. On TMDL files it needs no engine access.

- Unknown or ambiguous names, with suggestions
- Wrong argument counts and clear type errors
- Column used without a row context
- Circular measure dependencies
- MCP server with `check` and model lookup

**Move on when:** on a set of valid and deliberately broken expressions, `check` agrees with the engine. False errors block the release. Missed errors are recorded as known gaps.

### Phase 3: `run`, `test` and `equiv`

- Batching and budgets. All live tools use the caller's access unless asked to [test as a role or user](../crates/dax-live/README.md#query-identity) with `--role` or `--as-user` (`roles` and `asUser` over MCP).
- `find`, the REST helper (planned; supply the target explicitly today)
- Testing undeployed edits, as described in "How edited measures are tested"
- [Typed JSON cases](../crates/dax-test/#run-a-suite) beside the model: a measure and filters or a query, with scalar, table, expected error, structure or snapshot assertions. Check bindings and input types offline before authentication.
- Every case names its kind: **fixture**, using made-up rows kept in Git, or **dev model**, querying an existing development model. [Fixture management](../crates/dax-test/#fixtures-and-targets) checks typed inputs, stale schema, keys and relationships offline. The target (local Desktop or hosted workspace) is configurable independently of the cases.
- [Hosted fixtures](../crates/dax-test/#hosted-fixtures) share one temporary model of constant calculated tables per invocation. Verify rows and calculated objects before cases; recover interrupted deletion with `cleanup --fixture`. These test answers, not storage performance.
- [Local fixtures](../crates/dax-test/#local-fixtures) use the same generator and readback in a disposable Windows Desktop project. Open without refresh, verify ownership before close or optional Bridge reload, and recover abandoned windows and projects with `cleanup --fixture`. No dev-model fallback.
- [Private snapshots](../crates/dax-test/#snapshots-and-reports): record selected values outside Git before a change and compare after
- `equiv`: compare two versions over a generated set of contexts, always including totals, blanks and single-value filters
- Value-free summaries and JUnit, with [GitHub Actions](../crates/dax-test/examples/github.yml) and [Azure Pipelines](../crates/dax-test/examples/azure-pipelines.yml) examples for existing hosted models

`equiv` can only report "no difference found in N contexts". That is strong evidence, not proof, and the output must say so.

**Move on when:** an agent can rewrite a measure without deploying it, catch a deliberately introduced regression, including one that only shows in a dependent measure, and pass a correct rewrite, using only the CLI.

**Exit test met on synthetic Desktop data.** The [CLI control](../crates/dax-test/#reproduce-on-desktop) recorded a leaf of 22 and caller of 2. A direct regression failed both. A filtered regression left the leaf at 22 but changed the caller to 3. Both matched for the correct rewrite and for the untouched live model. This proves the edit loop, not temporary model provisioning.

### Phase 4: the debugger

Widen coverage by testing each context rule against independent engine values, including blanks and totals. Admission to a probe attempt alone does not establish child coverage.

Then ship in this order:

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
- The most expensive scans, with the columns they read. Query plans are summarised, never returned whole: one was 658,000 characters.
- Direct warnings, starting with row-by-row callbacks, which were never answered from the cache
- Comparison of two versions of a query, or a query with one measure removed
- `stats` and `export`, through the .NET helper

The profiler must never report a lost measurement as a zero. `dscmd` did that in 15 of 110 runs. A run with missing events counts as failed.

An optimization hint suggests a rewrite only when `equiv` finds no difference and the median saving exceeds both series' combined ranges and the timer resolution.

**Move on when:** timings match an independent recording of the same runs, a killed run leaves a trace that `cleanup` can find and remove, and missing events always fail the run.

**[CLI profiling and cleanup](../crates/dax-profile/) implemented.** Independent AMO listeners matched all seven timing and count fields on 15 service executions across five synthetic workloads. Cleanup protected a running trace and removed the exact abandoned trace after kills during startup and execution. Missing boundaries, plans, timing fields, unpaired events and discrepancies with reported work fail a run. There is no sequence number to prove the engine sent every optional event. Live DirectQuery validation, MCP profiling and the .NET helper remain open.

### Later

Language server, best-practice linting beyond correctness, model-wide safe rename, model-level semantic diff, our own TMDL export without .NET, local Desktop traces.

### Not planned

Our own DAX engine, a full IDE, authoring or deploying users' own models, and a general Power BI MCP server. Temporary models owned by a fixture run are in scope.

## Still unknown

| Question | Why it matters | When to answer it |
|---|---|---|
| What can a user with only Build permission do? | The documentation says they can query but not read model metadata. If so, live `check` and `debug` won't work for them without the TMDL files. | Early in phase 1 |
| How can we observe a transition that replaces only part of a grouped filter tuple without materializing the iterator? | Even a keyed table log can lose a nonwinning row while every visual result still matches | Phase 4 |
| What is the minimum permission for traces? | All testing was as a workspace admin | Before phase 5 |
| What does the first load of Direct Lake columns cost? | Our "cold" runs only cleared cached results. The columns were already in memory. | Phase 5 |

## Testing the toolchain

- **Both repos** run their own offline and live tests. The driver's compare with ADOMD.NET; daxwright's check the commands.
- **Offline:** recorded engine responses from a synthetic model, so ordinary CI needs no tenant. Nothing recorded from a work tenant goes in the repo.
- **Live service:** a scheduled or manual run against one Fabric model.
- **Live Desktop:** a manual run on Windows. This is the debugger's strongest test, because a local engine can log the true value of each subexpression and the service didn't return those logs.
- **TMDL:** public models, compared with Microsoft's library. That library is proprietary, so we use it only in tests.
- **Test models:** a small synthetic model for tricky semantics, starting from the one built for the probe experiment, plus SpaceParts for realistic size.
- **Agent evaluation:** a fixed set of broken-measure tasks, run with and without the tools. This shows whether the output helps agents, not just whether it is correct.

## Risks

| Risk | Response |
|---|---|
| Context analysis misses a case, so values mislead | Keep independent comparisons and deliberately broken rewrites in the local engine suite |
| The debugger refuses too many real visuals | Add general context rules and prove them with synthetic variants of those shapes |
| Microsoft changes the undocumented service calls | One isolated module, a scheduled live test, and the .NET helper as fallback |
| Microsoft supports only its own client libraries | Accept it, and compare against ADOMD.NET in tests |
| The driver's scope grows | Hold it to what daxwright needs. No MDX, model writes or remote Analysis Services at first. |
| Two repos slow down changes that touch both | Path overrides for local work, small frequent tags, and a narrow driver interface |
| BIcraft or DashCraft adds the same features | Focus on real-engine values; they use their own engines, which can differ from Power BI |
| License contamination | Only reuse MIT or Apache-2.0 code. Don't copy from DAX Studio (Ms-RL), `streamline-studio` (MS-PL), `xmla-ssas-rs` (MPL-2.0), `dax-rs` (AGPL-3.0), Semanticus (Elastic License 2.0) or anything based on decompiled code. |

## Decisions

**Settled**

- XMLA for engine access, with REST for discovery and [owned fixture deletion](adr/0010-disconnected-fixture-models.md)
- A new Rust XMLA driver
- Port DashCraft's TMDL syntax layer
- Names: `daxwright` for the toolchain and `xmla-rs` for the driver, each in its own repo
- Both private for now, with the MIT license in place for when they open
- All changes land through pull requests that merge once CI passes, with no human review during the alpha
- Edited measures are tested by defining them in the query, not by deploying them
- Tests use fixtures in git or real data in a deployed dev model, and each test says which
- The debugger comes before the profiler, unless most real visuals turn out to be refused
- TMDL export from a live model extends the optional .NET helper in phase 5
- The TMDL parser bundled in Microsoft's VS Code extension may be read for reference, but no code is copied from it

**How merging works.** GitHub doesn't offer auto-merge or branch protection for private repos on a free account. Until that changes, the session that opens a pull request waits for CI and merges it. Nothing on GitHub enforces the rule.

**Before either repo goes public:** check the names for trademark conflicts, and check the history for anything recorded from a work tenant.

## First work items

| # | Repo | Work | Depends on |
|---|---|---|---|
| 1 | Both | Create the repos: CI, license, `README`, `AGENTS.md`, and decision records for the choices above. `daxwright` also gets a `GLOSSARY.md`. | |
| 2 | `xmla-rs` | Turn the prototype into the driver, starting with connect and query. Test a Build-only user as soon as it connects. | 1 |
| 3 | `daxwright` | Port the TMDL syntax layer and set up the comparison with Microsoft's library. | 1 |
| 4 | `daxwright` | Define the shared JSON formats for results, diagnostics, and a query plus a cell. | 1 |
| 5 | `daxwright` | Build the `dax-model` types and the TMDL loader, then the live loader. | 3; the live loader also needs 2 |
| 6 | `daxwright` | Build the function catalog and binder. | 5, TMDL loader only |
| 7 | `daxwright` | Ship `check` in the CLI, then over MCP. | 4, 6 |

The driver never blocks `check`, because `check` works from TMDL files.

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
