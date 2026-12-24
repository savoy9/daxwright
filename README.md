# daxwright

A DAX toolchain for coding agents. It helps an agent change a measure in a Power BI semantic model and know whether the change is right:

**edit → check → test → debug → profile**

People use the same tools through the same command line.

Two principles shape it:

- **The Power BI engine produces every value.** Daxwright parses, binds and generates queries. It never evaluates DAX itself.
- **Refuse rather than guess.** If a value can't be obtained faithfully, the tool says so and says why.

## Status

Early development. `check` works offline or reads metadata from Power BI. `run` executes DAX, `equiv` compares results, `probe` reads a subexpression and `explain` follows a measure step by step. `diverge` locates a difference and `why_blank` traces a blank. Engine commands accept Desktop or service targets and can preview TMDL edits. MCP is offline only.

| Crate | Purpose | State |
|---|---|---|
| `dax-tmdl` | Read TMDL files with exact source positions and recover from errors | Syntax layer works. Edits come later. |
| `dax-contract` | Share results, diagnostics and cells between CLI and MCP | [JSON Schema](crates/dax-contract/daxwright.schema.json) and [wire conventions](docs/adr/0006-shared-json-formats.md) |
| `dax-model` | Typed model for DAX binding, with file positions and diagnostics | TMDL folders |
| [`dax-live`](crates/dax-live/) | Load models and execute bounded DAX over XMLA | Power BI Desktop on Windows and the service |
| [`dax-semantics`](crates/dax-semantics/) | Bind and check DAX against a model | Function catalog, names, argument counts, some type and row-context errors, measure cycles |
| [`dax-test`](crates/dax-test/) | Test measures without deployment | Typed cases, offline fixture checks, private snapshots, generated contexts and dependent measures |
| [`dax-debug`](crates/dax-debug/) | Probe a scalar or explain a measure in a visual cell | Desktop and service models |
| `dax-cli` | Run `daxwright` | `check`, `run`, `test`, `equiv`, `probe`, `explain`, `diverge`, `why_blank` and a local MCP server for checks and model lookup |

The [roadmap](docs/roadmap.md) describes the planned crates and the order they arrive in. The [decision records](docs/adr/) explain the main choices, and the [glossary](GLOSSARY.md) defines the terms.

## Check DAX

Install with stable Rust from this checkout. Point at the `definition` folder, not a whole repository. The command reads UTF-8 `.tmdl` files recursively, including hidden model objects, and refuses links within the folder.

```powershell
cargo install --locked --path crates/dax-cli
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright check $model
daxwright check $model --expression 'SUM(Dispatch[Units])'
daxwright check $model --query 'EVALUATE { [Billed] }'
'Dispatch[Units] * Dispatch[Rate]' | daxwright check $model --expression -
```

With no flag, check the model's DAX bodies and measure dependencies. Either flag checks **only** that input against the loaded model. Use `-` to read UTF-8 from stdin. A standalone expression has no home table or current row; use `DEFINE MEASURE` or `DEFINE COLUMN` in a query to supply that context. No query runs. `dax-interact check` answers a different question: whether a query supports interactions.

Replace the folder with one live source. Use the local Desktop instance's port and your Windows sign-in, or a full XMLA workspace URL and model name with your existing `az login`. The service needs XMLA capacity and permission to read model definitions. `check` only reads metadata; it never executes the supplied DAX, changes or refreshes the model.

```powershell
daxwright check --desktop 12345 --expression 'SUM(Dispatch[Units])'
daxwright check --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' --query 'EVALUATE { [Billed] }'
```

Desktop requests compressed binary XML responses. Set `$env:DAXWRIGHT_NO_BINARY_XML = '1'`
before running a command to use compressed text XML instead. Remove the variable
to restore the default. The service always uses compressed text XML.

Live model spans identify the `object`, `property` and, where applicable, `table` in `source` (`kind: model`). Offsets are bytes within that DAX body, not a file. An unavailable versioned rowset is named in `reason` and makes an otherwise successful check `degraded`, except for calendars below level 1701 and functions below 1702. See [coverage and comparison](crates/dax-live/README.md).

