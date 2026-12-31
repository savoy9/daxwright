# Investigate a result

Reproduce with `run` on the original query, parameters and edits. For one
`cell`, use the zero-based result set, exact column label and typed row keys,
including subtotal flags.

- **Blank:** use `why_blank` on the cell or a scalar step.
- **Wrong value:** use `explain` for the tree or `probe` with `node: "list"`
  then one path. Inside a function, `bindings` shows arguments; probe the
  parameter use for its value.
- **Scalar mismatch:** repeat the `equiv` pair with `diverge`. A replay gap
  isn't a proven cause.
- **Slow:** `match` (CLI only) groups captures by text, not values. Use
  `profile` to rank outputs and compare warm runs. Check `savingAboveNoise`;
  verify results separately with `equiv`. Clearing cache affects everyone.
  Use CLI `cleanup` for interrupted traces.
