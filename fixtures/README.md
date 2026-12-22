# Fixtures

The TMDL that `dax-tmdl` is tested on, and what Microsoft's TOM library reads from it. The tests in `crates/dax-tmdl/tests/suite` compare the two. They need no .NET.

| Path | Content |
|---|---|
| `hand/` | Hand-written models. `v*` are meant to be valid and `i*` contain a mistake. |
| `edge-cases.json` | Single table files, each testing one rule |
| `models.json` | Public models: repository, commit, path and license. `independent` is false for models a TMDL parser's author wrote as tests. |
| `corpus/` | The files of those models. Fetched, not committed. |
| `tom/` | Generated. What TOM reads from each of the above, or that it rejects it. |

The cases where `dax-tmdl` and TOM differ are listed with the reason in `crates/dax-tmdl/tests/suite/tom.rs`. A test fails if a case differs without being listed, and also if a listed case stops differing.

## Public models

Fetch them once, then include the tests that need them. Use a release build, because one of them parses several hundred thousand damaged files.

```sh
python fixtures/fetch.py
cargo test --release -p dax-tmdl -- --include-ignored
```

## Regenerate the TOM facts

Needed after changing a fixture or `oracle/`. It takes the .NET 9 SDK, and restores TOM from your NuGet feed.

```sh
dotnet run --project oracle -- fixtures/hand fixtures/tom/hand.json
dotnet run --project oracle -- fixtures/edge-cases.json fixtures/tom/edge-cases.json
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
