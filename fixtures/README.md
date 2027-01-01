# Fixtures

The TMDL that `daxwright-tmdl` and `daxwright-model` are tested on, and what Microsoft's TOM library reads from it. The Rust tests need no .NET.

| Path | Content |
|---|---|
| `hand/` | Hand-written models. `v*` are meant to be valid and `i*` contain a mistake. |
| `app/` | [Synthetic app queries](../docs/commands.md#check-app-queries-without-signing-in), a deliberate typo and the [shared schema from two exporters](../crates/dax-live/README.md#saved-schema-evidence). |
| `edge-cases.json` | Single table files, each testing one rule |
| `model-cases.json` | Cases specific to model loading, including partial declarations and malformed properties |
| `models.json` | Public models: repository, commit, path and license. `independent` is false for models a TMDL parser's author wrote as tests. |
| `corpus/` | The files of those models. Fetched, not committed. |
| `tom/` | Generated. What TOM reads from each of the above, or that it rejects it. |

`facts` records the syntax comparison. `model` adds fields only the typed model needs, including defaults, calculation group settings and permissions. The model tests compare the combined facts, leaving out objects outside the binding model (annotations, shared M expressions, cultures and perspectives). They compare named collections by name, table order by `ref`, and hierarchy levels and calculation items by ordinal. Source positions have no TOM equivalent and are tested directly.

The cases where the crates and TOM differ are listed with reasons in `crates/dax-tmdl/tests/suite/tom.rs` and `crates/dax-model/tests/tom/main.rs`. A test fails if a case differs without being listed, and also if a listed case stops differing.

## Public models

Fetch them once, then include the tests that need them. Use a release build, because one of them parses several hundred thousand damaged files.

```sh
python fixtures/fetch.py
cargo test --release -p daxwright-tmdl -p daxwright-model -p daxwright-semantics -- --include-ignored
```

The [binding tests](../crates/dax-semantics/README.md#binding-evidence) also use
the recovered parts of the four rejected folders. They compare name diagnostics,
not TOM acceptance: TOM does not check DAX.

The CLI also compares the public Contoso and Vaccini BIM/VPAX pairs from
[VertiPaq-Analyzer (MIT)](https://github.com/sql-bi/VertiPaq-Analyzer/tree/c4608fc7f40ad445201f13b38e5036385fdd31ce/tests/Dax.Vpax.Tests/_data).
Run `cargo test --release -p daxwright --bin daxwright public_exports -- --ignored`
after fetching. Keep the files in the ignored `vpax-corpus/`: their export metadata
includes machine names. The offline test uses [two trimmed Contoso parts](vpax/)
from the same commit, without server or connection details, under the
[upstream license](vpax/LICENSE).

## Regenerate the TOM facts

Needed after changing a fixture or `oracle/`. It takes the .NET 9 SDK, and restores TOM from your NuGet feed.

```sh
dotnet run --project oracle -- fixtures/hand fixtures/tom/hand.json
dotnet run --project oracle -- fixtures/edge-cases.json fixtures/tom/edge-cases.json
dotnet run --project oracle -- fixtures/model-cases.json fixtures/tom/model-cases.json
dotnet run --project oracle -- fixtures/corpus fixtures/tom/models --digest
```

Review the diff: the TOM facts are the expected values of the tests. `--digest` replaces every value over 80 bytes by its length and hash, so the longer expressions and descriptions of public models are not committed.

## Sources

`hand/` and `edge-cases.json` were written for this project. `tom/models/` holds names and short values from the models in `models.json`, used under these licenses:

| Repository | Copyright | License |
|---|---|---|
| alisonpezzott/pbi-docs | 2025 Alison Pezzott | MIT |
| clientfirsttech/PQL.Assert | 2026 Client First Technologies | MIT |
| digorpeptra/BIcraft | 2026 BIcraft contributors | MIT or Apache-2.0 |
| FabricTools/pbir-samples | 2025 navidata.io Corp | MIT |
| goreckir/model_alchemist | 2026 Radosław Górecki | MIT |
| gusbavia/city-sustainability-scorecard | 2026 Gus Bavia | MIT |
| gusbavia/the-world-of-peaches | 2026 Gus Bavia | MIT |
| Jxck-S/dashcraft | 2026 Jack Sweeney and the DashCraft contributors | MIT or Apache-2.0 |
| microsoft/Analysis-Services | 2016 Microsoft | MIT |
| microsoft/BCApps | Microsoft Corporation | MIT |
| microsoft/fabric-toolbox | Microsoft Corporation | MIT |
| microsoft/finops-toolkit | Microsoft Corporation | MIT |
| MrPerfectH/Semantic-Model-Viewer | 2026 Przemek Harazny | MIT |
| omarrim/aurum-jet | 2026 Omar Arrim | MIT |
| RuiRomano/fabric-cli-powerbi-cicd-sample | 2025 Rui Romano | MIT |
