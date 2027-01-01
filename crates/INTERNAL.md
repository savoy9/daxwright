# Daxwright internal library

This crate is internal to [Daxwright](https://github.com/savoy9/daxwright).
It ships so Cargo can build the `daxwright` CLI. Its Rust API carries no
stability promise, even between patch releases.

See the [package map](https://github.com/savoy9/daxwright/blob/main/docs/roadmap.md#repo-layout)
for each library's role. Run the test suites from the repository checkout:
they use shared fixtures that are not part of the packages.