Stdout is one compact [CommandResult](crates/dax-contract/daxwright.schema.json). `ok` (0) means no proven errors, not engine acceptance. `degraded` (1) reports a parser limitation as a warning and skips semantic checks for that body. `refused` (2) means errors or an input problem; read `reason` and `diagnostics`. A load error stops DAX checking, since declarations could be missing. Branch on `code`, not message text. Spans are half-open UTF-8 bytes in the original file (including BOM and CRLF) or supplied DAX. Suggestions are hints, never automatic replacements. See [coverage and missed errors](crates/dax-semantics/README.md#checking).

## Run DAX

Use the same live target as `check` and supply one query or scalar expression.
For a table expression use `--query 'EVALUATE ...'`. `-` reads UTF-8 stdin.

```powershell
daxwright run --desktop 12345 --expression '[Billed]'
daxwright run --desktop 12345 --edits $model --query 'EVALUATE { [Billed] }'
'EVALUATE Dispatch' | daxwright run --desktop 12345 --query - --max-rows 5
daxwright run --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' --expression '[Billed]' --timeout-ms 5000
```

`--edits` takes the **whole matching definition folder**, not a patch.
It applies all measure and function expression differences and their transitive
callers for this query only. It never writes or refreshes a model. Deploy
structural changes first. See [edit coverage and refusals](crates/dax-live/README.md#previewing-edits).

Stdout contains **business data and replay DAX**. Don't log it. Read
`engine.queries[0].dax` and `resultSets` together. Each row is an array
of [typed values](docs/adr/0006-shared-json-formats.md#cells-and-values)
in column order. `--expression` produces one `[value]` column.
Defaults: one request, 100 rows total (`--max-rows`), 30 seconds
(`--timeout-ms 30000`). `engine.budget` and `engine.used` report those
units. Check `truncated` even on `ok` (0). `degraded` (1) has values
and a reason. `refused` (2) has no values, even after a late engine error.

## Test as a role or user

`run`, `test`, `equiv` and the debugger commands use your own access by default. To
test a different view, add `--role <name>` once per role, `--as-user <UPN>`
once, or both. Use exact role names, not a comma-separated list.

```powershell
daxwright run --desktop 12345 --role East --role West --expression '[Total Units]'
daxwright equiv --desktop 12345 '[Total Units]' 'SUM(Dispatch[Units])' --role Viewer --as-user West@example.invalid
```

Desktop requires a role with `--as-user` and accepts fictitious users.
The service requires a real user and workspace admin rights for `--as-user`.
The signed-in caller still needs access to any required metadata.
To reproduce a result, replay `engine.queries` **with** `engine.identity.roles`
and `engine.identity.user` when present. Keep the arguments and output private.
See [verification and limits](crates/dax-live/README.md#query-identity).

## Explain a visual cell

Use `explain --desktop <port> --query <DAX|-> --cell <JSON>` for a whole
measure. Add `--node <JSON path>` to explain just that subtree. Follow
`engine.nodes` for each step's parent and either its replay column or the
reason it could not be evaluated. Check `truncated` for a budget stop.

Use `probe --desktop <port> --query <DAX|-> --cell <JSON> --node list` to find
the path to a scalar. For the service, replace `--desktop <port>` with
`--service <workspace URL> <model>`. Pass that JSON path to `--node` with the same query,
cell and optional `--edits` folder. The [example and refusal codes](crates/dax-debug/)
show how to distinguish a blank from a padded cell or a skipped branch.
This is CLI-only. Never log the result, definitions or replay text.

Use [`diverge` and `why_blank`](crates/dax-debug/#find-a-difference-or-a-blank)
for a short answer instead of a tree. Read `engine.finding` and `engine.nodes`.
A `gap` means the reported step is a checked observation, not a proven origin.

```powershell
daxwright diverge --desktop 12345 '[Total Units]+2' '[Total Units]+3' --column 'Dispatch[Depot]'
daxwright why_blank --desktop 12345 --query 'EVALUATE ROW("v",DIVIDE([Total Units],0))' --cell '{"resultSet":0,"column":"[v]","row":{}}'
```

## Compare a rewrite

Supply two scalar expressions (including measure references), or a deployed
measure and a matching edited TMDL folder. The second form also compares
affected callers, using query-scoped definitions only.

```powershell
daxwright equiv --desktop 12345 '[Total Units]' 'SUMX(Dispatch, Dispatch[Units])'
daxwright equiv --desktop 12345 '[Billed]' --edits $model --column 'Dispatch[Depot]' --column 'Dispatch[Sku]'
daxwright equiv --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' '[Billed]' '[New Bill]' --tolerance 0
```

Only `ok` (0) means **no difference found in the reported contexts**.
That is evidence, not proof. On `degraded` (1), inspect
`engine.comparison.verdict`: `different` reports a counterexample,
`inconclusive` means insufficient evidence, and a warning can qualify a
`noDifferenceFound` result. A refusal (2) has no values. Never log stdout:
it includes result rows, replay queries and possibly model definitions.
See [sampling, budgets and replay](crates/dax-test/README.md).

## Register the MCP server

Use the same installation. `daxwright mcp <TMDL folder>` speaks MCP over
stdio (2025-11-25 or 2025-06-18). Let the agent launch it. For Copilot CLI,
save this as `daxwright.json`, replacing the example folder with the absolute
path to your model's `definition` folder:

```json
{
  "mcpServers": {
    "daxwright": {
      "type": "local",
      "command": "daxwright",
      "args": ["mcp", "C:\\Reports\\Example.SemanticModel\\definition"],
      "tools": ["check", "lookup"]
    }
  }
}
```

Start `copilot --additional-mcp-config=@daxwright.json`. For another stdio
client, register the same command and arguments. Use a trusted folder:
the server reads it afresh on every call and returns definitions to the
client. Tools cannot select another folder. No engine or sign-in is needed.

| Tool | Example arguments | Result |
|---|---|---|
| `check` | `{}`, `{"expression":"[Billed]"}` or `{"query":"EVALUATE { [Billed] }"}` | Same result as the CLI. Omit both fields to check the whole model. |
| `lookup` | `{"kind":"measure","table":"Dispatch","name":"units"}` | Matching `objects` with declarations, DAX and source spans where available. |

All lookup filters are optional. `kind` is `table`, `column` or `measure`;
`table` matches a whole name and `name` a substring, both case insensitive.
An empty `objects` list means no matches. When `truncated` is true, add
the number returned to `offset` (initially 0) for the next page of up to
100. Physical columns can have a `sourceColumn` and `dataType` instead of
DAX. Lookup does not return M or SQL partition expressions.

Both tools return the shared `CommandResult` as `structuredContent` and as
compact JSON text. `isError` marks a refusal. Protocol errors such as unknown
tools or conflicting inputs are JSON-RPC errors, not DAX diagnostics.

## Related projects

- [DaxParse-RS](https://github.com/savoy9/DaxParse-RS): DAX lexing, syntax tree and syntax diagnostics
- [xmla-rs](https://github.com/savoy9/xmla-rs): the Rust XMLA driver
- [dax-interact](https://github.com/savoy9/dax-interact): rewrites visual queries for slicers and cross-filtering

## Build

You need stable Rust and read access to the private `xmla-rs` release. If Git handles your GitHub sign-in, set `CARGO_NET_GIT_FETCH_WITH_CLI=true` when fetching dependencies. After building, offline checks need no sign-in.

```sh
cargo test --workspace
cargo build -p dax-tmdl -p dax-model -p dax-semantics --target wasm32-unknown-unknown
```

Some tests need public models that are not in the repo. [fixtures/README.md](fixtures/README.md) explains how to fetch and run them.

The [agent evaluation](benchmarks/agent-eval/) tests measure repairs on a synthetic model. Its offline replay needs only Python.

## License

[MIT](LICENSE)
