# Write model DAX

1. `lookup` finds tables, columns and measures. Read function signatures and
   calculation group selection rules in TMDL. For generated measures, edit
   `measure-families.json` beside `definition/` (inside other TMDL folders). `${base}` inserts a measure
   reference; `${variant:PY}` refers to a sibling. Check expands them in memory.
   For deployment, preview `daxwright generate model --output stage`, then
   `--write`. Use `--check` in CI. Deploy `stage/definition`, never edit it.
2. Check all callers after saving: `daxwright check model` or MCP `check` with `{}`.
   Without TMDL, live `check` sees deployed metadata.
3. Lint separately: `daxwright lint model` or folder `check` with `lint: true`.
   CLI `check` and `lint` offer `--format summary` for locations, `sarif`
   for code scanning and `azure` for Azure Pipelines.
4. `run` totals, details and function callers. Preview measure/function edits
   with `--edits model` or `edits: true`. Test calculation groups on a model
   containing the change, with and without a selection.
