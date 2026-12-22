# daxwright

A DAX toolchain for coding agents. It helps an agent change a measure in a Power BI semantic model and know whether the change is right:

**edit → check → test → debug → profile**

People use the same tools through the same command line.

Two principles shape it:

- **The Power BI engine produces every value.** Daxwright parses, binds and generates queries. It never evaluates DAX itself.
- **Refuse rather than guess.** If a value can't be obtained faithfully, the tool says so and says why.

## Status

Early development. There is no usable command yet.

| Crate | Purpose | State |
|---|---|---|
| `dax-tmdl` | Read TMDL files with exact source positions and recover from errors | Syntax layer works. Edits come later. |
| `dax-contract` | Share results, diagnostics and cells between CLI and MCP | [JSON Schema](crates/dax-contract/daxwright.schema.json) and [wire conventions](docs/adr/0006-shared-json-formats.md) |
| `dax-model` | Load a typed model for DAX binding, with file positions and diagnostics | TMDL folders. Live metadata and BIM come later. |
| [`dax-semantics`](crates/dax-semantics/) | Bind DAX names against a model and look up built-in signatures and context behavior offline | Expressions, queries and direct measure dependencies. Type and context checks come later. |

The [roadmap](docs/roadmap.md) describes the planned crates and the order they arrive in. The [decision records](docs/adr/) explain the main choices, and the [glossary](GLOSSARY.md) defines the terms.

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
