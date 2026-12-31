---
name: daxwright
description: Use Daxwright to write, change, rename, check, test, debug or profile Power BI DAX. Covers measures, calculation groups and model functions in TMDL, and table queries in .dax files for Rayfin apps.
---

# Daxwright

Use the connected MCP tools or the `daxwright` CLI. Inspect the advertised
tools or run `daxwright --help` and `daxwright check --help` (substitute the
command). Names below work on both unless marked CLI only. For input shapes
see the [command reference](https://github.com/savoy9/daxwright/blob/main/docs/commands.md).
If a step is unavailable, do the remaining checks and say what is unverified.

- **Offline:** replace `model` in CLI examples with one model's TMDL
  `definition` folder. MCP uses its startup folder; send DAX text, not paths.
  `daxwright mcp --offline model`
  exposes `check` and `lookup`; starting offline with a saved schema instead
  exposes only query `check`.
- **Live:** use the same model, identity, parameters and edits across replays.
  Supply `target` on each MCP call: `{desktop: port}` (Windows sign-in) or
  `{workspace: XMLA_URL, model: name}` (service, existing `az login`).
  CLI equivalents: `--desktop PORT` or `--service URL MODEL`. Without local
  TMDL use live `check` for metadata, not `lookup`. Keep live results,
  definitions and replay DAX out of logs, issues and commits.

## Read every result

Read JSON `status`, not just MCP `isError`: **neither `degraded` nor `refused`
is a pass**. Report the scope, any gaps and what you reran.

- `ok` (exit 0): inspect `truncated`, coverage and skipped cases before
  relying on the answer. A static check says nothing about values.
- `degraded` (1): read `reason`, diagnostic codes and the tool's findings.
  Investigate partial coverage, failed assertions or a counterexample.
- `refused` (2): stop that inference. Correct the input, access or budget
  problem and retry, or report the blocker. Treat transport errors likewise.

## Write a measure, calculation item or function

1. Use `lookup` for table, column and measure definitions. Read function
   signatures and calculation group selection rules in TMDL.
2. Use `check` on a standalone scalar draft, then the **whole** saved model
   (`daxwright check model` or folder MCP `check` with `{}`). Checking
   one body misses callers. For conventions, run `daxwright lint model`
   or a separate folder `check` with `lint: true`.
3. Use `run` for values. Exercise totals and detail rows, functions through
   callers, and calculation groups with and without a selection. Preview
   supported measure/function edits without deploying via `--edits model`
   or `edits: true` (whole matching folder). For calculation group changes,
   test on a model containing the change; deployed values alone don't verify it.

## Change or rename an existing object

1. **Before editing** (CLI only): `daxwright impact model '[Total]' --queries app --suite suite.json`.
   Substitute the object and include relevant query folders and suites when
   present. Inspect scope, callers and suggested tests. Use `--format summary`
   for a short Markdown review, default JSON for the full lists. With MCP
   alone, inspect available source and run the broader suite; impact is unknown.
2. **Rename** (CLI only): preview `daxwright rename model '[Total]' 'Net' --queries app --suite suite.json`.
   Only add `--write` after an `ok` preview and review of edits and
   `queryOutputs`. Check `written` even on `degraded`;
   update suite JSON and app consumers separately. MCP has no checked rename.
3. **After editing:** recheck the model and affected queries, then rerun tests.
   For a behavior-preserving rewrite use live `equiv` on two scalars or a
   deployed measure vs edits (`left` plus `edits: true`, omit `right`).
   Include representative filters and totals. On `ok`, report "no difference
   found" only for tested contexts. Otherwise inspect the verdict for a
   counterexample or insufficient coverage. For intentional changes assert
   the new values.

## Write or change a Rayfin query

1. Keep the original `EVALUATE` query. Use `daxwright check model --file app/override.dax`
   (or pass a folder) or MCP `check` with `query` per file. Bind `@n` with typed `parameters`
   (CLI `--parameters`) such as `{"n":{"kind":"integer","value":"5"}}`,
   not interpolation.
   With `dax-interact.config.json` use `daxwright check --project --strict`
   (CLI only).
   A saved schema checks visible names only, even on `ok`.
2. CLI only: `schema` captures live metadata or checks drift. Use
   `daxwright lint --file app` for query files. Preview formatting with
   `daxwright format app --check` (exit 1 means differences); without the
   flag it edits files in place, including TMDL.
3. CLI only: `daxwright impact model --git HEAD --queries app` checks
   changed headers offline. For folders use `--against` and `--against-queries`
   instead. Check exact output names against app bindings.
4. `run` the query. For a rewrite use whole-query `equiv` (MCP `queries: true`,
   `left`, `right`, `parameterSets`; CLI `--file` and `--compare-file`).
   Check column order, labels, types, grain, duplicates and ordering across
   parameter sets. This compares results, not local TMDL edits.

## Wrong, blank or slow result

- Reproduce with `run` on the original query. Identify one `cell` by zero-based
  result set, exact column label and typed row keys including subtotal flags.
  Use `why_blank` for a blank, `explain` for the tree, or `probe` with
  `node: "list"` then one returned path. For a scalar `equiv` mismatch,
  repeat the pair with `diverge`. A replay gap isn't a proven cause.
- Use `match` (CLI only) to group captures by query text, not values.
  Use `profile` to rank costly outputs, then compare warm runs. Check
  `savingAboveNoise` and verify results separately with `equiv`. Clearing
  cache affects everyone on the model.

## Add regression tests

Use `test` with expected values or table structure. `daxwright test suite.json --model model --check`
only checks the suite offline. Run the cases and inspect `tests.source`,
injected definitions, failures and `notRun`. Live `--model` alone tests
deployed definitions; use `--edits` to preview. MCP accepts inline suites
or filenames directly in the startup folder. Synthetic DuckDB fixtures need
no sign-in (normal MCP `target.duckdb` with TMDL, or CLI `--target duckdb`
with `--fixtures`); confirm behavior in Power BI. For a large model,
`"partial": true` in fixture data defaults omitted tables to empty and
columns to blank. Inspect `tests.fixtureDefaults.referencedBy` even on `ok`.
CLI only: snapshots and Power BI fixture setup via `test` (hosted fixtures
write temporary models), `fixture` for kept synthetic models, `cleanup`
for interrupted traces or temporary fixtures.
