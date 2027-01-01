# Write model DAX

1. `lookup` finds tables, columns and measures. Read function signatures and
   calculation group selection rules in TMDL. For generated measures, edit
   `measure-families.json` beside `definition/` (inside other TMDL folders). `${base}` inserts a measure
   reference; `${variant:PY}` refers to a sibling. Check expands them in memory.
   For a library family, select `template` and `bases` and bind each
   `${column:date}` as `"columns":{"date":{"table":"Dates","column":"Day"}}`.
   Change shared variants in the package, not the installed copy.
   For deployment, preview `daxwright generate model --output stage`, then
   `--write`. Use `--check` in CI. Deploy the staged `.SemanticModel` item
   (standalone TMDL: `stage/definition`). Keep it outside the source's Fabric Git sync folder.
2. Check all callers after saving: `daxwright check model` or MCP `check` with `{}`.
   `external-reference` means `daxwright.external.json` supplied a deploy-time
   name, not a definition. Recheck the generated model with `--strict` or `strict: true`.
   Without TMDL, live `check` sees deployed metadata.
3. Lint separately: `daxwright lint model` or folder `check` with `lint: true`.
   Opt into team conventions and iterator limits in `daxlint.yaml` (`lint model --init`).
   `lint model --stats deployed.vpax` uses dated counts for exact name matches;
   missing statistics mean not evaluated, not zero.
   Preview `daxwright lint model --fix` (optionally `--file app` for queries
   or `--rule unqualified-column`). Review `edits` before adding `--write`.
   CLI `check` and `lint` offer `--format summary` for locations, `sarif`
   for code scanning and `azure` for Azure Pipelines.
4. `run` totals, details and function callers. Preview measure/function edits
   with `--edits model` or `edits: true`. Test calculation groups on a model
   containing the change, with and without a selection.
