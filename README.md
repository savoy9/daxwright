# Daxwright

Daxwright is a collection of high-quality, advanced DAX authoring tools
for agentic development in Power BI.

**Alpha.** Install from source with Rust. Only Power BI Desktop on Windows
or the Power BI service can supply values. We've tested the service only
as workspace admins, not with Build permission alone.

| Tool | What you can do | [CLI](docs/commands.md) / [MCP](#register-the-mcp-server) |
|---|---|---|
| [`lookup`](docs/commands.md#register-the-mcp-server) | Find a measure's formula and source location in the model's text files (TMDL). | MCP only |
| [`check`](docs/commands.md#check-dax) | Check DAX against TMDL offline and get suggestions for misspelled names. | Both offline; CLI only for live models |
| [`run`](docs/commands.md#run-dax) | Evaluate an [edited measure](crates/dax-live/#previewing-edits) in Power BI without deploying it. | Both |
| [`equiv`](docs/commands.md#compare-a-rewrite) | Compare a measure with its rewrite under sampled filters and replay any mismatch. | Both |
| [Debugger](crates/dax-debug/) | Inspect one step (`probe`) or a whole cell (`explain`). Trace a blank (`why_blank`) or a difference (`diverge`). The debugger explains when it can't reliably reproduce a value. | Both |
| [`test`](crates/dax-test/) | Check expected values or private snapshots. Test edge cases with synthetic rows [locally](crates/dax-test/#local-fixtures) or [in the service](crates/dax-test/#hosted-fixtures) using the .NET helper. **Hosted fixtures write a temporary model to your workspace.** | CLI only |
| [`profile`](crates/dax-profile/) | Compare median query times before and after an edit. **`--clear-cache` affects everyone using the model.** | CLI only |
| [`cleanup`](crates/dax-profile/#recovering-a-trace) | Remove a trace or [fixture model](crates/dax-test/#fixtures-and-targets) after an interrupted run. | CLI only |

Use Desktop's [DAX query view](https://learn.microsoft.com/en-us/power-bi/transform-model/dax-query-view)
for one-off experiments, [DAX Studio](https://daxstudio.org/docs/features/traces/server-timings-trace/)
for interactive timings, [Tabular Editor](https://docs.tabulareditor.com/en/features/views/properties-view.html)
to edit model properties in bulk, or Microsoft's
[Power BI Authoring MCP server](https://learn.microsoft.com/en-us/power-bi/developer/mcp/power-bi-authoring-mcp)
to have an agent create tables and relationships.

## Install and try it offline

Install [Git](https://git-scm.com/downloads) and [stable Rust](https://rustup.rs/).
On Windows, accept the prompt for C++ build tools. In a new PowerShell window:

```powershell
git clone https://github.com/savoy9/daxwright.git
cd daxwright
cargo install --locked --path crates/dax-cli
```

The first build can take several minutes. This check needs no Power BI
account, Desktop or .NET. Try a typo in the included synthetic model:

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright check $model --expression 'SUM(Dispatch[Unit])'
```

Expect exit code 2 and this diagnostic (shortened):

```json
{
  "status": "refused",
  "diagnostics": [{
    "code": "unknown-member",
    "message": "Cannot find 'Unit' in this scope. Did you mean 'Units'?"
  }]
}
```

Fix the column name, then check the whole model:

```powershell
daxwright check $model --expression 'SUM(Dispatch[Units])'
daxwright check $model
```

Both print `{"status":"ok","diagnostics":[],"truncated":false}` and exit 0.
That means no errors found, not a guarantee of correct values. For your
project, point `$model` at `.SemanticModel/definition`, not a `.pbix` file.

To install without the examples: `cargo install --locked --git https://github.com/savoy9/daxwright dax-cli`.

## Get a value from Power BI

**Treat query results, model definitions and replay DAX as business data.**
Keep them out of logs, commits and issues. Choose one connection:

**Desktop (Windows).** [Open the sample and find its port](docs/commands.md#connect-to-desktop).
Replace `12345` with that port:

```powershell
$port = 12345
daxwright run --desktop $port --expression '[Total Units]'
daxwright equiv --desktop $port '[Total Units]' 'SUMX(Dispatch, Dispatch[Units])'
```

Read the value in `engine.queries[0].resultSets`. If `equiv` finds no
difference, that applies only to the filters it tried. Close the sample
without saving.

**Service.** Install the [Azure CLI](https://learn.microsoft.com/cli/azure/install-azure-cli).
For a model on an [XMLA-enabled capacity](https://learn.microsoft.com/fabric/enterprise/powerbi/service-premium-connect-tools),
substitute the connection URL from workspace settings and the exact model name:

```powershell
az login
$workspace = 'powerbi://api.powerbi.com/v1.0/myorg/Example'
daxwright run --service $workspace 'DispatchLab' --expression '1 + 1' --timeout-ms 120000
```

Look for `2` in `engine.queries[0].resultSets`. You need query access.
Live checks and edit previews also need permission to read model definitions.

## Register the MCP server

The included Model Context Protocol (MCP) server connects agents to Daxwright.
For GitHub Copilot CLI, enable just the offline tools in `.mcp.json` at the repo root:

```json
{
  "mcpServers": {
    "daxwright": {
      "type": "local",
      "command": "daxwright",
      "args": ["mcp", "benchmarks/agent-eval/DispatchLab.SemanticModel/definition"],
      "tools": ["check", "lookup"]
    }
  }
}
```

Run `copilot mcp get daxwright` there to verify both tools.
Start `copilot` and ask: "Use Daxwright to look up `[Total Units]` and check its expression."
The agent should find `SUM ( Dispatch[Units] )` and report no errors.
Other stdio clients can launch `daxwright mcp` with the absolute path to
the `definition` folder.

**The startup folder is not a security boundary.** If you enable live tools,
the server can read any model your sign-in can reach. Even offline tools
return definitions to the agent. Use an approved client and disable transcript
and tool logging. See [live tools, targets and limits](docs/commands.md#register-the-mcp-server).

## Project resources

[CLI and MCP reference](docs/commands.md) | [Contributing](CONTRIBUTING.md) |
[Roadmap](docs/roadmap.md) | [Glossary](GLOSSARY.md) |
[Design decisions](docs/adr/) | [MIT license](LICENSE)
