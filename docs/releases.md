# Publishing Daxwright to crates.io

**Not ready for upload.** The workspace inherits `publish = false`. The
Windows ZIP release workflow does not publish crates. The nine libraries
are internal to `daxwright` and make no Rust API stability promise.

## What CI can check now

From the checkout root, run:

```sh
python tools/check-packages.py
cargo package --locked -p daxwright-contract -p daxwright-tmdl
```

Pass `git mbx` after the script name to use the local Cargo wrapper. The
script checks Cargo's file lists, including licenses, notices, the schema,
lint rules and DuckDB worker. It compiles all selected targets in a temporary
workspace without the checkout's fixtures, using the original manifests
and lockfile. Run tests in the checkout: some unit tests load shared files
at runtime, and integration tests and their data aren't shipped.

Only the two independent packages above are verified as standalone archives
here. File lists and a workspace build don't prove that Cargo can resolve
the normalized registry dependencies, that crates.io will accept an upload,
or that a clean `cargo install daxwright` will work.

## Switch to the registry first

1. Wait for compatible crates.io releases of `xmla-rs`, `daxparse-core`,
   `daxparse-analysis`, `daxparse-format`, `daxparse-editor` and
   `dax-interact-core`. The pinned `dax-interact-core` still needs the old
   `dax-core` from Git. Use a release that no longer needs that Git dependency.
   Check that `daxparse-analysis` still exposes the `_bindings` feature used
   by the lint package.
2. Replace every Git pin with a registry version. Keep the local paths and
   exact versions in `[workspace.dependencies]` in sync with the chosen
   workspace release version. Regenerate `Cargo.lock`, check that no Git or
   private sources remain, and run CI. Update the Windows license collection
   in `tools/package-windows.py` to read notices from the registry packages
   rather than their Git workspace roots.
3. In the switch PR, change the shared publish guard to `publish = ["crates-io"]`
   and replace the temporary guard check and staged build with
   `cargo package --workspace --locked --registry crates-io`. Inspect every
   archive for private data, licenses and notices before the owner uploads.

## First uploads (owner only)

Use this dependency order. Wait for each version to appear in the index
before proceeding to a dependent package. For each, run
`cargo publish --dry-run --locked --registry crates-io -p NAME` on the
reviewed revision first. Stop on any error.

1. `daxwright-contract`
2. `daxwright-tmdl`
3. `daxwright-model`
4. `daxwright-semantics`
5. `daxwright-lint`
6. `daxwright-live`
7. `daxwright-test`
8. `daxwright-debug`
9. `daxwright-profile`
10. `daxwright`

The new-crate limit allows five at once, then one every 10 minutes. Allow
at least 50 minutes after the first five if starting with a full allowance.
An uploaded version can be yanked but **never replaced**. Check the index
before retrying an uncertain upload. Fix a bad version with a new release.

After the last upload, try `cargo install daxwright` in a clean environment
and check `daxwright --version`. Cargo installs only the CLI, not the ZIP's
skill or sample project. **Neither Cargo nor the current Windows ZIP bundles
the .NET fixture helper.** Build it from the matching source revision using
the [fixture instructions](../crates/dax-test/README.md#local-fixtures).
Keep its output together beside the executable or set `DAXWRIGHT_HELPER` to
the absolute path of `Daxwright.Helper.dll`. Without it, operations that
need Desktop, hosted or kept fixture setup refuse with installation guidance
rather than falling back to another model. Offline checks and local DuckDB
fixtures don't use the helper.
