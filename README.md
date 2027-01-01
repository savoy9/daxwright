# Daxwright

Daxwright is a collection of high-quality, advanced DAX authoring tools
for agentic development in Power BI.

**[0.4.0 alpha](docs/releases/v0.4.0.md).** Commands and JSON formats may
change. [Install the Windows x64 ZIP or build from source](#install-and-try-it-offline),
then [install the agent skill](#install-the-agent-skill) or
[connect your agent to your model](#register-the-mcp-server).
Power BI Desktop on Windows or the Power BI service supplies model values.
Synthetic tests can also run locally on DuckDB.
With Read and Build, use XMLA to run queries and test their results. When
definitions are unavailable, `check --query` checks visible names only.
We [tested a read role](crates/dax-live/README.md#read-and-build) on a
synthetic service model, not a separate Build-only account.

**[Upgrading from 0.3.0](#upgrade-to-040)?** [Rerun checks on function
callers](docs/releases/v0.4.0.md#what-to-rerun-since-030). Broken calls and
misspelled result columns could pass. Upgrade fixture readers before
saving tests with compact calendars.

| Tool | What you can do | [CLI](docs/commands.md) / [MCP](#register-the-mcp-server) |
|---|---|---|
| [`lookup`](docs/commands.md#find-definitions) | Find table, column and measure definitions in TMDL, `.bim` or `.vpax`. | Both |
| [`lsp`](docs/commands.md#use-the-language-server-in-an-editor) | Get offline diagnostics, definitions, references and hover in an editor. | Stdio |
| [`impact`](docs/commands.md#trace-change-impact) | Find callers, tests, PBIR report fields and VPAX sizes, or compare models and `.dax` output names across folders or Git revisions offline. | Both. Growth limits are CLI only. |
| [`rename`](docs/commands.md#rename-an-object) | Preview or apply a checked rename across TMDL and supplied `.dax` folders offline. | CLI only |
| [`library`](docs/commands.md#share-private-functions) | Install or update shared DAX functions from a folder, Git or [DAX Lib](docs/commands.md#install-from-dax-lib), and compare versions and local edits across models. | CLI only |
| [`generate`](docs/commands.md#stage-measure-families-as-tmdl) | Stage measure families as TMDL in a separate folder or check for drift. | CLI only |
| [`check`](docs/commands.md#check-dax) | Check DAX against TMDL, a `.bim` or `.vpax` file, or live metadata, or check app queries against a [saved schema](docs/commands.md#check-app-queries-without-signing-in). No DAX runs. | Both |
| [`schema`](docs/commands.md#check-app-queries-without-signing-in) | Save visible model names and types for offline checks, or detect changes. | CLI only |
| [`lint`](docs/commands.md#lint-dax) | Flag risky DAX in models and app queries offline, using built-in rules or your team's YAML patterns. | CLI (including `.dax` files) and MCP `check` with `lint: true` |
| [`format`](docs/commands.md#format-dax) | Format DAX inside TMDL models, `.dax` queries or individual expressions offline. Use `--check` to preview differences. | CLI only |
| [`run`](docs/commands.md#run-dax) | Evaluate an [edited measure](crates/dax-live/#previewing-edits) in Power BI without deploying it. | Both |
| [`equiv`](docs/commands.md#compare-a-rewrite) | Compare measures or [whole queries](docs/commands.md#compare-whole-queries) and replay a mismatch. | Both |
| [Debugger](crates/dax-debug/) | Inspect one step (`probe`) or a whole cell (`explain`). Trace a blank (`why_blank`) or a difference (`diverge`). The debugger explains when it can't reliably reproduce a value. | Both |
| [`fixture`](crates/dax-test/#kept-import-fixtures) | [Generate a recipe from VPAX](docs/commands.md#make-a-shape-recipe) offline. **Deploy writes a kept Import model to your workspace.** List or remove it later. | CLI only |
| [`test`](docs/commands.md#run-a-test-suite) | Check expected results and performance on an existing model or run [synthetic rows in DuckDB](crates/dax-test/#duckdb-fixtures) without sign-in. **Hosted fixtures write a temporary model to your workspace.** | Both; snapshots and Power BI fixture setup CLI only |
| [`mutate`](docs/commands.md#find-gaps-in-measure-tests) | Find changes to a measure that the fixture tests miss. | CLI only |
| [`counterexample`](docs/commands.md#search-for-a-counterexample) | Search synthetic data for a difference between expressions or a total that doesn't add up. | CLI only |
| [`profile`](crates/dax-profile/) | Rank a slow report's outputs in one call or compare query times before and after an edit. See [cache precautions](#register-the-mcp-server). | Both |
| [`match`](docs/commands.md#match-queries-offline) | Group saved queries or compare Performance Analyzer captures across models by normalized query text, not results. | CLI only |
| [`cleanup`](crates/dax-profile/#recovering-a-trace) | Remove a trace or [fixture model](crates/dax-test/#fixtures-and-targets) after an interrupted run. | CLI only |

## Install and try it offline

### Windows x64

The [release](https://github.com/savoy9/daxwright/releases/tag/v0.4.0)
includes the CLI, all eleven MCP tools, the language server, the agent
skill and the synthetic DispatchLab project. No checkout,
Rust or compiler needed. The executable is **unsigned**. Windows or company
policy may warn or block it. Follow your policy; [build from source](#build-from-source)
if permitted. The checksum checks the download, not the publisher's identity.

In PowerShell, start in an empty folder. Download the ZIP and checksum:

```powershell
$base = 'https://github.com/savoy9/daxwright/releases/download/v0.4.0'
$zip = 'daxwright-0.4.0-windows-x64.zip'
Invoke-WebRequest -UseBasicParsing "$base/$zip" -OutFile $zip -ErrorAction Stop
Invoke-WebRequest -UseBasicParsing "$base/$zip.sha256" -OutFile "$zip.sha256" -ErrorAction Stop
```

#### Verify who built the ZIP

Build attestations start with **0.4.0**. For this optional check, use
[GitHub CLI](https://cli.github.com/) **2.102.0 or later** (`gh --version`).
Earlier versions may accept the wrong workflow or tag. In the download
folder, check that this repository's release workflow built the ZIP
from the expected tag:

```powershell
gh attestation verify "daxwright-0.4.0-windows-x64.zip" --repo savoy9/daxwright --signer-workflow savoy9/daxwright/.github/workflows/release.yml --source-ref "refs/tags/v0.4.0"
if ($LASTEXITCODE) { throw 'Build attestation failed' }
```

Stop if verification fails. The attestation does not sign `daxwright.exe`
and does not satisfy Windows policies that require signed programs.

#### Check the checksum and extract

In the same PowerShell window, verify the checksum and extract to a new
folder under your user profile:

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $expected = (Get-Content "$zip.sha256" -Raw).Split(' ')[0]
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) { throw 'SHA-256 mismatch' }
    $install = Join-Path $env:LOCALAPPDATA 'Daxwright\0.4.0'
    if (Test-Path $install) { throw "Already exists: $install" }
    Expand-Archive $zip -DestinationPath $install
    Set-Location $install
    $env:Path = "$install;$env:Path"
    daxwright --version
}
```

Expect `daxwright 0.4.0`. In this window, [register the MCP server for your
project](#register-the-mcp-server) or [try the sample](#check-the-sample).
For future shells, add the install folder (`Get-Location` now) to your user
`Path` in Windows Environment Variables, then restart the terminal.

### Upgrade to 0.4.0

1. Stop your MCP client. Follow the [Windows install steps](#windows-x64) in
   an empty folder. It leaves the previous installation in place.
   In your user `Path`, **replace** the old folder with
   `%LOCALAPPDATA%\Daxwright\0.4.0`.
2. In each project's `.mcp.json`, change `mcpServers.daxwright.command`
   to the full path ending in `\\Daxwright\\0.4.0\\daxwright.exe`.
   Changing `Path` alone won't update it. Keep your project's TMDL folder
   in `args`. If you use the bundled sample, update its path to `0.4.0` too.
3. Add `"impact"` to your model tool list to trace callers. **For offline
   use**, put `"--offline"` after `"mcp"` and before the model. A tool list
   alone doesn't prevent live `check`. A saved schema exposes only `check`.
4. Rebuild the optional [fixture helper](#build-from-source) from the same tag.
   Keep ownership records for cleanup. Update CI and other fixture readers
   before sharing fixtures with `calendars`. Refresh the [skill](#install-the-agent-skill)
   if you copied it into a project.
5. Check [caller changes in 0.4.0](docs/releases/v0.4.0.md#changes-for-callers).
   From 0.2.0 or earlier, also read the [0.3.0 upgrade notes](docs/releases/v0.3.0.md).
   From 0.1.x, also review [what to rerun and API changes in 0.2.0](docs/releases/v0.2.0.md).
   If upgrading from before 0.1.2, also accept `tests.source` and
   `tests.injectedDefinitions` in [test results](docs/commands.md#run-a-test-suite).
   Restart the terminal and client. Check `daxwright --version` and
   [inspect the connected tools](#configure-github-copilot-cli) before
   removing the old folder.

### Build from source

Install [Git](https://git-scm.com/downloads) and [stable Rust](https://rustup.rs/).
On Windows, accept the prompt for C++ build tools. In a new PowerShell window:

```powershell
git clone --branch v0.4.0 https://github.com/savoy9/daxwright.git
cd daxwright
cargo install --locked --path crates/dax-cli
```

The first build can take several minutes. To install without the examples:
`cargo install --locked --git https://github.com/savoy9/daxwright --tag v0.4.0`.
The CLI package on `main` is now `daxwright`; it is not yet on crates.io.

Neither install includes the optional .NET helper. For Desktop, hosted
or kept fixtures, [build the helper from source](crates/dax-test/#local-fixtures)
with the .NET 8 SDK or newer. Use the `v0.4.0` source tag with the ZIP.

### Check the sample

For app queries, [check a folder of `.dax` files and run a file with
typed parameters](docs/commands.md#query-files-and-parameters). With a
live target you don't need a TMDL folder. Run
[`daxwright check --project --strict`](docs/commands.md#check-a-dax-interact-project)
to check a whole app offline using its `dax-interact.config.json`.

Each depot can claim up to five units. You're writing an **Eligible Units**
measure for the synthetic DispatchLab model. Each depot looks right,
but the grand total stops at **5**.

**Offline.** From the extracted folder or repository root, check the
measure's expression and look up what it counts. No Power BI or .NET needed:

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
$before = 'MIN ( [Total Units], 5 )'
daxwright check $model --expression $before
(daxwright lookup $model --name '[Total Units]' | ConvertFrom-Json).objects.expression
```

```text
{"status":"ok","diagnostics":[],"truncated":false,"coverage":{"checked":{"expressions":1},"skipped":{}}}
SUM ( Dispatch[Units] )
```

`check` finds no errors. But at the grand total, `[Total Units]` sums
units across **all** depots, so `MIN` applies the cap only once.

### Check the total in Power BI

**Power BI Desktop (Windows).** [Open a copy of `DispatchLab.pbip` and
find its port](docs/commands.md#connect-to-desktop). In the same PowerShell
window, replace `12345` with that port. `DEFINE` adds the measure for this
query only, without changing the model.

```powershell
$port = 12345
@"
DEFINE MEASURE Dispatch[Eligible Units] = $before
EVALUATE SUMMARIZECOLUMNS (
    ROLLUPADDISSUBTOTAL ( Dispatch[Depot], "Total" ),
    "Units", [Total Units], "Eligible", [Eligible Units]
)
ORDER BY [Total], Dispatch[Depot]
"@ | daxwright run --desktop $port --query -
```

Read `engine.queries[0].resultSets[0]` (values shown without type tags):

| Dispatch[Depot] | [Total] | [Units] | [Eligible] |
|---|---|---:|---:|
| East | false | 13 | 5 |
| North | false | 5 | 5 |
| West | false | 3 | 3 |
| | true | 21 | 5 |

The total should be **5 + 5 + 3 = 13**. Use `SUMX` to cap each depot
separately, then add the results. Compare both versions in Desktop:

```powershell
$after = 'SUMX ( VALUES ( Dispatch[Depot] ), MIN ( [Total Units], 5 ) )'
$diff = daxwright equiv --desktop $port $before $after --column 'Dispatch[Depot]' | ConvertFrom-Json
$diff.engine.comparison.summary
$diff.engine.queries | ForEach-Object { $_.resultSets[0].rows[0][0].value }
```

```text
1 difference found. Compared 5 matched rows.
5
13
```

`equiv` exits 1 here because the totals differ (before, then after).
All three depots still agree, and both versions return blank for the
blank depot filter. [See how `equiv` samples filters](docs/commands.md#compare-a-rewrite).

**Service instead of Desktop:** For a copy of DispatchLab on an
[XMLA-enabled capacity](https://learn.microsoft.com/fabric/enterprise/powerbi/service-premium-connect-tools),
sign in with the [Azure CLI](https://learn.microsoft.com/cli/azure/install-azure-cli)
(`az login`) and replace `--desktop $port` with
[`--service` plus the workspace URL and model name](docs/commands.md#run-dax).
**Keep query results, definitions and replay DAX out of logs, commits and issues.**

## Install the agent skill

The [Daxwright skill](skills/daxwright/SKILL.md) tells an agent which tools
to use in your model or Rayfin app repository. It works with the CLI, the
[MCP server](#register-the-mcp-server) or both. It doesn't install either.

Copy the **whole `skills/daxwright` folder**, including `references/`,
from this checkout or the Windows ZIP into
`.agents/skills/` at the root of your project.
The entry point is `.agents/skills/daxwright/SKILL.md`. It links to short
guides that the agent reads only for the task at hand. For personal
use across projects, copy it to `~/.agents/skills/daxwright/` instead.
See the supported locations for [GitHub Copilot](https://docs.github.com/en/copilot/concepts/customizations/agent-skills)
and [Codex](https://developers.openai.com/codex/skills/).

Start a new agent session in the project and try: **Use the daxwright skill
to find which queries and tests a measure change could affect before editing.**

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
the same PowerShell window. You don't need the sample. For all eleven tools,
set `$model` to your project's TMDL `definition` folder, not a `.pbix` file
or the whole `.SemanticModel` folder.

- **Live only:** Set `$model = $null`. Pass `target` to `check`
  and [inline cases](docs/commands.md#run-a-test-suite) to `test`. A local
  model is needed for `lookup`, `impact`, offline model checks, local edits and
  [DuckDB tests](docs/commands.md#run-expected-results-over-mcp). The first
  DuckDB call installs packages with npm and Git.
- **Offline only:** Keep the folder and use `tools = @('check', 'lookup', 'impact')`.
  For [app queries](docs/commands.md#check-app-queries-without-signing-in)
  instead, set `$model` to the saved `.json` schema and `tools = @('check')`.
  In either case, **replace `$serverArgs = @('mcp')` in the example below with
  `$serverArgs = @('mcp', '--offline')`**. The tool list alone allows live `check`.

Append `--root` and
the app folder to the server arguments to [read app queries and suites](docs/commands.md#register-the-mcp-server)
outside the model, including with a saved schema or no local model.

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
            tools = @('check', 'lookup', 'impact', 'run', 'test', 'equiv', 'probe', 'explain', 'diverge', 'why_blank', 'profile')
        }
    }
} | ConvertTo-Json -Depth 4
New-Item -Path .mcp.json -ItemType File -Value $config
copilot mcp get daxwright
```

`copilot mcp get` shows configuration, not what the server provides.
Start `copilot` in this folder and use `/mcp get daxwright` to inspect
the connected tools. With a TMDL folder, ask it to look up a measure by
name and check its expression. With a saved schema, ask it to check a query.

### Make a first live call

With [DispatchLab open in Desktop](#check-the-total-in-power-bi), replace
`12345` with its port. Ask Copilot: **Use Daxwright's `equiv` tool with
these arguments. How did the grand total change? Did any depot change?**

```json
{
  "target": {"desktop": 12345},
  "left": "MIN ( [Total Units], 5 )",
  "right": "SUMX ( VALUES ( Dispatch[Depot] ), MIN ( [Total Units], 5 ) )",
  "columns": ["Dispatch[Depot]"]
}
```

Supply a `target` on **each live call**. For the service, use the workspace
XMLA URL and model name after `az login`. See [MCP arguments and results](docs/commands.md#register-the-mcp-server).

## Project resources

[CLI and MCP reference](docs/commands.md) | [Contributing](CONTRIBUTING.md) |
[Roadmap](docs/roadmap.md) | [Glossary](GLOSSARY.md) |
[Design decisions](docs/adr/) | [MIT license](LICENSE)
