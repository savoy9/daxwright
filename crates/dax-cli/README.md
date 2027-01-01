# Daxwright

Check, lint and format DAX offline, or query and test measures against Power BI.
The `daxwright` executable also provides a language server and an MCP server.
Commands and JSON formats may change during the alpha.

```sh
daxwright --help
daxwright check path/to/definition
```

See the [command guide](https://github.com/savoy9/daxwright/blob/main/docs/commands.md).
Cargo installs only the executable. Desktop, hosted and kept fixtures need
the [separate .NET helper](https://github.com/savoy9/daxwright/tree/main/crates/dax-test#local-fixtures).
Offline checks and local DuckDB fixtures don't need it.
