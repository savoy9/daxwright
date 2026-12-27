# Daxwright

Check a DAX measure before you open Power BI. Then test a rewrite without
deploying it, trace a blank in a visual or compare query timings. Use the
command line yourself or give a coding agent the [MCP server](#register-the-mcp-server).

**Alpha.** Install from source with Rust. Checks against a model's text files
(TMDL) work offline. Only Power BI Desktop on Windows or the Power BI service
can supply values. If Daxwright can't reproduce a result reliably, it says why.

For example, the included [DispatchLab model](benchmarks/agent-eval/DispatchLab.SemanticModel/definition/)
has a column called `Units`. Leave off the `s`:

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright check $model --expression 'SUM(Dispatch[Unit])'
```

Output (shortened and formatted):

```json
{
  "status": "refused",
  "diagnostics": [{
    "code": "unknown-member",
    "message": "Cannot find 'Unit' in this scope. Did you mean 'Units'?"
  }]
}
```

## Install and try it offline

Install [Git](https://git-scm.com/downloads) and [stable Rust](https://rustup.rs/).
Rust includes Cargo, the build tool. On Windows, accept the installer's
prompt for C++ build tools. Open a new PowerShell window and run:

```powershell
git clone https://github.com/savoy9/daxwright.git
cd daxwright
cargo install --locked --path crates/dax-cli
```

The first build downloads dependencies and can take several minutes. No
Power BI account, Desktop or .NET is needed for this check. From the repo root:

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright check $model --expression 'SUM(Dispatch[Unit])'
```

Exit code 2 is expected for the typo above. Correct the name, then check
all the DAX in the synthetic model:

```powershell
daxwright check $model --expression 'SUM(Dispatch[Units])'
daxwright check $model
```

Both print `{"status":"ok","diagnostics":[],"truncated":false}` and exit 0.
That means the checker found no errors, not that the measure gives the right
answer. For your own project, point `$model` at its `.SemanticModel/definition`
folder, not the `.pbix` file.

Already have a model? Install just the CLI and MCP server without cloning
the examples: `cargo install --locked --git https://github.com/savoy9/daxwright dax-cli`.

## Get a value from Power BI

**Treat query results, model definitions and replay DAX as business data.**
Keep them out of logs, commits and issues. Choose one connection:

**Desktop (Windows).** Enable Power BI Project (PBIP) support. Open
`benchmarks/agent-eval/DispatchLab.pbip` in a fresh Desktop instance.
Refresh if the calculated table hasn't loaded. Keep it open. If you use
the Microsoft Store edition, [read the port file for that instance](benchmarks/agent-eval/README.md#run-a-trial).
For either edition, if this is the only local Analysis Services process,
you can also find its port with `Get-NetTCPConnection -State Listen -OwningProcess (Get-Process msmdsrv).Id`.
Replace `12345` with the `LocalPort` for the sample:

```powershell
$port = 12345
daxwright run --desktop $port --expression '[Total Units]'
daxwright equiv --desktop $port '[Total Units]' 'SUMX(Dispatch, Dispatch[Units])'
```

Look in `engine.queries[0].resultSets` for the value. `equiv` compares
the two expressions across filter contexts. No difference found is evidence
only for the contexts tested. Close the sample without saving.

**Service.** Use an existing model on an [XMLA-enabled capacity](https://learn.microsoft.com/fabric/enterprise/powerbi/service-premium-connect-tools).
Sign in with the [Azure CLI](https://learn.microsoft.com/cli/azure/install-azure-cli).
Copy the workspace connection URL from workspace settings and use the exact
model name. Replace both examples below. Start with a constant so the first
query doesn't depend on your model's tables:

```powershell
az login
$workspace = 'powerbi://api.powerbi.com/v1.0/myorg/Example'
daxwright run --service $workspace 'DispatchLab' --expression '1 + 1' --timeout-ms 120000
```

Look for `2` in `engine.queries[0].resultSets`. The example allows two
minutes for sign-in and execution; the default is 30 seconds.
Use an account with query access and, for live checks or edit previews,
permission to read model definitions. Build-only access is unverified.

## Register the MCP server

The same install includes a Model Context Protocol (MCP) server. Start with
just the two offline tools. For GitHub Copilot CLI, save this as `.mcp.json`
in the clone's root:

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

Run `copilot mcp get daxwright` there to verify the two tools are listed.
Start `copilot` and ask: "Use Daxwright to look up `[Total Units]` and check its expression."
The agent should find `SUM ( Dispatch[Units] )` and report no errors.
Other stdio clients can launch `daxwright mcp` with the absolute path to
the `definition` folder.

**The startup folder is not a security boundary.** If you enable live tools,
the server can read any model your sign-in can reach. Even offline tools
return definitions to the agent. Use an approved client and disable transcript
and tool logging. See [live tools, targets and limits](docs/commands.md#register-the-mcp-server).

## Next steps

| Task | Guide |
|---|---|
| Try edits without deploying them | [CLI and MCP reference](docs/commands.md) and [edit limits](crates/dax-live/#previewing-edits) |
| Test expected values or save a private snapshot | [Test suites](crates/dax-test/). [Desktop](crates/dax-test/#local-fixtures) and [hosted fixtures](crates/dax-test/#hosted-fixtures) need the .NET helper. **Hosted fixtures write a temporary model to your workspace.** |
| Trace a blank or a difference in a visual | [Debug a cell](crates/dax-debug/) |
| Measure a query or clean up a trace | [Profiling](crates/dax-profile/). **`--clear-cache` affects everyone using the model.** |
| Build, report a bug or propose a change | [Contributing](CONTRIBUTING.md), [roadmap](docs/roadmap.md), [glossary](GLOSSARY.md) and [design decisions](docs/adr/) |

[MIT license](LICENSE)
