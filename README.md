# daxwright

A DAX toolchain for coding agents. It helps an agent change a measure in a Power BI semantic model and know whether the change is right:

**edit → check → test → debug → profile**

People use the same tools through the same command line.

Two principles shape it:

- **The Power BI engine produces every value.** Daxwright parses, binds and generates queries. It never evaluates DAX itself.
- **Refuse rather than guess.** If a value can't be obtained faithfully, the tool says so and says why.

## Status

Early development. `check` works offline. It reads a TMDL folder, not a running Power BI model.

| Crate | Purpose | State |
|---|---|---|
| `dax-tmdl` | Read TMDL files with exact source positions and recover from errors | Syntax layer works. Edits come later. |
| `dax-contract` | Share results, diagnostics and cells between CLI and MCP | [JSON Schema](crates/dax-contract/daxwright.schema.json) and [wire conventions](docs/adr/0006-shared-json-formats.md) |
| `dax-model` | Load a typed model for DAX binding, with file positions and diagnostics | TMDL folders. Live metadata and BIM come later. |
| [`dax-semantics`](crates/dax-semantics/) | Bind and check DAX against a model | Function catalog, names, argument counts, some type and row-context errors, measure cycles |
| `dax-cli` | Run `daxwright` | `check` |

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

Stdout is one compact [CommandResult](crates/dax-contract/daxwright.schema.json). `ok` (0) means no proven errors, not engine acceptance. `degraded` (1) reports a parser limitation as a warning and skips semantic checks for that body. `refused` (2) means errors or an input problem; read `reason` and `diagnostics`. A load error stops DAX checking, since declarations could be missing. Branch on `code`, not message text. Spans are half-open UTF-8 bytes in the original file (including BOM and CRLF) or supplied DAX. Suggestions are hints, never automatic replacements. See [coverage and missed errors](crates/dax-semantics/README.md#checking).

## Related projects

- [DaxParse-RS](https://github.com/savoy9/DaxParse-RS): DAX lexing, syntax tree and syntax diagnostics
- `xmla-rs`: the Rust XMLA driver that daxwright will use to reach a model
- [dax-interact](https://github.com/savoy9/dax-interact): rewrites visual queries for slicers and cross-filtering

## Build

You need stable Rust.

```sh
cargo test --workspace
cargo build -p dax-tmdl -p dax-model -p dax-semantics --target wasm32-unknown-unknown
```

Some tests need public models that are not in the repo. [fixtures/README.md](fixtures/README.md) explains how to fetch and run them.

The [agent evaluation](benchmarks/agent-eval/) tests measure repairs on a synthetic model. Its offline replay needs only Python.

## License

[MIT](LICENSE)
