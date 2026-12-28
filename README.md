# Daxwright

Daxwright is a collection of high-quality, advanced DAX authoring tools
for agentic development in Power BI.

**[0.1.0 alpha](docs/releases/v0.1.0.md).** Commands and JSON formats may
change. [Install the Windows x64 ZIP or build from source](#install-and-try-it-offline).
Only Power BI Desktop on Windows or the Power BI service can supply values.
We've tested the service only as workspace admins, not with Build permission alone.

| Tool | What you can do | [CLI](docs/commands.md) / [MCP](#register-the-mcp-server) |
|---|---|---|
| [`lookup`](docs/commands.md#register-the-mcp-server) | Find table, column and measure definitions in the model's text files (TMDL). | MCP only |
| [`check`](docs/commands.md#check-dax) | Check DAX against TMDL offline and get suggestions for misspelled names. | Both offline; CLI only for live models |
| [`run`](docs/commands.md#run-dax) | Evaluate an [edited measure](crates/dax-live/#previewing-edits) in Power BI without deploying it. | Both |
| [`equiv`](docs/commands.md#compare-a-rewrite) | Compare a measure with its rewrite under sampled filters and replay any mismatch. | Both |
| [Debugger](crates/dax-debug/) | Inspect one step (`probe`) or a whole cell (`explain`). Trace a blank (`why_blank`) or a difference (`diverge`). The debugger explains when it can't reliably reproduce a value. | Both |
| [`fixture`](crates/dax-test/#kept-import-fixtures) | Deploy a seeded synthetic Import model for repeated measurements, list it or remove it. **This writes a kept model to your workspace.** | CLI only |
| [`test`](crates/dax-test/) | Check expected values or private snapshots. Test edge cases with synthetic rows [locally](crates/dax-test/#local-fixtures) or [in the service](crates/dax-test/#hosted-fixtures) using the .NET helper. **Hosted fixtures write a temporary model to your workspace.** | CLI only |
| [`profile`](crates/dax-profile/) | Compare median query times before and after an edit. **`--clear-cache` (MCP: `clearCache`) affects everyone using the model.** | Both |
| [`cleanup`](crates/dax-profile/#recovering-a-trace) | Remove a trace or [fixture model](crates/dax-test/#fixtures-and-targets) after an interrupted run. | CLI only |

## Install and try it offline

### Windows x64

The [release](https://github.com/savoy9/daxwright/releases/tag/v0.1.0)
includes the CLI, MCP server and synthetic DispatchLab project. No checkout,
Rust or compiler needed. The executable is **unsigned**. Windows or company
policy may warn or block it. Follow your policy; [build from source](#build-from-source)
if permitted. The checksum checks the download, not the publisher's identity.

In PowerShell, start in an empty folder. This downloads and verifies the ZIP
before extracting it to a new folder under your user profile:

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $base = 'https://github.com/savoy9/daxwright/releases/download/v0.1.0'
    $zip = 'daxwright-0.1.0-windows-x64.zip'
    Invoke-WebRequest -UseBasicParsing "$base/$zip" -OutFile $zip
    Invoke-WebRequest -UseBasicParsing "$base/$zip.sha256" -OutFile "$zip.sha256"
    $expected = (Get-Content "$zip.sha256" -Raw).Split(' ')[0]
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) { throw 'SHA-256 mismatch' }
    $install = Join-Path $env:LOCALAPPDATA 'Daxwright\0.1.0'
    if (Test-Path $install) { throw "Already exists: $install" }
    Expand-Archive $zip -DestinationPath $install
    Set-Location $install
    $env:Path = "$install;$env:Path"
    daxwright --version
}
```

Expect `daxwright 0.1.0`. [Try the sample](#check-the-sample) in this same
window. For future shells, add the folder printed by `Get-Location` to your
user `Path` in Windows Environment Variables, then restart the terminal.

### Build from source

Install [Git](https://git-scm.com/downloads) and [stable Rust](https://rustup.rs/).
On Windows, accept the prompt for C++ build tools. In a new PowerShell window:

```powershell
git clone https://github.com/savoy9/daxwright.git
cd daxwright
cargo install --locked --path crates/dax-cli
```

The first build can take several minutes. To install without the examples:
`cargo install --locked --git https://github.com/savoy9/daxwright dax-cli`.

Neither install includes the optional .NET helper. For `test` with synthetic
rows or kept fixtures, [build the helper from source](crates/dax-test/#local-fixtures)
with the .NET 8 SDK or newer. Use the `v0.1.0` source tag with the ZIP.

### Check the sample

From the extracted folder or repository root, try a typo in the synthetic
model. This needs no Power BI account, Desktop or .NET:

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
For GitHub Copilot CLI, run this from the same folder as the offline check.
It prints a configuration with absolute paths and only the two offline tools
enabled. For your own project, first set `$model` to its `definition` folder.

```powershell
@{
    mcpServers = @{
        daxwright = @{
            type = 'local'
            command = (Get-Command daxwright -CommandType Application).Source
            args = @('mcp', (Resolve-Path $model).Path)
            tools = @('check', 'lookup')
        }
    }
} | ConvertTo-Json -Depth 4
```

Save the output as `.mcp.json` in the folder where you start `copilot`
(or merge the `daxwright` entry into an existing `mcpServers`). Keep this
machine-specific file out of version control. Run `copilot mcp get daxwright`
there to verify the configuration. With the sample, start `copilot` and ask:
"Use Daxwright to look up `[Total Units]` and check its expression."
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
