# Change or rename a model object

For shared functions or measure templates, check `library status` across models. Preview
`library install` or `library update` with the trusted source and `--queries`.
For DAX Lib use `daxlib:<id>@<exact-version>` and repeat with `--git <commit>`
from a trusted preview. Use `library status --check-updates` to look for newer releases.
Private `daxlibDependencies` need matching installed releases or explicit `--daxlib main`.
Review local edits, `measureChanges`, callers and fixture results before `--write`. On exit 1,
check `written`: existing diagnostics can remain after a write. Commit
`daxwright.lock.json` and any `daxwright.templates.json` beside `definition/`
in PBIP, with any changed `functions.tmdl`.

1. Before editing, find callers and tests:
   `daxwright impact model '[Total]' --queries app --suite suite.json`.
   MCP `impact`: `{"object":"[Total]","queries":["app"],"suites":["suite.json"]}`.
   Read `scope` and gaps. For `truncated`, retry with `full:true` or CLI JSON.
   Add `reports` (PBIR folders) and `stats` (one VPAX path) relative to the MCP root,
   or repeat `--reports` and use `--stats` once in the CLI. Check `reports[].notAnalysed`
   before claiming no references.
   CLI-only CI gate: `daxwright impact current.vpax --against old.vpax --max-growth-bytes 1048576`;
   both excess growth and unknown sizes fail.
   Use `--format summary` for review, JSON for full lists.
2. With `measure-families.json`, rename in the recipe, source and callers
   together. Otherwise preview first (CLI only):
   `daxwright rename model '[Total]' 'Net' --queries app --suite suite.json`.
   Review `queryOutputs` before adding `--write` to an `ok` plan. Check
   `written` even on `degraded`. Update suite JSON and app consumers separately.
3. `check` the model and affected queries. Rerun `test` with edits, asserting
   new values for intentional changes.
4. For rewrites, compare two scalars or a deployed measure against edits
   with live `equiv` (MCP `left` and `edits: true`, no `right`). Report
   agreement only for tested totals and filters.
