# Rayfin table queries

1. Keep the original query. Check each `EVALUATE` with MCP `check` and `queryFile`
   or `daxwright check model --file app/override.dax`. Bind `@n` via `parameters`
   (CLI `--parameters`), e.g. `{"n":{"kind":"integer","value":"5"}}`.
2. CLI only: `daxwright check --project --strict` uses `dax-interact.config.json`.
   `schema` saves live metadata or checks drift. Saved schemas verify visible names only.
3. CLI only: `daxwright lint --file app` flags risky queries.
   `daxwright format app --check` previews differences (exit 1).
   Without that flag, formatting edits files in place, including TMDL.
4. MCP `impact` with `{"git":"HEAD","queries":["app"]}` or
   `daxwright impact model --git HEAD --queries app` finds changed
   headers. Compare folders with `--against` and `--against-queries` instead.
   Check app bindings for lost names.
5. `run` the query. Use `target: {"rayfin":"sales"}` only for an explicitly
   chosen semantic model connector in `rayfin/rayfin.yml`. Compare rewrites
   with whole-query `equiv` (MCP `queries: true`, `leftFile`, `rightFile`, `parameterSets`; CLI `--file` and
   `--compare-file`). Check labels, types, grain, duplicates and ordering.
   This compares live results, not local TMDL edits.
