# Tests and fixtures

1. Assert values or table structure. `daxwright test suite.json --model model --check`
   checks but doesn't run cases. MCP `test` takes inline suites or startup-folder filenames.
2. Live `--model` uses deployed definitions; preview with `--edits` or MCP `edits: true`.
   For synthetic rows without sign-in use `--target duckdb` with `--fixtures`
   or normal TMDL MCP `target.duckdb`. Confirm answers in Power BI.
3. Check `tests.source`, injected definitions, failures and `notRun`.
   With `"partial": true` in fixture data, omitted tables are empty and
   omitted columns blank. Inspect `tests.fixtureDefaults.referencedBy` even on `ok`.

On representative dev or kept models, add `"performance":{"cache":"warm","maxScans":3,"maxCallbackScans":0}`
beside `expect`. With edits, `"noSlowerThan":"deployed"` compares medians.
Tracing needs permission. Inconclusive is not a pass. Cold requires CLI
`--clear-cache` and affects everyone on the model.

CLI only: `test` supports snapshots and Power BI fixtures (hosted writes a
temporary model). Use `fixture` for kept synthetic models and `cleanup` for
interrupted temporary fixtures.

For scale, preview `daxwright fixture generate model.vpax --scale 0.1`.
`--write recipe.json` creates a new kept Import recipe. Fill missing facts,
choose `stream` and `hotEvery`, and compare profiles on both models.
Never infer timings from counts or share the VPAX.

To find missing cases, use CLI `mutate` with `--measure`, `--suite`, `--fixtures`
and `--target duckdb`. Check `tests.cases` for skipped assertions first.
Use `survivedDifferent` to design a case from the reported context and values.
Confirm in Power BI and rerun until that edit is `caught`. `survivedNoDifferenceFound`
isn't proof of equivalence; inspect `notRun` and `omitted` before trusting coverage.

For missing **data**, run CLI `counterexample definition '[Old]' '[New]' --seed 1`
or use `--additive-over 'Sales[Ticket]'` instead of the second measure when
the total should add up. Confirm in Power BI with `--confirm local`. Check
`verdict` and `skipped`; only `confirmed` reproduces both values. Ask which
version is right before using `--expect left|right --write <new folder>`.
For date shifts and running totals, inspect the day, month or partial-year
filter and sparse facts. `fixtures.calendars` restores full years on replay.
