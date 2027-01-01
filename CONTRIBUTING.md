# Contributing to Daxwright

For a bug report, give the command, what you expected and the smallest
synthetic example that reproduces it. Include the diagnostic code and your
platform. Don't post real model files, connection details, query results,
replay DAX or unedited logs. For a new command or crate, discuss the use
case and [roadmap](docs/roadmap.md#phases) in an issue first.

Put every operation in the CLI. Expose it over MCP only if an agent needs
it while writing a measure: each tool definition costs tokens in every
session. Keep fixture management and crash recovery in the CLI.

## Build and test

Fork the repository, clone your fork and create a branch from `main`.
Install [stable Rust](https://rustup.rs/) and Git. From the repo root:

```sh
cargo build --locked -p daxwright
cargo run --locked -p daxwright -- check benchmarks/agent-eval/DispatchLab.SemanticModel/definition
cargo test --workspace --locked
```

These commands use public dependencies and need no Power BI sign-in.
For a shorter test cycle, replace `--workspace` with `-p` and the
[crate name](docs/roadmap.md#repo-layout). For example, use
`cargo test --locked -p daxwright-semantics` for a binding change.

If you use [mbx](https://mr-boxington.jdx.dev/) across worktrees, you can
set a clone-local alias with `git config --local alias.mbx '!mbx'` when
`mbx` is on your `PATH`. Run `git mbx doctor` to check where it stores
builds and whether it can clone files. For example, run
`git mbx test --workspace --locked` to share builds. Plain Cargo still
works without the alias.

Before submitting, run the [CI checks](.github/workflows/ci.yml). The full
set also needs Python 3.10 or later, the .NET 8 SDK or newer, and Rust's
`rustfmt`, `clippy` and `wasm32-unknown-unknown` components. Use `python3`
instead of `python` if needed.

```sh
rustup component add rustfmt clippy
rustup target add wasm32-unknown-unknown
cargo fetch --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
python tools/check-packages.py
cargo package --locked -p daxwright-contract -p daxwright-tmdl
python benchmarks/agent-eval/run.py --dry-run
python -m unittest discover -s benchmarks/agent-eval
python tools/function-catalog/generate.py
git diff --exit-code -- crates/dax-semantics/src/catalog.rs
python fixtures/fetch.py
cargo test --workspace --locked --release -- --include-ignored
cargo build --locked -p daxwright-tmdl -p daxwright-model -p daxwright-semantics --target wasm32-unknown-unknown
dotnet run --project helper/tests -c Release
```

The fetch script replaces `fixtures/corpus` with pinned public models.
See [fixture provenance and TOM comparisons](fixtures/README.md) before
changing parsing rules or expected differences. CI replays synthetic
[agent evaluation controls](benchmarks/agent-eval/); it doesn't run an agent
or connect to Power BI. [Live tests](crates/dax-live/#equality-test) are
opt-in. Never give untrusted changes access to a model or credentials.

See [crates.io preparation](docs/releases.md) for what these package checks
cover and what still needs to happen before the first upload.

## Propose a change

1. Keep the change focused. Add a regression case for a fix. For a new
   diagnostic, cover valid input too: a false error blocks a release.
2. Follow the [project conventions](AGENTS.md) and [glossary](GLOSSARY.md).
   [Reuse only MIT or Apache-2.0 code](docs/adr/0004-reuse-only-permissive-code.md)
   with attribution. Use synthetic data or document a redistributable
   fixture's source, commit and license.
3. Review the entire branch history for private data before pushing. Open
   a pull request to `main` explaining the change, how to reproduce it and
   what you tested. Both `rust` and `fixture-helper` must pass before merge.
