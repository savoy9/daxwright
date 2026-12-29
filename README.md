# Daxwright

Daxwright is a collection of high-quality, advanced DAX authoring tools
for agentic development in Power BI.

**[0.1.3 alpha](docs/releases/v0.1.3.md).** Commands and JSON formats may
change. [Install the Windows x64 ZIP or build from source](#install-and-try-it-offline),
then [connect your agent to your model](#register-the-mcp-server).
Only Power BI Desktop on Windows or the Power BI service can supply values.
We've tested the service only as workspace admins, not with Build permission alone.

**[Upgrading from 0.1.0, 0.1.1 or 0.1.2](#upgrade-from-010-011-or-012)?**
In 0.1.2, `run --edits` and `profile --edits` could return results even
if someone changed the model during the command. If they detect a change
now, they withhold results and ask you to rerun.

| Tool | What you can do | [CLI](docs/commands.md) / [MCP](#register-the-mcp-server) |
|---|---|---|
| [`lookup`](docs/commands.md#find-definitions) | Find table, column and measure definitions in the model's text files (TMDL). | Both |
| [`check`](docs/commands.md#check-dax) | Check DAX against TMDL or live model metadata without executing it. | Both |
| [`run`](docs/commands.md#run-dax) | Evaluate an [edited measure](crates/dax-live/#previewing-edits) in Power BI without deploying it. | Both |
| [`equiv`](docs/commands.md#compare-a-rewrite) | Compare a measure with its rewrite under sampled filters and replay any mismatch. | Both |
| [Debugger](crates/dax-debug/) | Inspect one step (`probe`) or a whole cell (`explain`). Trace a blank (`why_blank`) or a difference (`diverge`). The debugger explains when it can't reliably reproduce a value. | Both |
| [`fixture`](crates/dax-test/#kept-import-fixtures) | Deploy a seeded synthetic Import model for repeated measurements, list it or remove it. **This writes a kept model to your workspace.** | CLI only |
| [`test`](docs/commands.md#run-a-test-suite) | Check expected results on an existing model. The CLI also supports private snapshots and synthetic rows [locally](crates/dax-test/#local-fixtures) or [in the service](crates/dax-test/#hosted-fixtures). **Hosted fixtures write a temporary model to your workspace.** | Both; snapshots and fixtures CLI only |
| [`profile`](crates/dax-profile/) | Rank a slow report's outputs in one call or compare query times before and after an edit. See [cache precautions](#register-the-mcp-server). | Both |
| [`cleanup`](crates/dax-profile/#recovering-a-trace) | Remove a trace or [fixture model](crates/dax-test/#fixtures-and-targets) after an interrupted run. | CLI only |

## Install and try it offline

### Windows x64

The [release](https://github.com/savoy9/daxwright/releases/tag/v0.1.3)
includes the CLI, all ten MCP tools and the synthetic DispatchLab project. No checkout,
Rust or compiler needed. The executable is **unsigned**. Windows or company
policy may warn or block it. Follow your policy; [build from source](#build-from-source)
if permitted. The checksum checks the download, not the publisher's identity.

In PowerShell, start in an empty folder. This downloads and verifies the ZIP
before extracting it to a new folder under your user profile:

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $base = 'https://github.com/savoy9/daxwright/releases/download/v0.1.3'
    $zip = 'daxwright-0.1.3-windows-x64.zip'
    Invoke-WebRequest -UseBasicParsing "$base/$zip" -OutFile $zip
    Invoke-WebRequest -UseBasicParsing "$base/$zip.sha256" -OutFile "$zip.sha256"
    $expected = (Get-Content "$zip.sha256" -Raw).Split(' ')[0]
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) { throw 'SHA-256 mismatch' }
    $install = Join-Path $env:LOCALAPPDATA 'Daxwright\0.1.3'
    if (Test-Path $install) { throw "Already exists: $install" }
    Expand-Archive $zip -DestinationPath $install
    Set-Location $install
    $env:Path = "$install;$env:Path"
    daxwright --version
}
```

Expect `daxwright 0.1.3`. In this window, [register the MCP server for your
project](#register-the-mcp-server) or [try the sample](#check-the-sample).
For future shells, add the install folder (`Get-Location` now) to your user
`Path` in Windows Environment Variables, then restart the terminal.

### Upgrade from 0.1.0, 0.1.1 or 0.1.2

1. Stop your MCP client. Run the [Windows install block](#windows-x64) in
   an empty folder. It leaves the previous installation in place.
   In your user `Path`, **replace** the old folder with
   `%LOCALAPPDATA%\Daxwright\0.1.3`.
2. In each project's `.mcp.json`, change `mcpServers.daxwright.command`
   to the full path ending in `\\Daxwright\\0.1.3\\daxwright.exe`.
   Changing `Path` alone won't update it. Keep your project's TMDL folder
   in `args`. If you use the bundled sample, update its path to `0.1.3` too.
3. **For offline use**, keep `tools: ["check", "lookup"]` and make sure
   `"--offline"` follows `"mcp"` in `args`, before the folder. Since 0.1.1,
   `check` can read live metadata without that flag. For all ten tools,
   add `"test"` to the nine from 0.1.0. The 0.1.1 and 0.1.2 lists need no changes.
4. If you parse `test` JSON, make sure you accept `tests.source` and
   `tests.injectedDefinitions`, added in 0.1.2 (see [test results](docs/commands.md#run-a-test-suite)).
   Restart the terminal and client. Check `daxwright --version` and
   [inspect the connected tools](#configure-github-copilot-cli) before
   removing the old folder.

### Build from source

Install [Git](https://git-scm.com/downloads) and [stable Rust](https://rustup.rs/).
On Windows, accept the prompt for C++ build tools. In a new PowerShell window:

```powershell
git clone --branch v0.1.3 https://github.com/savoy9/daxwright.git
cd daxwright
cargo install --locked --path crates/dax-cli
```

The first build can take several minutes. To install without the examples:
`cargo install --locked --git https://github.com/savoy9/daxwright --tag v0.1.3 dax-cli`.

Neither install includes the optional .NET helper. For `test` with synthetic
rows or kept fixtures, [build the helper from source](crates/dax-test/#local-fixtures)
with the .NET 8 SDK or newer. Use the `v0.1.3` source tag with the ZIP.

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

**Desktop (Windows).** [Open your model and find its port](docs/commands.md#connect-to-desktop).
Replace `12345` with that port:

```powershell
$port = 12345
daxwright run --desktop $port --expression '1 + 1'
```

Look for `2` in `engine.queries[0].resultSets`. With the sample, you can also
[compare a rewrite](docs/commands.md#compare-a-rewrite).

**Service.** Install the [Azure CLI](https://learn.microsoft.com/cli/azure/install-azure-cli).
For a model on an [XMLA-enabled capacity](https://learn.microsoft.com/fabric/enterprise/powerbi/service-premium-connect-tools),
replace the URL with the XMLA connection URL from workspace settings and
`DispatchLab` with the exact model name:

```powershell
az login
$workspace = 'powerbi://api.powerbi.com/v1.0/myorg/Example'
daxwright run --service $workspace 'DispatchLab' --expression '1 + 1' --timeout-ms 120000
```

Look for `2` in `engine.queries[0].resultSets`. You need query access.
Live checks and edit previews also need permission to read model definitions.

## Register the MCP server

**Before enabling live tools:** They can read any model your sign-in can
reach, regardless of the folder you choose. Results, definitions and replay
DAX go to the agent. **`profile` with `clearCache: true` (`--clear-cache`
on the CLI) clears cached results for everyone using the model.** Use an
approved client and disable transcript and tool logging. Set model limits in
your team's instructions; Daxwright has no allowlist or consent prompt.

### Configure GitHub Copilot CLI

With [GitHub Copilot CLI](https://docs.github.com/copilot/how-tos/copilot-cli)
installed, change to the **project folder where you start `copilot`** in
the same PowerShell window. You don't need the sample. For all ten tools,
set `$model` to your project's TMDL `definition` folder, not a `.pbix` file
or the whole `.SemanticModel` folder.

- **Live only:** Set `$model = $null`. Pass `target` to `check`
  and [inline cases](docs/commands.md#run-a-test-suite) to `test`. A folder
  is needed for `lookup`, offline checks, saved filenames and local edits.
- **Offline only:** Keep the folder and use `tools = @('check', 'lookup')`.
  **Also set `$serverArgs = @('mcp', '--offline')`** before
  appending the folder. The tool list alone allows live `check`.

If `.mcp.json` already exists, **run `$config` on its own instead of the
`New-Item` line** to print the JSON. Merge the `daxwright` entry into the
existing `mcpServers` before the last command. Keep this machine-specific
file out of version control.

```powershell
$model = '.\Example.SemanticModel\definition'
$serverArgs = @('mcp')
if ($model) { $serverArgs += (Resolve-Path -LiteralPath $model -ErrorAction Stop).Path }
$config = @{
    mcpServers = @{
        daxwright = @{
            type = 'local'
            command = (Get-Command daxwright -CommandType Application -ErrorAction Stop).Source
            args = $serverArgs
            tools = @('check', 'lookup', 'run', 'test', 'equiv', 'probe', 'explain', 'diverge', 'why_blank', 'profile')
        }
    }
} | ConvertTo-Json -Depth 4
New-Item -Path .mcp.json -ItemType File -Value $config
copilot mcp get daxwright
```

`copilot mcp get` shows configuration, not what the server provides.
Start `copilot` in this folder and use `/mcp get daxwright` to inspect
the connected tools. To try it offline, ask it to use Daxwright to look up
one of your measures by name and check its expression.

### Make a first live call

Supply a `target` on **each live call**. The server doesn't discover Desktop
ports or service workspaces and models. Ask Copilot: **Use Daxwright's `run`
tool with these arguments and tell me the value.** Include one of the
following examples with your substitutions.

**Desktop (Windows):** Open your model, [find its port](docs/commands.md#connect-to-desktop)
and keep it open. Replace `12345` with that port.

```json
{"target":{"desktop":12345},"expression":"1 + 1"}
```

**Service:** [Install the Azure CLI and run `az login`](#get-a-value-from-power-bi)
in PowerShell with an account that can query the model. Use the full XMLA
URL from workspace settings and the exact model name.

```json
{
  "target": {"workspace": "powerbi://api.powerbi.com/v1.0/myorg/Example", "model": "DispatchLab"},
  "expression": "1 + 1",
  "timeoutMs": 120000
}
```

Expect `2` from Power BI. Then replace `1 + 1` with a measure such as
`[Total Units]` from your model. See [MCP arguments and results](docs/commands.md#register-the-mcp-server).

## Project resources

[CLI and MCP reference](docs/commands.md) | [Contributing](CONTRIBUTING.md) |
[Roadmap](docs/roadmap.md) | [Glossary](GLOSSARY.md) |
[Design decisions](docs/adr/) | [MIT license](LICENSE)
