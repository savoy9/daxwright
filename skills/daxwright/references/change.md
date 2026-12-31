# Change or rename a model object

1. Before editing, find callers and tests (CLI only):
   `daxwright impact model '[Total]' --queries app --suite suite.json`.
   Use `--format summary` for review, JSON for full lists. With MCP alone,
   inspect source and run the broader suite.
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
