# AGENTS.md

Daxwright is a DAX toolchain for coding agents. Read `docs/roadmap.md` before starting a new crate or command: it sets the scope, the phase order and each phase's exit test.

## Boundaries

- **Values come from the engine.** Parse, bind and generate queries here; leave evaluation to Power BI.
- **Syntax belongs in DaxParse-RS**, the XMLA protocol in `xmla-rs`, and interaction rewriting in `dax-interact`. Raise missing features there.
- **`daxwright-tmdl`, `daxwright-model` and `daxwright-semantics` do no I/O.** Take text in and return data, so `dax-interact` can run them in WASM. CI builds `daxwright-tmdl` for WASM.
- **Add a crate when its first code lands**, so the workspace holds only working crates.

## Reusing code and data

- **Code:** reuse only MIT or Apache-2.0 code, and add its notice to the crate. `docs/adr/0004-reuse-only-permissive-code.md` lists projects whose code must not be copied; check it before opening another DAX or TMDL project's source.
- **Fixtures:** use synthetic models, or public models whose license allows redistribution, recorded with repository, commit and license. Data from a work tenant or a user's own model stays out, including query results, names and IDs.
- **Microsoft's client libraries** are proprietary. Test oracles restore them from a package feed; commit only the facts they produce.
- **Package sources** in manifests and lockfiles stay public. Private mirrors go in user-level settings.

## Conventions

- Use the terms in `GLOSSARY.md`.
- When a choice is hard to reverse and would surprise a later reader, record it in `docs/adr/`.
- A false error on valid input is worse than a missed one, and blocks a release.
- For local builds, checks and tests (including CI's `mbx` commands), use `git mbx` if `git config --local --get alias.mbx` finds the alias. Otherwise use plain `cargo`.
- Before committing, run the commands in `.github/workflows/ci.yml`.
- `daxwright-tmdl` follows TOM. Before changing a parsing rule or a list in `tests/suite/tom.rs`, read `fixtures/README.md`: it covers the public-model tests and regenerating the TOM facts.

## Landing work

During the alpha, work lands through pull requests that need no human review:

1. Check the whole branch history, not only the final diff, for data from a work tenant or a user's own model.
2. Push the branch and open a ready pull request to `main`. A part that is complete by itself can go first.
3. Wait for CI and read its result. `main` requires both `rust` and `fixture-helper`.
4. Fix failures. Squash-merge once every check has passed.
