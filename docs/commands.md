# CLI and MCP reference

[Install Daxwright 0.4.0](../README.md#install-and-try-it-offline) for the
CLI and all eleven MCP tools. Run `daxwright --help` for all commands or
`daxwright <command> --help` for its flags. These PowerShell examples use the synthetic DispatchLab model;
replace the sample port or workspace and model with your own target.

**[Upgrading](../README.md#upgrade-to-040)?** Update the
executable path in `.mcp.json` and [check exit codes and JSON readers](releases/v0.4.0.md#changes-for-callers).
For offline use, start the server with
`daxwright mcp --offline <TMDL folder|model.bim|model.vpax>` or `daxwright mcp --offline schema.json`.
Allowing only `check` and `lookup`
in your client no longer prevents `check` from reading live metadata.

| Task | Command | MCP |
|---|---|---|
| [Check a model, expression or query](#check-dax) | `check` | Yes |
| [Save or compare visible model metadata](#check-app-queries-without-signing-in) | `schema` | CLI only; offline MCP can check queries with the file |
| [Lint DAX and relationships offline](#lint-dax) | `lint` | Folder `check` with `lint: true` |
| [Format model DAX, queries and expressions offline](#format-dax) | `format` | No |
| [Find definitions](#find-definitions) | `lookup` | Yes |
| [Use the language server in an editor](#use-the-language-server-in-an-editor) | `lsp` | No |
| [Trace change impact](#trace-change-impact) | `impact` | Yes |
| [Rename an object](#rename-an-object) | `rename` | No |
| [Stage measure families as TMDL](#stage-measure-families-as-tmdl) | `generate` | No |
| [Share private functions](#share-private-functions) | `library` | No |
| [Evaluate DAX or preview edits](#run-dax) | `run` | Yes |
| [Test expected values or snapshots](#run-a-test-suite) | `test` | Existing model or local DuckDB fixtures; no snapshots |
| [Find gaps in measure tests](#find-gaps-in-measure-tests) | `mutate` | No |
| [Search for a counterexample](#search-for-a-counterexample) | `counterexample` | No |
| [Make a shape recipe from a VPAX](#make-a-shape-recipe) | `fixture generate` | No |
| [Deploy, list or remove a kept Import model](../crates/dax-test/#kept-import-fixtures) | `fixture` | No |
| [Compare two versions](#compare-a-rewrite) | `equiv` | Yes |
| [Debug a visual cell](#explain-a-visual-cell) | `probe`, `explain`, `diverge`, `why_blank` | Yes |
| [Measure a query](#profile-a-query) | `profile` | Yes |
| [Group or compare query captures offline](#match-queries-offline) | `match` | No |
| Recover a [trace](../crates/dax-profile/#recovering-a-trace) or [fixture](../crates/dax-test/#fixtures-and-targets) | `cleanup` | No |

## Connect to Desktop

On Windows, open your model in Power BI Desktop and keep it open. For
the sample, enable Power BI Project (PBIP) support and open a copy of
`benchmarks/agent-eval/DispatchLab.pbip` with its adjacent report and model
folders. Refresh if the calculated table hasn't loaded.

If this is the only local Analysis Services process, run in PowerShell:

```powershell
Get-NetTCPConnection -State Listen -OwningProcess (Get-Process msmdsrv).Id |
    Select-Object -ExpandProperty LocalPort -Unique
```

With multiple instances, don't guess. For the Microsoft Store edition,
[read the port file](../benchmarks/agent-eval/README.md#run-a-trial) created
when you opened your model. Check the port again after reopening Desktop.
Close the sample without saving when you're done.

## Check DAX

**Single-file models.** `daxwright check Sales.vpax --expression '[Revenue]'`
checks against the embedded `Model.bim`. You can also pass a UTF-8 `.bim`
directly. Both work with `check`, `lookup`, `lint`, `impact` (including
`--against`) and offline MCP. Use TMDL for edits, staging and `--git`.
Findings identify the object and property. Byte offsets refer to decoded
DAX (array lines joined with LF), not the JSON or ZIP file.

Without `Model.bim`, VPAX supplies only exported names and expressions.
Checks and lookups report `degraded` at best; impact needs the definition.
Storage statistics are optional and can be stale. Missing counts are
unknown, not zero. Older exports can write zero unmatched keys even
without scanning the relationship. Daxwright treats that zero as unknown
unless the export shows that statistics were enabled and the endpoints
qualified for a scan. Engine-only row numbers are not model columns.
Keep exports private. Files are limited to 64 MiB;
VPAX also allows at most 16 standard package entries and 64 MiB unpacked.

**TMDL.**
Point at the `definition` folder, not a whole repository. The command reads UTF-8 `.tmdl` files recursively, including hidden model objects, and refuses links within the folder.

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright check $model
daxwright check $model --expression 'SUM(Dispatch[Units])'
daxwright check $model --query 'EVALUATE { [Billed] }'
'Dispatch[Units] * Dispatch[Rate]' | daxwright check $model --expression -
```

With no flag, check the model's DAX bodies and measure dependencies. `--expression`, `--query` or [`--file`](#query-files-and-parameters) checks **only** that input against the loaded model. Use `-` to read UTF-8 from stdin. A standalone expression has no home table or current row; use `DEFINE MEASURE` or `DEFINE COLUMN` in a query to supply that context. `dax-interact check` answers a different question: whether a query supports interactions.

If the folder contains [measure families](#generate-measure-families-in-memory),
loading includes expanding and checking their definitions, even for a single query.
For objects whose definitions are unavailable until deployment, see
[deploy-time names](#declare-deploy-time-names).

**Query definitions.** `check` reports duplicate names at the declaration,
even if the query never uses it. `DEFINE TABLE` can't reuse a model table,
query table or `DEFINE VAR` name. A query column can't replace a column or
model measure on its table. On a `DEFINE TABLE`, a query column and a query
measure can't share a name either. A query measure can reuse a model column's
name or override a model measure once, and `DEFINE VAR` can use a model
table's name. Names ignore case.

**Function calls.** With a complete model, `Local.Gone(1)` fails with
`unknown-function` (exit 2) even if the last `Local.*` definition was deleted.
An unknown bare name or a new member of a built-in family such as `INFO.*`
is a warning: the engine may be newer than the catalog. Use
`daxwright check $model --strict` (MCP `strict: true`) to fail on those too.
The default rule treats a wholly new dotted family as a model namespace.
When the engine cannot list model functions, unknown calls are reported as
not checked, even with `--strict`. [Saved schemas](#check-app-queries-without-signing-in)
have a separate names-only gate.

`argument-count` reports too many or too few arguments to a model or
`DEFINE` function. A default makes that position optional. For example,
`(a = 1, b) => a + b` accepts `(, 2)` but not `(2)` or `(2, )`.
`unchecked-function` means the declaration was found but its signature
couldn't be read. Argument types aren't checked.

Model functions can take `ROWS`, `COLUMNS`, `LOWESTPARENT`, `HIGHESTPARENT`
or `NONE` as `ANYREF` defaults. `check` recognizes visual arguments such as
`WINDOW(1, ABS, -1, ABS, visualAxis, NONE)` in the function body. In a
plain query, `ROWNUMBER(ROWS, ORDERBY(1, DESC))` has no visual axis.
`check` follows calls through wrappers such as `IF`, chains of functions
and `DEFINE VAR`. Value parameters default to `VAL`, so even `(x) => 1`
requires a visual calculation when called with `RUNNINGSUM(1)`. Reference
parameters such as `ANYREF` do not. An `EXPR` default matters only if
the caller omits the argument and the body reads it. Query measures are
checked even when unused. The checker stops tracing recursive or very
deep calls.

`invalid-relation` reports known bad inputs to `ROWNUMBER`, `RANK`,
`WINDOW`, `INDEX` and `OFFSET`. For example, `{1, 2}` has only generated
columns. `DEFINE TABLE T = {1, 2}` gives `T` columns that `ROWNUMBER`
and `RANK` can use, but doesn't guarantee unique rows for `INDEX`.
`VALUES(T[Value])` works for all five. The check covers direct results
and simple function parameters, not arbitrary table expressions or
conditional branches. It does not inspect the data for duplicate rows.

`check` uses the columns a model or `DEFINE` function returns when its
body fixes their names. For example, if `Local.Rows()` returns
`SELECTCOLUMNS(T, "@Val", T[A])`, `SUMX(Local.Rows(), [@Vla])` reports
`unknown-member` (exit 2). If a column might come from a table argument
or another unknown result, `unchecked-column` marks the reference as
unverified. This warning alone doesn't change the exit code.

Replace the folder with one live source. Use the local Desktop instance's port and your Windows sign-in, or a full XMLA workspace URL and model name with your existing `az login`. The service needs XMLA capacity. `check` only reads metadata; it never executes the supplied DAX, changes or refreshes the model.

If several workspaces share a name, append ` - <workspace object ID>` to
the workspace URL for `--service` or MCP `target.workspace`. Use the GUID
after `/groups/` in the workspace's Power BI browser URL, not the model ID.
Keep the spaces around the hyphen and quote the full address.

```powershell
daxwright check --desktop 12345 --expression 'SUM(Dispatch[Units])'
daxwright check --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' --query 'EVALUATE { [Billed] }' --timeout-ms 60000
```

With **Read and Build**, `run` can execute DAX without reading definitions.
If the engine requires administrator access for model metadata, `check`
uses a fixed `INFO.VIEW` metadata query. It returns `degraded` (1) for a
visible-names-only check. An unverified name is a warning, not proof of a
typo. Definite errors still refuse the check. We [tested these metadata
reads](../crates/dax-live/README.md#read-and-build) as an admin restricted
to a read role on a synthetic service model, not as a Build-only account.

Checking the whole deployed model, previewing edits with their dependents
and choosing comparison contexts need full definitions (Write). The
debugger can inspect inline DAX with visible names, but reports reduced
coverage and cannot expand inaccessible measures or verify calculation
items. `profile` needs trace permission and cold runs also need permission
to clear the model cache.

Live checks have one 30-second budget for sign-in, metadata reads and checking
DAX. Set `--timeout-ms` (MCP: `timeoutMs`) to a positive integer to change it.
On timeout, `check` returns `refused` (2) without retrying. The CLI reports
`engine.budget` and `engine.used` even on a live refusal. Metadata costs time,
not DAX queries or rows, so both counts stay zero. Elapsed time can exceed the
limit while a connection, local check, cancellation or cleanup finishes.
Folder checks take no timeout and return no `engine` report.

Desktop and the service request compressed binary XML (`SxXpress`) for queries
and metadata. Set `$env:DAXWRIGHT_NO_BINARY_XML = '1'` before running a
command or starting the MCP server to use compressed text XML (`Xpress`).
Remove the variable to restore the default. A failed request is never
replayed automatically in the other format.

Live model spans identify the `object`, `property` and, where applicable, `table` in `source` (`kind: model`). Offsets are bytes within that DAX body, not a file. An unavailable versioned rowset is named in `reason` and makes an otherwise successful check `degraded`, except for calendars below level 1701 and functions below 1702. See [coverage and comparison](../crates/dax-live/README.md).

By default stdout is one compact [CommandResult](../crates/dax-contract/daxwright.schema.json).

`coverage` counts DAX bodies by kind, for example
`{"checked":{"columns":2,"functions":1,"measures":4,"roles":1},"skipped":{}}`.
Each query file counts once; each role filter counts separately. A body
with semantic errors still counts as checked unless it relies on deploy-time
names (`partial`). A syntax diagnostic or an
incomplete model load puts the affected bodies under `skipped` instead.
Absent kinds count as zero. Counts cover the supplied input, not hidden
definitions or every name inside it.

- `ok` (0): no proven errors, not a guarantee of engine acceptance.
- `degraded` (1): read the warnings. A parser limitation skips semantic checks for that body.
- `refused` (2): errors or an input problem. Read `reason` and `diagnostics`. A load error stops checking because declarations could be missing.

Branch on `code`, not message text. Spans are zero-based, half-open UTF-8 byte ranges in the original file (including BOM and CRLF) or supplied DAX. See [coverage and missed errors](../crates/dax-semantics/README.md#checking).

### Declare deploy-time names

If you know how a measure is calculated, use a [measure family](#generate-measure-families-in-memory)
instead. It gives `check` a real expression and `impact` a dependency path.
For names only a deployment script can supply, commit `daxwright.external.json`
beside `definition/` (inside any other TMDL folder). This is source, not a
deployment part. Neither single-file models nor live targets read it.

```json
{"tables":["Stage *"],"measures":["* PM","Closing Balance"]}
```

Use bare names without DAX quotes or brackets. Each optional array matches
whole names ignoring case. `*` matches zero or more characters; include at
least one literal non-space character. Unknown fields and invalid patterns
are errors. Keep patterns narrow: `* PM` also accepts a misspelled base.

`[Net PM] + SUM('Stage A'[Cost])` relies on two names. `check` returns
`degraded` (1), `coverage.externalReferences: 2`, and an `external-reference`
diagnostic at each use. The body counts under `coverage.partial`, not
`checked`. The table declaration doesn't verify `Cost`, and the measure
declaration doesn't verify its home table, type or expression. Other errors
still fail the check (2), including `[Net MP]` or an undeclared table.
Real definitions and query-local names win. An exact declaration for a
defined object warns (`stale-external`); a wildcard can still cover other
names. Neither downgrades a result on its own.

In CI run `daxwright check $model --strict` (MCP `strict: true`) on the
generated model. This skips the file entirely and also rejects unknown
functions. `lint` reports the uses and withholds fixes in affected bodies.
`rename` refuses a folder with the file: it can't update the generator or
check for collisions. Execution, including `equiv --edits`, needs actual
definitions, not a list of names.

### Generate measure families in memory

For a TMDL folder named `definition`, put `measure-families.json` **beside**
that folder, e.g. `Sales.SemanticModel/measure-families.json`. For any other
folder name, put it directly in the folder passed to Daxwright. Commit the
recipe with your sources, not as a deployment part. Fabric accepted extra
JSON files under `definition/` but omitted them from `getDefinition` after
both create and update.

For a model with `[Sales]`, `[Budget]` and `'Dates'[Day]`:

```json
{
  "families": [
    {
      "name": "annual",
      "bases": ["Sales"],
      "variants": [
        {"suffix": "PY", "expression": "CALCULATE(${base}, SAMEPERIODLASTYEAR('Dates'[Day]))",
         "description": "Prior-year ${base}"},
        {"suffix": "Growth", "name": "YoY ${base}", "expression": [
           "VAR priorValue = ${variant:PY}",
           "RETURN DIVIDE(${base} - priorValue, priorValue)"
         ],
         "formatString": "0.0%"}
      ]
    },
    {
      "name": "budget",
      "bases": ["Sales"],
      "variants": [
        {"suffix": "Variance", "expression": "${base} - [Budget]", "displayFolder": "Targets"}
      ]
    }
  ]
}
```

`measure 'Sales vs PY' = [Sales] - [Sales PY]` now binds without writing
`[Sales PY]` to disk. Each base is a source measure name, without brackets.
Names match case-insensitively. Remove a base to drop its variants on the next load.

- `suffix` is the unique key within a family. It gives the default name
  `base + space + suffix` on the base's table. Optional `name` must contain
  `${base}` and no other placeholders. For example, `"${base} | PY"` produces
  `[Sales | PY]`; other variants still refer to it by `${variant:PY}`.
- `expression` takes one DAX string or an array of lines joined with newlines.
  `${base}` and `${variant:PY}` insert **complete measure references** with
  names escaped and a table qualifier if an iterator would hide the measure.
  Use the exact key of a sibling variant, in any order.
  Write other DAX references normally, including calls to model
  functions. You can also [select installed templates](#share-measure-templates).
  There are no scripts, includes or network lookups.
- Variants inherit `description`, `displayFolder`, `formatString` (static)
  and `isHidden` unless overridden. Descriptions and folders can use `${base}`
  as plain text. Set `inheritPerspectives` to `false` to skip copying explicit
  memberships. Daxwright does not copy KPIs, detail rows or dynamic formats.
- A collision, missing base, unknown model function, missing reference,
  parser limit or circular measure dependency in a variant fails the load.
  Unknown built-ins remain warnings in a model check unless you use `--strict`.
  Check the family, base and variant in the reported JSON file. Fix the
  template, not the expanded DAX.

`check`, `lookup`, `lint`, `impact` (including `--git`), fixture tests and
edit previews use these definitions. `format` edits source DAX only. `rename`
refuses folders with a recipe: update the recipe and callers together.
The Power BI fixture helper must match the CLI. It adds the measures only
to the disconnected fixture. This does not deploy them or emit TMDL.

Live commands without `--edits` use deployed definitions only. Dev model tests
with a recipe in `--model` (even an empty selection) require full metadata
permissions and a complete matching model. They run the edit-preview
comparison and can refuse unrelated drift rather than test stale definitions.
With `--edits`, normal query-scoped preview limits
apply: a new measure with visibility or format changes can require deployment.
`equiv` needs a deployed measure to compare; a new variant can affect a
deployed caller but has no baseline of its own.

### Stage measure families as TMDL

Preview the definition for deployment, then write it to a **separate**
directory. Use an existing parent and a new or empty output directory on
the first run. Neither folder may contain the other.

```powershell
daxwright generate .\Sales.SemanticModel\definition --output .\stage\Sales.SemanticModel
daxwright generate .\Sales.SemanticModel\definition --output .\stage\Sales.SemanticModel --write
daxwright generate .\Sales.SemanticModel\definition --output .\stage\Sales.SemanticModel --check
daxwright check .\stage\Sales.SemanticModel\definition
```

For a [Power BI project](https://learn.microsoft.com/en-us/power-bi/developer/projects/projects-dataset),
deploy the staged `Sales.SemanticModel` item. It includes `definition.pbism`
and, when present, `diagramLayout.json` and `.platform` (or the legacy
`item.metadata.json` and `item.config.json` pair). Keep the source and stage
out of the same [Fabric Git](https://learn.microsoft.com/en-us/fabric/cicd/git-integration/source-code-format)
sync folder: the copied `.platform` has the same logical ID. The stage excludes
`.pbi` settings and cache, the recipe and the library lock file.

For standalone TMDL, deploy just the staged `definition/`. In either case
it contains byte-for-byte copies of the source `.tmdl` files and, for nonempty
families, `daxwright.measures.tmdl` with measures and perspective memberships.
Deployment needs no Daxwright. Run `check` separately to check all callers.

Keep editing and testing the **source**. It always expands the current recipe.
The stage alone is a snapshot. `--check` compares it to a fresh build and
refuses drift (exit 2) without writing. `added`, `modified` and `removed`
list paths relative to the output directory; `before` and `after` show the generated
TMDL, which can contain private DAX. `written` is false on a no-op.
Remove a variant or base from the recipe and regenerate; to remove all
variants use `{"families":[]}`. A missing recipe refuses generation.

If committing the stage, include `daxwright.generated.json` at its root,
preserve line endings for inputs and outputs and run `--check` in CI.
Exclude this manifest from Fabric API definition parts.
The manifest fingerprints every staged file. Restore edited, deleted or
untracked output before regenerating, or choose a fresh directory. There
is no force option. The folder swap attempts rollback on error, not crash
recovery. A degraded result with `written: true` means the new stage is in
place but cleanup failed; inspect the reported path for the previous copy.

[Generated lineage tags](adr/0016-stage-generated-measures-outside-source.md)
require compatibility level 1540 or later. Keep the family, base identity
and suffix stable when changing a generated name or expression. **Replacing
an existing measure with a recipe does not preserve its deployed tag.**
Power BI uses [lineage tags](https://learn.microsoft.com/en-us/analysis-services/tom/lineage-tags-for-power-bi-semantic-models)
to track objects across renames. Before switching, verify bindings and
customizations in downstream composite models, even if the name is unchanged.

### Read findings and annotate CI

`check` and `lint` accept `--format json|summary|sarif|azure` without changing
the exit code. For example, from the repository root:

```powershell
daxwright check $model --format summary
daxwright lint $model --format sarif > lint.sarif
daxwright check $model --format azure
```

`summary` prints one line per finding, e.g.
`T.tmdl:3:14: error [unknown-member] measure T[Y]: Cannot find 'X' in this scope.`
SARIF 2.1.0 uses file URIs or escaped relative paths and maps `info` to `note`.
Findings without a file (including inline DAX and stale config entries)
appear in `invocations[].toolExecutionNotifications`, not as unanchored results.
Use repository-relative inputs for code scanning. Azure Pipelines gets
`##vso[task.logissue ...]` for errors and warnings; advice stays ordinary text.
The formats also report input errors and incomplete checks. Keep the exit code
when redirecting output. Findings can contain model names and expressions.

For files, CLI and MCP diagnostics add a `location` at `span.start`, for example
`{"line":3,"column":14,"object":{"kind":"measure","table":"T","name":"Y"}}`.
Line and column start at 1. Columns count UTF-16 code units, so a tab counts
as one and a supplementary character as two. A leading BOM takes no column;
CRLF is one line break. `DEFINE` findings name the declaration; other query
findings belong to the query. A TMDL problem outside a named declaration
belongs to the file. Use `span`, not these display coordinates, for edits.

In a query's `DEFINE` section, qualify `MEASURE` and `COLUMN` names with a
table, e.g. `MEASURE Dispatch[Eligible Units] = 1` (`DAXP1207`). Use a bare
or single-quoted name for `TABLE` (`DAXP1208`) and an identifier or dotted
name for `FUNCTION` (`DAXP1209`). Don't start a segment with a digit.
Only calls to `T.INV.2T` and `T.DIST.2T` allow that spelling.

For example, `daxwright check $model --expression 'VAR x=1 ABS(x)'` used
to report both `DAXP1080` (missing `RETURN`) and `DAXP1005` (skipped
tokens). The CLI and MCP now return one diagnostic:

```json
{
  "code": "DAXP1080",
  "severity": "error",
  "span": {"source": {"kind": "dax"}, "start": 8, "end": 8},
  "message": "The declaration ends before this skipped text. A result expression needs RETURN before it.",
  "fix": {"replacement": "RETURN "}
}
```

When `fix` is present, replace exactly `span` in the unchanged source with
`fix.replacement`. Here the empty span inserts `RETURN ` before `ABS(x)`,
giving `VAR x=1 RETURN ABS(x)`. Check again after each edit: the parser
verified that insertion, not the whole expression. `check` never writes
changes. If `fix` is absent, don't turn a hint or spelling suggestion into
an automatic edit.

`check` explains and tries fixes for the first 32 syntax diagnostics in each
query, expression or model body, counted before grouping. Beyond that it sets
`truncated: true` and returns the remaining parser diagnostics in order,
without grouping, extra hints or fixes. This limit cuts off assistance, not
diagnostics. The separate [MCP](#register-the-mcp-server) reply size limit still applies.

## Check app queries without signing in

An app can keep one [dax-interact schema
file](https://github.com/savoy9/dax-interact/blob/main/docs/reference.md#import-a-model-schema)
beside its queries. No TMDL, project config or Power BI connection is needed
to check them. See the [synthetic app](../fixtures/app/).

**Capture once with Read and Build.** Confirm the model's case sensitivity
with its owner or collation settings. The reader's metadata doesn't reliably
report it. Use `true` instead of `false` for case-sensitive values; this
doesn't change DAX identifier matching.

```sh
daxwright schema --service "$WORKSPACE" "$MODEL" --case-sensitive false --output schema.json
```

Use `--desktop 12345` instead of `--service "$WORKSPACE" "$MODEL"` for
Desktop. The command reads four `INFO.VIEW` projections over XMLA, sorts
them and replaces the file atomically. `--timeout-ms` defaults to 30000.
It writes no expressions, row values, addresses or identities. **Review
the file before committing: names themselves can be sensitive.** It reflects
what the person who saved it could see, including ordinary hidden objects.

**Check offline.** Use a complete `.json` file from `schema` or
`dax-interact schema import`. Supply `--query` or `--file` (one query or
a folder), with [typed parameters](#query-files-and-parameters) as usual.
For example, from `fixtures/app`:

```sh
daxwright check schema.json --query 'EVALUATE VALUES(Parts[Part])'
daxwright check schema.json --file top.dax --parameters '{"n":{"kind":"integer","value":"2"}}'
daxwright check schema.json --file typo.dax
```

The first two return `degraded` (1) with no diagnostics: only visible
names were checked. The third reports `unknown-member` at bytes `[24,31)`
of `typo.dax` (`[Unist]`). It's a warning, not proof of a typo. The schema
may be stale or omit objects hidden from its reader. It has no measure
expressions, model functions, calendars or calculation items. Definite
errors such as missing parameters or `EVALUATE [Total Units]` still
return `refused` (2). This never runs the query or checks its results.

**CI without credentials.** Run this one command in Bash or PowerShell
from `fixtures/app`, or point it at your app's schema and query folder:

```sh
daxwright check schema.json --file queries --strict
```

With a saved schema, `--strict` and exit **0** (`ok`) mean the
names-only gate passed, not that the query will run. The JSON includes a
`schema-coverage` note. Exit **1** (`degraded`) means a table, column or
measure couldn't be verified against the file (try `--file typo.dax`),
or a parser limit prevented checking. Exit **2** (`refused`) covers errors
such as invalid input or missing parameters. Truncated results never pass.

An unknown function, a name that could be a calendar in that argument
position, or a possible generated KPI measure for a known measure is
reported as `Not checked` and doesn't fail the gate. If a name could be
either a table or a calendar, the gate gives it the benefit of the doubt.
A qualified column like `Parts[Missing]` still fails, even in a date
function. Calculation item values and measure definitions aren't checked.

**Check for drift in a signed-in job.** Use the same identity and case
setting. `--check` compares the saved and live projections without writing;
array order and whitespace don't matter. A difference refuses (2). Review
and rerun without `--check` to refresh. This compares metadata, not model
identity, data refreshes, expressions or a new case setting the owner hasn't
reported. Other exporters may include system row-number columns or omit
measure types; those also count as differences.

```sh
daxwright schema --service "$WORKSPACE" "$MODEL" --case-sensitive false --output schema.json --check
```

Missing arrays, missing import fields, duplicate names, conflicting types
or broken references refuse. A consistent subset with no truncation marker
cannot be distinguished from complete input offline.

### Check a dax-interact project

From the app or a subfolder, opt in to the nearest
[`dax-interact.config.json`](https://github.com/savoy9/dax-interact/blob/bf51c4589d046e4b22a952eab0ec92b4cee17ef8/docs/reference.md#project-configuration).
No sign-in, Node or separate dax-interact installation is needed.
Try this in [the two-model example](../fixtures/project/):

```sh
daxwright check --project --strict
```

`parts.dax` uses the default saved schema. `stock/top.dax` uses the
`stock` schema and `@n = 2`. The gate skips `archive/old.dax`. Remove
the exclusion to see a missing column (exit 1). In a Bash CI step use
the command as the last line or `exit $?` immediately afterward. In a
PowerShell script follow it with `exit $LASTEXITCODE`.

The CLI uses dax-interact's Rust resolver. Paths start at the config,
not the working directory. `include` defaults to `["**/*.dax"]`;
`exclude` subtracts files. Project defaults, matching `queries` globs
and exact paths apply in that order. A named model replaces the default
schema. Parameter names match case-insensitively; an override replaces
one whole binding. Equally specific conflicting settings, unknown keys
or models, duplicate keys, unmatched includes or query rules, and an
empty selection refuse (2). Exclusions need not match. Each checked
file needs a saved schema; syntax-only checking isn't supported.

`--strict` forces the [names-only gate](#check-app-queries-without-signing-in)
for every file. Otherwise each file uses its resolved `strict` setting
(default `false`, so even a clean non-strict check returns 1). The
highest exit code wins. Diagnostics use absolute file paths and UTF-8
byte offsets. A bad default points to the reference in that query and
doesn't prevent checking the others.

**Project defaults only.** Only referenced parameters are taken from
the config. For `kind: "scalar"`, JSON booleans, signed 64-bit integer
literals and strings map to Boolean, integer and text. Integers never
pass through a double. A bound column's saved type takes precedence
over `column.dataType`: date/time fields take ISO dates or local
timestamps, and fractional numbers need a double or currency type.
Currency must fit exactly in ten-thousandths. Missing or `null` defaults
and `onEmpty: "error"` or `"elide"` don't supply a value. For an
ambiguous or missing scalar, provide a typed case value or rewrite
first. `filterValues`, `filterTable` and `filterSlot` always need
dax-interact to rewrite the query first.

Without `--project` nothing is discovered. Only CLI `check` and `test`
accept it. MCP doesn't read the config. `run`, `equiv` and `profile` still take explicit typed
parameters, so both sides of a comparison use the same inputs.
Daxwright doesn't apply targets, bindings, filters or highlights or
check whether an interaction reaches the query.

## Query files and parameters

Use `--file` instead of `--query` with `check`, `run`, `equiv --compare`, `profile`, `probe`,
`explain` or `why_blank`. A live target needs no local model, app project
or interaction config. For example, if `src/queries/orders/top.dax`
contains `EVALUATE TOPN(@n, Dispatch, Dispatch[Units], DESC)`:

```powershell
$p = '{"n":{"kind":"integer","value":"10"}}'
daxwright check --desktop 12345 --file src/queries --parameters $p
daxwright run --desktop 12345 --file src/queries/orders/top.dax --parameters $p
daxwright profile --desktop 12345 --file src/queries/orders/top.dax --compare-file candidate.dax --parameters $p
```

`check` also accepts a folder, recursively checking UTF-8 `.dax` files
against one model. `span.source` has `kind: "daxFile"` and `path`; byte
offsets count from the start of that file. A folder uses the union of its
parameter names. A name unused anywhere in the folder is an error.
Each side of `profile --compare` or `--compare-file` must use the same
supplied names. These comparisons time queries; use [whole-query `equiv`](#compare-whole-queries)
with the same inputs to check results without trace permission.

Use the same `parameters` object in MCP (`query` or [`queryFile`](#register-the-mcp-server)) and
[on a test case](../crates/dax-test/#run-a-suite). Names omit `@` and
match without regard to case. Missing, duplicate or unused bindings are
errors. A missing name points to its first use. Values use the same
typed scalars as `run` results, never inferred from untagged JSON:

```json
{
  "label": {"kind":"string","value":"2026-01-01"},
  "n": {"kind":"integer","value":"9007199254740993"},
  "price": {"kind":"currency","value":"12345"},
  "ratio": {"kind":"double","value":"1.25"},
  "active": {"kind":"boolean","value":true},
  "start": {"kind":"dateTime","value":"2026-01-01T00:00:00.010"},
  "missing": {"kind":"blank"}
}
```

Quote numbers. `currency` is signed ten-thousandths (`"12345"` means
1.2345). Use finite doubles other than negative zero and zone-free ISO
date/times from 0100-01-02 through 9999-12-31 in exact 10 ms steps.
`blank` is distinct from `""`. Lists and tables need rewriting by
`dax-interact` before checking or running the resulting DAX.

Power BI receives XMLA parameters, not interpolated text. Generated
replays bind only the names still present. `profile --equiv` checks bindings
against both queries after expanding `[__equiv]`, so parameters can appear
in the scalar expressions. With bindings it omits the separate scalar
equivalence recommendation. Scalar `equiv` and
`diverge` do not take bindings. DuckDB reports parameterized cases as
`notRun`. Keep command history, results, snapshots and traces private.
For bound queries the driver withholds engine messages that can quote
values; use the error code and source span when available. Query IDs
describe text, not the parameter values.

## Format DAX

`format` is CLI only. Give it a `.dax` query, a TMDL model folder or a
single `.tmdl` file. A folder
selects **both** kinds recursively, treating all its TMDL as one model.
Files are formatted in place. Text arguments and standard input write
only DAX to standard output.

```powershell
daxwright format $model --check
daxwright format $model --git HEAD
daxwright format $model --against previous/definition
daxwright format src/queries/orders.dax
daxwright format src/queries --check
daxwright format src/queries --git HEAD
daxwright format src/queries --against previous/queries
'evaluate {1+2}' | daxwright format -
daxwright format --expression 'sum(T[C])+1'
```

The last command prints `SUM ( T[C] ) + 1`. Use `--expression -` for an
expression on standard input, `--query <DAX>` for query text or `--query -`
as a synonym for `-`. No model, parameter values or engine are required.
The [DaxParse formatter](https://github.com/savoy9/DaxParse-RS/blob/v0.6.2/docs/format.md)
changes spacing, line breaks and keyword and known function casing. It
keeps comments and `@name` parameters, reparses its output and checks the
tokens before returning text. This is not a semantic check or a lint fix.

In TMDL, `measure Total = sum(T[C])+1` becomes `measure Total = SUM ( T[C] ) + 1`.
The formatter uses the same DAX bodies as offline `check`, including calculated
columns and tables, functions, calculation groups, role filters, detail rows,
KPIs, data coverage and dynamic format strings. Supply the full folder when
declarations or references span files. Existing blocks stay indented or fenced;
an inline expression that needs several lines gets a fenced block, switching
an explicit `expression:` to `expression =` if necessary. Before
replacing a file, `format` rereads each edit and checks that all bytes outside
the edits match, including M code, descriptions, properties and annotations.

`--git <revision>` compares against committed files under the input path;
`--against <folder>` compares against an earlier folder. Both include new
and untracked inputs. In a model folder the unit is **one expression**,
matched by table, object and property, even across files. Changing a measure's
format string won't reformat its value. Queries are compared by relative path
and formatted as whole files. A single file uses the same filename in the
baseline. Git checkout differences between LF and CRLF don't count.

`--check` writes nothing and lists files and model objects that need formatting on standard
error. Exit codes: 0 for success, 1 for differences in check mode, 2 for
errors. A DAX syntax error reports the input, line and column (relative to
the expression for model DAX). Invalid expressions stay unchanged; valid
siblings can still be formatted. A TMDL load error stops model edits. A
failed round trip or write leaves that file unchanged. Only
changed files are replaced. UTF-8 input keeps its optional BOM, line ending
style and presence or absence of a final newline.

Use the same `daxlint.yaml` as [lint](#lint-dax). Discovery starts in the
input folder, the file's parent or the current directory for text, and
stops at the Git root (no parent search outside Git). `--config <file>`
overrides discovery. Each command ignores the other's section. All three
settings are optional; these are the defaults:

```yaml
format:
  line_width: 100
  compact_parentheses: false
  leading_commas: false
```

Width is a positive target, not a hard limit. Set `compact_parentheses`
to `true` for `SUM(T[C])` instead of `SUM ( T[C] )`, or `leading_commas`
to `true` to put commas at the start of continuation lines.

## Lint DAX

`check` asks whether DAX is valid. `lint` flags conventions and possible
mistakes, not errors in the language. Neither runs the DAX. Start without
configuration, sign-in or a network connection:

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright lint $model
daxwright lint $model --expression 'IFERROR([Billed], 0)'
daxwright lint $model --query 'EVALUATE TOPN(10, Dispatch, Dispatch[Units])'
daxwright lint $model --rule iferror
daxwright lint $model --init
```

`--init` creates `daxlint.yaml` in the input folder (or a query file's
parent folder) with every built-in
rule commented out. It won't overwrite a file. Keep the `rules:` line and
add just the changes you want under it, for example:

```yaml
rules:
  iferror: error
  use-summarizecolumns:
    severity: warning
    pattern: ADDCOLUMNS(SUMMARIZE($...), $...)
    message: Consider SUMMARIZECOLUMNS and compare results with equiv.
    bad: ADDCOLUMNS(SUMMARIZE(Dispatch, Dispatch[Units]), "Bill", [Billed])
    good: SUMMARIZECOLUMNS(Dispatch[Units], "Bill", [Billed])
```

Run the expression again: `iferror` now exits 2. Try the new rule:

```powershell
daxwright lint $model --expression 'ADDCOLUMNS(SUMMARIZE(Dispatch, Dispatch[Units]), "Bill", [Billed])'
daxwright lint $model --rule use-summarizecolumns
```

The CLI uses the nearest `daxlint.yaml` from the model folder (or the query
folder when there is no model) through the
Git root, or only the folder outside Git. `--config <file>` selects one file
instead (also for `--init` and `--rule`). `--rule` prints the effective YAML
definition. Commit only overrides: unlisted rules and fields inherit updates.
For MCP use `check` with `{"lint":true,"expression":"[Billed] / 0"}` **instead**
of a validity check. It reads only the startup folder's config, never a
parent, explicit path or live target. Omit the expression for the whole
model. Both interfaces also accept a query instead (`--query` on the CLI).
As with `check`, `-` reads DAX from stdin. Single inputs skip model-wide rules.

### Lint app queries

```powershell
daxwright lint src/queries/orders.dax
daxwright lint --file src/queries
daxwright lint $model --file src/queries
daxwright lint $model --file src/queries/orders.dax --parameters '{"n":{"kind":"integer","value":"10"}}'
```

`--file` uses the [same reader as check](#query-files-and-parameters), including
recursive folders and UTF-8 byte spans in each `daxFile`. A positional folder
with no TMDL files also works. If it contains both, the positional folder
selects the model; use `--file` to select the queries. Add the model folder
before `--file` for model-dependent findings such as measure overrides.
Lint never runs the query or requires values for `@parameters`. Optional
typed bindings are checked for valid input and unused names across the
folder. Use `check` to require a complete set.

For example, `TOPN(10, Dispatch, Dispatch[Units])` chooses rows but doesn't
guarantee their order. If order matters, end that `EVALUATE` with
`ORDER BY Dispatch[Units] DESC`. A separate result set's ordering doesn't count.

### Rules and settings

The default severities are `warning` and `info`. Either exits 0 (`ok`).
Use `error` to fail CI (`refused`, 2), or `off` to disable a rule. Bad input,
including unknown rules and settings, also exits 2. If syntax recovery or
fingerprinting prevents full coverage, expect `degraded` (1) unless there
are errors. Run `check` separately for validity.

| Rule | Default | What triggers it |
|---|---|---|
| `unused-variable` | warning | A `VAR` with no reference in its scope |
| `evaluateandlog` | warning | An `EVALUATEANDLOG` call |
| `calculate-variable` | warning | The first argument of `CALCULATE` is a variable, already evaluated |
| `filter-table` | info | A direct whole-table `FILTER` with a simple column comparison in a calculation filter argument. Skips `ALL`/`ALLSELECTED` and calculations that directly reference other tables, since expanded-table effects can be intentional |
| `manual-time-intelligence` | info | Shifting a recognizable date by 30, 31, 90, 92, 365 or 366 days (including a constant passed to a model function), testing for leap years by hand, or shifting the year or month while rebuilding a date |
| `sumx-values` | info | `SUMX(VALUES(Items[Color]), 1)` counts rows. Consider `COUNTROWS(VALUES(Items[Color]))`. This YAML pattern also matches `VALUES` of a table, where the rows need not be distinct |
| `iferror`, `iserror` | warning | Calls to `IFERROR` or `ISERROR`, respectively |
| `lookupvalue-filter` | warning | An active bidirectional or many-to-many relationship can filter the result table even though `LOOKUPVALUE` removes local filters. For calculated columns, requires a row on the filtering side. Skips searches on that row's relationship key |
| `lookupvalue-directquery` | warning | `LOOKUPVALUE` in a calculated column or RLS filter on a known DirectQuery table, not a measure. [Microsoft documents this as unsupported](https://learn.microsoft.com/en-us/dax/lookupvalue-function-dax#remarks); accepting the model definition does not establish runtime support |
| `lookupvalue-related` | info | A single search on the current row's active many-to-one Import relationship key, without an alternate result. Skips relationship overrides and `RANKX` without an explicit value. Consider `RELATED` |
| `lookupvalue-iferror` | info | `IFERROR(LOOKUPVALUE(...), fallback)`. An alternate result also handles no match (normally BLANK), but does not catch every error. The general `iferror` rule is independent |
| `duplicate-measure` | info | Each measure after the first with the same [exact ID](#query-ids) syntax, not necessarily the same result. Excludes single literals, often placeholders |
| `unqualified-column` | warning | A bound model column written without its table, including in role filters and calculated columns. `LOOKUPVALUE` search columns use the result table. Skips virtual columns without a table and Power BI's generated date calculations |
| `qualified-measure` | info | A measure whose table prefix can safely be omitted |
| `divide` | info | `/` with a potentially zero denominator. `possible-zero` recognizes nonzero numeric literals, simple variable initializers, positive `MAX` bounds and direct `IF` guards. `always` flags every `/` |
| `inactive-relationship` | info | No `USERELATIONSHIP` activation found in model DAX (not a claim about reports) |
| `relationship-type` | warning | Both endpoint types are known and differ |
| `userelationship-rls` | warning | Names the role and filtered endpoint. `include-propagated` (default) also covers filters that reach an endpoint through active security paths, identifying the home table when applicable. Use `endpoints` for direct endpoint filters only |
| `topn-order-by` | warning | A query returns `TOPN` rows without `ORDER BY` on that `EVALUATE`. Skips internal uses such as `COUNTROWS(TOPN(...))` |
| `summarize-extension` | info | A query adds named expressions in `SUMMARIZE` rather than just grouping |
| `format-output` | info | `FORMAT` supplies an output column, turning the value into text. Skips formatting confined to filters or sort keys |
| `unbounded-table` | warning | `EVALUATE` returns a whole table directly or through a variable, without a row limit |
| `shadowed-measure` | info | A query defines a measure with the name of a model measure |
| `repeated-query-measure` | info | A later file defines the same measure name and normalized expression. The finding names the first file; check local dependencies before moving it |
| `multiple-evaluate` | off | A second `EVALUATE` in a query. Set to `warning` or `error` for clients expecting one result set |
| `comments` | off | Set `all` or `todo` to warn on every DAX comment or only those containing `TODO` (case insensitive) |
| `keepfilters` | off | `always` asks for `KEEPFILTERS` on bare columns, binary, unary and `IN` predicates and catalogued scalar calls such as `CONTAINSSTRING` that read a row column in `CALCULATE` or `CALCULATETABLE`. Skips tables and modifiers. `only-needed` also skips bare Boolean columns and single-column equality to a scalar such as `MAX(T[K])`, `SELECTEDVALUE(T[K])` or `MAXX(T, T[K])`. If lint can't tell which columns an iterator supplies, it assumes its row reads are local. This is a convention, not proof that intersection is intended |
| `add-zero`, `coalesce-zero` | off | `$value + 0` or `COALESCE($value, 0)` can turn blanks into zero |
| `format-measure` | off | `FORMAT` inside a model or query measure, not in a standalone expression |
| `variable-prefix`, `return-result` | off | Require a case-sensitive `prefix` (default `_`) on `VAR` names, or `RETURN Result` bound in the same block. With both enabled, the returned `Result` is exempt from the prefix |
| `nested-if` | off | An `IF` directly in another `IF`'s else branch. Consider `SWITCH(TRUE(), ...)` |
| `calculate-depth`, `measure-length` | off | First call beyond 2 nested `CALCULATE`/`CALCULATETABLE` calls per path, or more than 50 lines from first to last token of a model or query measure |
| `large-table-iterator`, `high-cardinality-iterator` | off | A row iterator such as `SUMX` takes a table with over 10 million rows or `VALUES(column)`/`DISTINCT(column)` with over 100,000 distinct values |

Set a limit, prefix or policy to enable a warning, or give an explicit severity:

```yaml
rules:
  keepfilters: only-needed
  variable-prefix: {prefix: v_}
  measure-length: {limit: 30, severity: error}
  large-table-iterator: 5000000
  high-cardinality-iterator: 50000
```

Run `daxwright lint model.vpax`, or `daxwright lint $model --stats deployed.vpax`
to keep the TMDL definitions and locations. The latter matches table and column
names exactly, including case, ignores extra objects and never guesses renames.
Size findings follow ordinary findings, largest count first. They show the
exported number and extraction date (or `date unknown`), not the rows scanned
in a particular filter context. Missing counts aren't zero: lint adds one
`missing-statistics` info per unevaluated rule, naming the first affected
input if any. This doesn't change the exit code. An unreadable or invalid
`--stats` file still exits 2. Limits are nonnegative integers; equality passes.

`manual-time-intelligence` can't tell whether every offset means a calendar
period. It skips range bounds, whole weeks, calculated tables and arithmetic
on numeric sequence columns. See SQLBI's [month](https://www.daxpatterns.com/month-related-calculations/),
[week](https://www.daxpatterns.com/week-related-calculations/) and
[custom calendar](https://www.daxpatterns.com/custom-time-related-calculations/)
patterns. For **one date**, compare `TODAY() - 365` with `EDATE(TODAY(), -12)`.
For **a period**, consider a time intelligence function. Shifting a set with
`SAMEPERIODLASTYEAR` can extend it at month end. For a fixed-length trailing
window, shift its end first, then build the window. Use `equiv` around
February 28 and 29 and other month ends before changing results.

On a synthetic Power BI model, `SUMX(VALUES(c), 1)`, `DISTINCTCOUNT(c)` and
`COUNTROWS(VALUES(c))` all counted a stored blank and all returned BLANK
with no rows. With two lookup keys and an unmatched fact key, they returned
**3, 2 and 3** respectively. `DISTINCTCOUNT` missed the relationship's
extra blank row. Neither rule offers an automatic edit.

Power BI rejected `USERELATIONSHIP` on a synthetic model both when a role
filtered the lookup table directly and when the filter reached it from the
measure's home table. Moving the measure didn't remove that restriction.
Filtering a disconnected home table left both totals and sliced results
unchanged, so the rule skips that case. This isn't a general RLS analysis:
verify the result under the named role.

Use a single severity or option, or a map for multiple settings. To ignore
a rule for one object even after earlier edits, copy `location.object`
exactly (including case and table). To ignore one occurrence, copy its
`span.start` and the file path **relative to the model** (for query files,
relative to the query folder or the single file's parent):

```yaml
rules:
  divide:
    option: always
    severity: warning
    ignore:
      - object: {kind: measure, table: Dispatch, name: Rate}
      - object: {kind: function, name: Local.Ratio}
      - {file: tables/Dispatch.tmdl, start: 123}
  userelationship-rls: endpoints
  evaluateandlog:
    message: Remove EVALUATEANDLOG before opening a PR.
```

Each `object` entry suppresses all occurrences of that rule on that owner,
not its children. Identically named query declarations match in every
selected file. Offset entries still match only that UTF-8 byte offset.
After a complete model run, `unused-ignore` warns for unmatched model objects
and TMDL offsets. Query-file runs check selected file offsets, query-wide
entries and objects declared in those queries. Inline queries honor object
ignores, but inline DAX and incomplete runs don't report stale entries.
`diagnostics[].code`
is the rule name. The [same span and replacement contract](#check-dax)
applies. Mechanical suggestions are checked by binding the edited DAX again.

### Apply lint fixes

```powershell
daxwright lint $model --fix
daxwright lint $model --fix --rule unqualified-column --write
daxwright lint $model --file src/queries --fix
```

`--fix` previews one batch of `edits` in JSON. Add `--write` to apply it.
`written` says whether files changed. Diagnostics and exit codes describe
the original files in preview and the remaining findings after writing.
With `--fix`, `--rule` limits edits instead of printing the definition.
Use TMDL or `.dax` files, not inline DAX, BIM or VPAX. With a TMDL folder,
`--stats` supplies the same read-only counts for preview and after writing.

Only checked column and measure qualifications, unused variables and
configured comment removals can change. A `lint-ignore` comment protects
the whole expression or query file from fixes. A deleted variable absorbs
edits inside it. If all variables in a top-level model expression are unused,
a second run can remove the last `VAR` and `RETURN` together. Review the
last declaration in a `DEFINE` section or nested scope manually. `skipped`
explains deferred edits and expressions or queries whose fixes didn't verify.
An existing error in untouched DAX doesn't block other fixes. Conflicting
spans, a failed reload, changed owners or stale files stop the whole write.
Patterns and changes that could affect
results stay advisory: compare with `equiv`. Don't delete measures based
on model usage, since reports aren't visible.

### Write a pattern

`iferror`, `lookupvalue-iferror`, `iserror`, `evaluateandlog`, `sumx-values`,
`add-zero`, `coalesce-zero`, `format-measure` and `nested-if` are editable
patterns. Use `scope: measure` to restrict a pattern to measure bodies
(`scope: all` otherwise). The other
built-ins use code and accept only severity, `ignore` and the listed options.
New rules need a lowercase name (letters, digits and hyphens), `severity`,
`message`, `pattern`, `bad` and `good`. Each example is a DAX expression:
`bad` must contain a match and `good` must not. Every load tests the merged
definition, even for a disabled pattern. No model or engine is needed for
those tests. Patterns never supply fixes.

Patterns match syntax subtrees, not substrings. Whitespace, comments and
ASCII name case don't matter; parentheses, argument order, explicit omissions
and string literal case do. `$x` matches one subtree. Reuse a name for the
same syntax, e.g. `IF($condition, $x, $x)`. `$...` stands for zero or more
argument slots, once per list. `FORMAT($value, $format)` won't match a
third argument; `FORMAT($value, $format, $...)` will. Dollars in strings
and comments are literal. Quote YAML scalars starting with `[` or use `|-`
for multiline DAX.

## Use the language server in an editor

[Install Daxwright](../README.md#install-and-try-it-offline) and put `daxwright` on
`PATH`. Have the editor start one process per model or app over standard
input and output. The server never signs in, connects to Power BI or
executes DAX.

```sh
daxwright lsp model/definition --queries app/queries
daxwright lsp --project
```

Use the first form for a TMDL folder and any open `.dax` queries. Add
`--queries` to include unopened `.dax` files under that folder too.
Use the second form for `.dax` files in an app: start the process in
the project or a subfolder. It uses [the same config as `check --project`](#check-a-dax-interact-project),
including file selection, saved schemas, parameter defaults and strictness.
Names from different schemas stay separate. A saved schema doesn't
provide model source locations or measure bodies.

For example, set `DAX_MODEL` to the absolute path of the model folder
before starting Neovim. This [built-in LSP configuration](https://neovim.io/doc/user/lsp.html#vim.lsp.config())
was tested with Neovim 0.13.0 on Windows:

```lua
vim.filetype.add({ extension = { tmdl = 'tmdl', dax = 'dax' } })
vim.lsp.config['daxwright'] = {
  cmd = { 'daxwright', 'lsp', vim.env.DAX_MODEL },
  filetypes = { 'tmdl', 'dax' },
  root_dir = vim.env.DAX_MODEL,
}
vim.lsp.enable('daxwright')
```

Hover over `[Total]` to see, for example, `[Total] = SUM(Orders[Amount])`.
Go to definition opens the declaration. For a [generated measure](#generate-measure-families-in-memory)
it opens the variant in `measure-families.json` or the installed
`daxwright.templates.json`; hover shows expanded
DAX. Function hover shows a signature. Installed functions have ordinary
definitions in `functions.tmdl`.

Use local file URIs, not Windows network shares. An unrelated TMDL file
or a query outside a configured project gets its own workspace warning.
Open buffers override disk text until closed. An invalid incremental edit
that loses synchronization requires a full-text update or reopening that
file. If a model file is out of sync, model analysis pauses rather than
using stale definitions.

The server asks clients that support dynamic file watching to report
changes to TMDL, DAX, the measure recipe, lint settings, project config
and saved schemas. Without file watching, edit or save to refresh disk
changes. Save to refresh changes outside the client's watch scope.
The server publishes `check`
and `lint` diagnostics for open files, honoring `daxlint.yaml` and object
ignores. It negotiates UTF-8 or UTF-16 positions (default UTF-16), including
inside multiline TMDL expressions. If the model cannot load, a workspace
warning replaces DAX analysis. TMDL syntax errors belong to the TMDL editor.
There is no LSP rename, completion, formatting or quick fix.

**Find references returns direct uses in the indexed files**, not transitive
dependents or possible filter paths. If binding has gaps, a recipe stands
for multiple uses, or only saved names are available, the server sends
a `window/showMessage` warning before the result. LSP has no incomplete
flag for references. Don't treat an empty list as proof of no uses if
the client hides warnings. Use [`impact`](#trace-change-impact) for the
full impact report and its analysis gaps.

Queued edits apply in order before the next request. Unchanged model
bodies reuse bindings; name or function-body changes invalidate them.
Each analysis still reloads TMDL, checks queries and rebuilds diagnostics
and the reference index. Project mode reuses file selection and saved
schemas between edits when watching is available.

Windows release timings to diagnostics for 5,000 synthetic measures in
50 files, changing one digit in a base measure:

| Other measures | First open | Edit median | Edit p95 | Last of 20 queued edits |
|---|---:|---:|---:|---:|
| One line, one reference | 237 ms | 82 ms | 98 ms | 76 ms |
| 12 lines, seven variables and three measure references | 1,200 ms | 351 ms | 448 ms | 358 ms |

First open excludes initialization. Open and burst times are medians of
three processes per model; edit times cover 60 individual edits per model.
Each burst published only its final version.

The [protocol comparison](../crates/dax-cli/tests/lsp.rs) found the same
direct uses as `impact` for `[Total]` (10), `[Twice]` (1) and
`Orders[Amount]` (2). All 13 definitions matched `lookup`. This checks
locations, not whether agents perform better with the server.

## Find definitions

```powershell
daxwright lookup $model --kind measure --table Dispatch --name units --offset 0
daxwright lookup $model --name '[Billed]'
daxwright lookup $model --name 'Dispatch[Rate]'
```

All filters are optional. `--kind` is `table`, `column` or `measure`;
`--table` matches a whole name and `--name` a substring, both case insensitive.
A DAX reference in `--name` (MCP: `name`) matches the exact member and
any specified table. Use DAX escaping, e.g. `'O''Brien Co'[A]]B]`.
An empty `objects` list means no matches on this page. When `truncated` is
true, add the number returned to `--offset` (initially 0) for the next page
of up to 100. Physical columns can have a `sourceColumn` and `dataType`
instead of DAX. Lookup does not return M or SQL partition expressions.

## Trace change impact

Use the CLI or [MCP `impact`](#register-the-mcp-server). Markdown summaries
and the CI growth gate (`--max-growth-bytes`) are CLI only.
No sign-in, model connection or app configuration is needed.

```powershell
$model = 'benchmarks/agent-eval/DispatchLab.SemanticModel/definition'
daxwright impact $model '[Billed]' --suite .\tests.json
daxwright impact $model 'Dispatch[Units]' --queries .\app --queries .\shared
daxwright impact $model --against .\previous\definition
daxwright impact $model --against .\previous\definition --queries .\app --against-queries .\previous\app
daxwright impact $model --git HEAD --queries .\app --suite .\tests.json
daxwright impact $model --git HEAD --queries .\app --suite .\tests.json --format summary
daxwright impact $model 'Dispatch[Units]' --stats current.vpax --reports .\Sales.Report
daxwright impact current.vpax --against previous.vpax --max-growth-bytes 1048576
```

**For a pull request**, use `--format summary` for Markdown instead of the
default full JSON (`--format json`). Both formats use the same exit codes.
Each version counts direct and indirect dependents by kind and by table.
Each dependent counts once in each breakdown, even if it has many references.
Tables count under their own names; queries and functions have no table.
The summary names up to 10 direct dependents and shows the 10 tables with
the most dependents, combining the rest in one row.

Incomplete results are **a minimum**. Each model expression or app query
counts once in the total and once per distinct reason, so reason counts can
overlap. The summary shows the 10 most common reasons. It also lists up to
10 suggested tests (by suite and ID across both versions) and 10 changed or
unknown result sets, with up to three removed and three added headers each.
Lists say how many entries were omitted. Long labels are shortened after 96
characters. Check names, paths and messages before sharing.

Select one object by exact name (case insensitive), `[Measure]` or
`'Table Name'[Column]`. Qualify an ambiguous name with the table or a
`measure:`, `column:`, `table:`, `function:` or `relationship:` prefix.
For example, `relationship:ProductKey` selects a relationship by its TMDL
name, not by a column shared by several relationships.

`current.dependents` lists each caller once. `direct` means it references
the selected object or a changed object itself; otherwise follow
`references[].target` back through other callers. References identify the
property and its half-open UTF-8 byte span in the original file. For
`kind: query`, the object name is the `.dax` file path. `--queries` searches
each folder recursively for UTF-8 `.dax` files. It binds entire queries,
including `DEFINE` and all result sets, without supplying values for
`@parameters`. Check `scope` and
`queryFiles` before interpreting an empty list.

**Report references.** Repeat `--reports` for each [PBIR](https://learn.microsoft.com/power-bi/developer/projects/projects-report#pbir-format)
report folder or its `definition` folder. Only supplied files are searched,
not PBIR-Legacy or the service. `reports` lists files read, field references
by page and visual, and `notAnalysed` gaps (exit 1). Measures, columns and
hierarchy levels match either model version, including removals. Generated
KPI Goal, Status and Trend fields resolve to the owning measure when the
corresponding expression exists. `target` names the matched object;
`affectedBy` identifies an indirect match through a level's source column,
a column's sort key (even if hidden), a table (including a field parameter)
or a calculation item. A page named in `pages.json` (`pageOrder` or
`activePageName`) without a matching `page.json` name is a gap.
Relationship and role matches indicate possible filter effects, not direct references.
Report-level DAX measures are bound against the model. A matching name
doesn't prove the report connects to this model. No reports are edited.

**Column storage.** A VPAX model includes `sizes` for affected columns and
tables. For TMDL or BIM, `--stats` supplies the current side's VPAX facts
without replacing its definitions. Check `exportedAt`: names match without
case, not by lineage. `bytes: null` means unknown. Table and model totals
sum column `TotalSize`, excluding internal row numbers, not all engine memory.

**CI limit.** With two VPAX files containing `Model.bim`, `--max-growth-bytes N`
checks every column, table and the model even without definition changes.
Exit 1 if any increase exceeds N (`growth.exceeded`) or sizes are incomplete
(`growth.unknown`). Equality passes. Added objects start at zero; a rename
is a removal and an addition. A missing statistic is never zero.

The index covers measure values, KPIs, detail rows, dynamic format strings,
calculated columns and tables, partition coverage, calculation items and
selection expressions, functions and role filters. `via: binding` is a
resolved reference, including matching `USERELATIONSHIP` and `CROSSFILTER`
by both endpoints. `endpoint` points into the relationship definition.
For [deploy-time names](#declare-deploy-time-names), select a concrete
name such as `[Net PM]` or `table:Stage A`. `externalMeasure` and
`externalTable` have no definition to trace through. `via: external`
identifies their callers. Each side counts `externalReferences` and reports
unverified uses in `notAnalysed`. Even an unused external target returns 1.
`wholeTable` includes table reads that may expose a column without naming
it. `possibleFilter` marks candidates, not explicit references: an active
relationship or role can affect reads along filter paths. Calculation
group settings can affect measure references even without an explicit
group filter, so those references also count as candidates. This is static
evidence, not a simulation of row or filter context, calculation group
selection or a guarantee that results differ.

For a comparison, the **first folder is current**. `--against` supplies
the earlier folder; `--git` reads the committed blobs for the same subtree
at a local revision without checking it out, fetching or touching the index.
`changes` lists added, removed and modified objects by loaded model
properties, not file locations. A rename is removal plus addition.
Partitions and calculation group settings count toward their table.
This is not a diff of every TOM property, external data or refresh state.
`before` and `current` trace the other objects separately.
Check both: after a removal only `before`
may identify the original caller. Git spans use `commit:relative/path`.

**Which tests to run.** Repeat `--suite` for each current suite. Combine
`current.suggestedTests` and `before.suggestedTests` by `suite` and `id`.
Pass the IDs to `daxwright test .\tests.json --model $model --case first --case second`.
`direct` and `references` have the same meaning as for callers. A case with
`notAnalysed` is a candidate too, even without a known reference. `testSuites`
counts searched suites. Impact reads measure names and filters, inline
queries and suite-relative `queryFile` inputs, not assertions, project
defaults or parameter values. It does not run tests. A `queryFile` in a
compared app folder uses that version's text; `changedFile` also selects
the case for an app-only edit. Other inputs are checked against both models
as supplied.

**Which app columns could break.** With `--git`, keep `--queries` folders
in the model's repository. With `--against`, follow a `--queries` folder
immediately with `--against-queries` to pair files by relative path. Omit
the latter to bind today's queries against both models. `queryFiles` counts
paths on either side, including deleted files.

`queryOutputs` lists differences by current path and zero-based `resultSet`.
`change.status: changed` gives exact `removed` and `added` names. For example,
renaming a `ROW` alias from `Net` to `net` removes `[Net]` and adds `[net]`.
An inherited column such as `Dispatch[Units]` keeps the model spelling.
Reordering alone loses no name. Impact does not guess which added column
replaces a removed one. For unsupported shapes or broken queries,
`change.status: unknown` gives the known headers on either side, `null` for
an unknown shape and `[]` for an absent result set. A deleted measure can
break a query rather than simply remove a column. Impact does not compare
values, types or app-side filter rewrites.

`degraded` (exit 1) signals a failed growth check or incomplete analysis. Inspect
each side's `notAnalysed` for locations and reasons. Known references in a
partially bound body still count. An unreadable folder or incomplete TMDL
refuses the analysis (exit 2); no missing match means "unaffected" in
either case.

A model column passed through a function keeps its identity. A named
addition such as `"@Val", T[A]` belongs to the result: the caller depends
on the function, which in turn references `T[A]`. Unchecked columns still
appear in `notAnalysed`.

## Rename an object

`rename` previews edits by default. Use the same [object selectors as
impact](#trace-change-impact) for a measure, column, table or model function.
Pass the **new name** as one argument without DAX brackets or TMDL quotes.

```powershell
daxwright rename .\definition 'Sales[Qty]' 'Units sold' --queries .\app --suite .\cases.json
daxwright rename .\definition 'Sales[Qty]' 'Units sold' --queries .\app --suite .\cases.json --write
daxwright rename .\definition '[Revenue]' 'Net revenue'
daxwright rename .\definition table:Sales 'Order lines'
daxwright rename .\definition function:Lab.Twice Lab.DoubleIt
```

`edits` gives the path, original spelling, replacement and half-open UTF-8
byte offsets (`start`, `end`) in the original, including any BOM. For example,
`column Qty` becomes `column 'Units sold'` and `Sales[Qty]` becomes
`Sales[Units sold]`. `sourceColumn: Qty` stays as it was. File names,
captions, comments, string literals and unrelated whitespace stay unchanged.
The command updates bound DAX, partial declarations, `ref` order, relationship
endpoints, permissions, hierarchy and calendar columns, sorting, grouping,
variations, perspectives and translation targets. It never connects to Power BI.

Repeat `--queries` for each folder to search recursively. Check `queryOutputs`
**before writing**: an inherited `Sales[Qty]` header can disappear and
`Sales[Units sold]` appear. As in `impact`, these are exact names per result
set, not inferred pairs. Unknown headers give `degraded` (exit 1); `--write`
still applies binding-checked edits. No aliases are added. Reports, app code
and other query folders are outside the edit. Repeat `--suite` to find
`suggestedTests` by suite and case ID. Review direct inputs, including filters,
and assertions that use old headers. Suite JSON is **not** edited; a `queryFile`
is edited only within a supplied query folder (`changedFile`).

Missing or ambiguous names, collisions, incomplete binding in any supplied
input and unsafe metadata references (such as an inherited calculated-table
source header) refuse the rename. A query-local declaration that would
start overriding the new name, or an existing override that could stop
applying through a model dependency, also blocks the edit. Before writing,
the command reloads the candidate and checks every binding, including
query-local names. `--write`
recomputes the plan and checks the files against what it read. On a write
failure it rolls back earlier replacements or names any files it couldn't
restore. This isn't crash recovery. Check `written` and `scope`. Binding
doesn't guarantee unchanged values: for example, `NAMEOF` can return the new
name. Rerun the affected tests or use `equiv` on representative contexts.

## Share private functions

Point `library` at the model's **definition folder** and a package folder.
No registry, Power BI account or live model is involved. For example, put
`{"id":"Lab","version":"1.0.0"}` in `shared/manifest.daxlib` and this in
`shared/lib/functions.tmdl`:

```tmdl
function 'Lab.Double' = (x) => x * 2
```

```powershell
daxwright library install .\a\definition .\shared
daxwright library install .\a\definition .\shared --write
daxwright library install .\b\definition .\shared --write
daxwright library status .\a\definition .\b\definition
daxwright library update .\a\definition .\shared --queries .\app
```

Suppose a measure now calls `Lab.Double(3)`. Change the package to version
`2.0.0` and its function to `(x, factor) => x * factor`. The update reports
the caller and `argument-count`, exits 2 and refuses even with `--write`.
Give `factor` a default of `2` to keep that call valid. Check `changes`
(old and new declarations), `impact` (original direct and indirect callers),
`diagnostics` (new findings in the model and supplied queries)
and `tests` before repeating with `--write`. Both versions are checked.
Unrelated problems that remain in `existingDiagnostics` give `degraded`
(exit 1) but allow a write; check `written`. New problems, incomplete or
truncated checks, and existing errors or unchecked references in direct
callers of changed functions block writes. When a parameter type changes, a supplied argument
must be provably compatible. This check recognizes simple scalar and numeric
literals and named tables; other conversions can give `unchecked-argument-type`.
Repeat `--queries` for more `.dax` files or folders. No reports or other
app code are searched. Static checks can't establish equal values.

**Sources.** Without `--git`, a local folder supplies its current files.
Add `--git <revision>` to use only committed files at that revision of a
local Git repository. An HTTPS Git URL reads the package at the repository
root (`HEAD` unless `--git` names a branch, tag or commit). Use Git's own
credential manager, not credentials or query parameters in the URL.
Git reads blobs without checking out files or running package scripts.
Always supply the source again on update. The manifest ID selects the
installed library, not the path or a version comparison.

**Packages.** Use a unique ID made of letters, digits and underscores
separated by dots or hyphens. All functions install together, including
helpers. To include another private library, add e.g.
`"dependencies":{"Core":"1.0.0"}` to the manifest. Supply that exact
package in `dependencies/Core/` with its own manifest, functions or templates
and license. All transitive dependencies use the same top-level
`dependencies/` folder. No registry lookups, version ranges or automatic
removal of unused libraries. Conflicting versions, a name already owned
by another library or local function, and shadowing a built-in refuse
the change. Qualify names in the library before trying again.

An update can move the whole bundle to another folder or Git revision.
If two libraries pin `Core` and both need a new version, put the second
library in `dependencies/Peer/` alongside `dependencies/Core/` and run
`daxwright library update .\a\definition .\shared --with Peer`. Repeat
`--with` for other installed libraries. All pins, including those of
libraries outside the update, must agree before any model file changes.

**Tests.** Both preview and write run normal [fixture cases](#run-a-test-suite)
from `tests/suite.json` with `tests/fixtures.json` under each incoming
package and the model definition folder. For `queryFile` use a `.dax`
path under `tests/` with `/` separators. For other model suites repeat
`--suite <file> --fixtures <file>`. Cases run against the proposed model
on [local DuckDB](../crates/dax-test/#duckdb-fixtures), not Power BI.
Use `--semantics import|directlake` for ambiguous storage modes and
`--max-queries <n>` for suites with more than 16 cases. Suite files,
queries and fixture data are checked again before writing.
Failed, unsupported or unrun cases block writes. Absent suites are
optional: `tests` lists only those found or supplied.

**What to commit.** Commit `daxwright.lock.json` with any installed
`functions.tmdl` and `daxwright.templates.json`. In PBIP the lock sits at the semantic model root,
beside `definition/`, not inside it. For any TMDL folder not named
`definition`, it sits inside that folder. The lock is not part of a
service export. Restore it from Git when refreshing the model.
`status` reports `lockPresent` and lists templates and package-annotated functions without
lock entries in `untracked` (exit 1). Without annotations or a lock, private
functions cannot be distinguished from local ones.

The lock records the source as supplied, resolved Git commit, version,
dependencies, license text (`LICENSE`, `LICENSE.md` or `LICENSE.txt`, otherwise
`unknown`) and fingerprints for each function and template. Review paths and licensing before
sharing. `status` reads only local files. `edited` includes changes to
descriptions, DAX and annotations, ignoring line endings, TMDL layout and
model-owned function lineage tags. Updates preserve those tags. `missing`
includes deleted or renamed declarations. Reconcile local changes with the
library or restore them from version control before updating. There is
no force overwrite. Functions require model compatibility level 1702;
an unknown or lower level blocks their installation. The command never
raises it. If a write fails, it tries to restore earlier files; this isn't
crash recovery.

### Install from DAX Lib

```powershell
daxwright library install .\a\definition daxlib:DaxLib.Sample@0.1.7
daxwright library install .\a\definition daxlib:DaxLib.Sample@0.1.7 --write
daxwright library status .\a\definition --check-updates
daxwright library update .\a\definition daxlib:DaxLib.Sample@0.1.8 --queries .\app
```

Choose an exact version. These previews use the same caller checks and model
tests as private installs. Review the license, changes and tests before
`--write`. To repeat a preview or install on another model, pass `--git`
with the full `commit` from a trusted preview or lock. Git fetches the
[published tree](https://github.com/daxlib/daxlib) without a checkout.
Git checks object integrity, not whether a supplied commit is on `main`:
GitHub can serve commits from forks. Don't use an untrusted SHA.
No public scripts or test files run. Only `status --check-updates` contacts
DAX Lib for inventory: `updates` maps IDs to newer versions, including
prereleases. If a check fails, `degraded` preserves the inventory and any
valid newer versions. See `updateErrors` by ID. Plain `status` stays offline.

`install` can adopt matching declarations in `functions.tmdl` without
rewriting them. The body, description, metadata and `DAXLIB_PackageId` and
`DAXLIB_PackageVersion` annotations must match. Install the existing version
first, then update. Updates retain deployed lineage tags. A changed release
at the same version fails the lock's `daxlibSha256` check.

To pin a public dependency in a private `manifest.daxlib`, add
`"daxlibDependencies":{"DaxLib.Sample":"0.1.8"}`. Install it first to work
offline, or pass `--daxlib main` or
`--daxlib <full-commit>` on the private install or update. All pins must
agree, including [transitive public dependencies](adr/0014-lock-private-function-libraries.md).
To update two public libraries sharing a pin, add `--with daxlib:<id>@<version>`
for the second installed library on the public update.

### Share measure templates

Put `daxwright.templates.json` beside `manifest.daxlib`, with or without
`lib/functions.tmdl`. This is a Daxwright extension, **not part of DAX Lib**.

```json
{"templates":[{"name":"yearly-comparisons","variants":[
  {"suffix":"PY","expression":"CALCULATE(${base}, SAMEPERIODLASTYEAR(${column:date}))"},
  {"suffix":"YoY %","expression":"DIVIDE(${base} - ${variant:PY}, ${variant:PY})","formatString":"0.0%"}
]}]}
```

Select the template in the model's `measure-families.json`, alongside any
[local families](#generate-measure-families-in-memory):

```json
{"families":[{"template":"yearly-comparisons","bases":["Sales","Margin"],
  "columns":{"date":{"table":"Dates","column":"Day"}}}]}
```

Preview `library install` with that selection to see four added measures.
Only the model chooses bases. Supply exactly the named columns as plain
names, not DAX. `${column:date}` inserts a quoted column reference, also
valid in a call such as `Lab.Prior(${base}, ${column:date})`. Template
names must be unique across libraries and local families.

The installed copy sits beside the lock, not in `definition/`. Edit the
package, not this copy. Preview `library update`: `measureChanges` lists
added, removed and modified measures when present. Check `impact` and
`diagnostics` for broken callers before `--write`. A variant keeps its
lineage tag across versions if its family, base identity and suffix stay
the same.

## Run DAX

Use the same live target as `check` and supply one query or scalar expression.
For a table expression use `--query 'EVALUATE ...'`. `-` reads UTF-8 stdin.

```powershell
daxwright run --desktop 12345 --expression '[Billed]'
daxwright run --desktop 12345 --edits $model --query 'EVALUATE { [Billed] }'
'EVALUATE Dispatch' | daxwright run --desktop 12345 --query - --max-rows 5
daxwright run --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' --expression '[Billed]' --timeout-ms 5000
```

`--edits` takes the **whole matching definition folder**, not a patch.
It applies all measure and function expression differences and their transitive
callers for this query only. It never writes or refreshes a model. It uses
deployed data even if the folder has different Power Query parameters, storage
modes or source partitions. An Import folder can preview against Direct Lake
or service-generated incremental refresh partitions. Changes to calculated
tables, relationships or date variations still [block preview](../crates/dax-live/README.md#previewing-edits).

Stdout contains **business data and replay DAX**. Don't log it. Read
`engine.queries[0].dax` and `resultSets` together. Each row is an array
of [typed values](adr/0006-shared-json-formats.md#cells-and-values)
in column order. `--expression` produces one `[value]` column.
Defaults: one request, 100 rows total (`--max-rows`), 30 seconds
(`--timeout-ms 30000`). `engine.budget` and `engine.used` report those
units. Check `truncated` even on `ok` (0). `degraded` (1) has values
and a reason. `refused` (2) has no values, even after a late engine error.

### Query IDs

`run` and `profile` include `engine.fingerprints.input`
in CLI and MCP replies, including compact replies. `profile --compare` also
reports `engine.fingerprints.compare`. These identify **what you supplied**,
before wrapping a scalar, injecting edited definitions or generating profiling
variants. For example, `EVALUATE FILTER(Sales, Sales[Amount] > 100)` gives:

```json
{"version":1,"sourceKind":"query","exact":"1c8f7c5475ba36ab6d77686ae84a8fc6","shape":"4f60a79306cadebacbca38584533fb0f"}
```

**A match means the same normalized text at that level, not the same results.**
The model isn't part of either ID. Compare development with production, or
find the same workload on different models without connecting to either.

- `exact` (L1) ignores comments, spacing, redundant parentheses, ASCII name
  case, equivalent name quoting and renaming bound local variables. It keeps
  literal spelling.
- `shape` (L2) also ignores ordinary literal values within a category. Changing
  `100` to `500` above keeps the shape; changing `>` to `>=` changes both IDs.
  Output labels, sort directions and referenced model names still matter.

Save the [DAXFP contract version](https://github.com/savoy9/DaxParse-RS/blob/v0.4.0/docs/fingerprint-v1.md),
`sourceKind` (`query` or `expression`) and level with each 128-bit hex digest.
Compare only like with like. Digests can collide and aren't anonymization or
result cache keys. If the whole input can't be fingerprinted, `{"unavailable":"…"}`
replaces that pair. This doesn't change execution or bypass existing safety checks.

## Match queries offline

This command is CLI only. Each side takes one or more UTF-8 files: Performance
Analyzer JSON exports or saved DAX queries (one whole query per file, including
all its `EVALUATE` statements). Use `-` once for stdin. No model or sign-in needed.

```powershell
daxwright match page.json --format text
daxwright match dev.json --against prod.json --format json
daxwright match first.dax second.dax --against after.json
'EVALUATE FILTER(Sales, Sales[Amount] > 100)' | daxwright match - --format text
```

```text
Query shapes: 1. Matches identify normalized DAX text, not results. Shape also ignores ordinary literal values.
v1 shape 4f60a79306cadebacbca38584533fb0f
  left: 0/1 timed, median unavailable
    exact 1c8f7c5475ba36ab6d77686ae84a8fc6 at 0
```

JSON (default) returns a [MatchReport](../crates/dax-contract/daxwright.schema.json)
on `ok` or `degraded`. On `refused`, read `reason` from the standard
`CommandResult` instead of looking for groups.
Each `groups` entry has a `version`, `shape` and a summary for each present
side. With `--against`, `paired` is true; a null `left` or `right` means the
shape was found only on the other side. `variants` maps each [exact ID](#query-ids)
to every occurrence. `file` counts from zero on that side; `event` indexes the
original `events` array from zero. Text uses `file:event`, or just `file` for
a saved query. Neither format echoes the query text.

`count` includes repeats. `timed` counts `Execute DAX Query` events with a
usable RFC 3339 `start` and `end`; `metrics.QueryText` supplies the DAX.
`medianMs` summarizes those elapsed times, not visual rendering or profiler
trace times. `deltaMs` is **right median minus left median** (positive means
slower on the right). Repeats aren't paired by order. Missing timings never
count as zero: medians and deltas without enough data are null.

Missing or unparseable query text goes in `unavailable` by side and location,
not into a shared shape (`degraded`, exit 1). Bad arguments, unreadable files
and malformed exports are `refused` (2). One-sided shapes and untimed queries
are normal (`ok`, 0).

## Run a test suite

Use [typed cases](../crates/dax-test/#run-a-suite) to check a scalar, table,
result shape, expected error or [private snapshot](../crates/dax-test/#snapshots-and-reports).
With the example files in that guide, check the suite offline first:

```powershell
daxwright test tests/cases.json --model definition --fixtures tests/data.json --check --format summary
daxwright test tests/cases.json --model definition --desktop 12345 --case units --format summary
```

The second command queries a running dev model. Omit `--model` to bind
**dev model** assertions to live names instead, for example
`daxwright test tests/cases.json --service <workspace-URL> <model> --case units`.
The engine resolves unverified names in whole queries. Offline checks,
fixtures and snapshots still need a local model. Use `--edits` instead of
`--model` to test a candidate folder against it without deploying.
The summary starts with `deployed`, `edited`, `offline` or `local DuckDB` and the number of
definitions injected. In CLI and MCP JSON, read `tests.source` and
`tests.injectedDefinitions`. The count includes dependent callers once per
target, not once per case. A successful `edited` run with zero injections
found no definitions to replace. For failure details, run `--case <id> --format json`
privately: the output can include actual rows.

**Reuse an app's defaults and columns.** From [the example](../fixtures/project/),
point the suite at a model with at least two distinct `Item[RowId]` integers:

```sh
daxwright test cases.json --project --service "$WORKSPACE" "$MODEL"
```

`queryFile` is still relative to the suite. The [project](#check-a-dax-interact-project)
is discovered from the working directory. Like an explicit file in
dax-interact, a named query inside the project bypasses include/exclude
and doesn't require unrelated patterns to match. The config never routes
execution: select one live target per invocation.

In the example, `top` inherits `@n` and `first` overrides it. Both use
`expect.structure` with row bounds but no `columns`, so `expectedOutputs`
checks the exact ordered XMLA labels (`Table[Column]` or `[Alias]`),
including duplicates, and types where supplied. Use `{"structure":{}}`
to check just that projection. Explicit columns take precedence. Other
expectation kinds keep their own assertions. Roles, grouping flags and
lineage are not engine headers; use `dax-interact check` for those.

### Test performance

Add `performance` beside `expect` on a **dev model** case. Use a live
development model or a [kept Import model](../crates/dax-test/#kept-import-fixtures)
with representative data. Temporary fixtures (including partial ones),
DuckDB, expected errors and View As cannot supply these measurements.

```json
{"cases":[{
  "id":"units", "kind":"dev model",
  "input":{"measure":{"name":"[Total Units]"}},
  "expect":{"value":{"kind":"integer","value":"21"}},
  "performance":{"cache":"warm","maxScans":1,"maxCallbackScans":0}
}]}
```

Run `daxwright test cases.json --desktop 12345 --format summary` or use
MCP `test` with the same suite. `--check` checks syntax and bindings only.
After the result matches, Daxwright [profiles](#profile-a-query) the exact
query three times. Each limit applies to **every** run. `maxScans` counts
outer storage engine scans, batches and source queries, including cache
matches. `maxCallbackScans` counts VertiPaq scans containing `CallbackDataID`,
not individual row callbacks. Both include scans outside the top five.

To compare a rewrite with the deployed version, add
`"noSlowerThan":"deployed"` inside `performance` and use `--edits definition`
(MCP `edits: true`). Or supply `"noSlowerThan":{"query":"EVALUATE ROW(\"value\", SUM(Dispatch[Units]))"}`.
The baseline runs without edits on the same model. It can use a subset
of the case parameters. Offline checks validate its syntax and parameters;
the deployed model resolves its names and function signatures at execution.
Use `equiv` separately to check agreement; the suite checks the candidate's
answer against `expect`. Fixed millisecond limits aren't supported.

Paired runs reverse order each round. A median total-time difference must
exceed **both ranges added together and 17 ms**. A slower candidate or an
exceeded count fails (exit 1). Within noise the comparison is `inconclusive`
(`notRun`, exit 2 unless a count already failed). A missing run, incomplete
trace or missing trace permission refuses the run (exit 2), never a pass.
Read the case message for cache state, limits and measurements. After a
confirmed trace permission denial, later answers still run, without retrying
tracing. Matching answers that need performance remain `notRun`; a wrong
answer still fails. Uncertain cleanup or a lost trace stops the run.
If Desktop reports unconfirmed trace
cleanup, run `cleanup` and try `DAXWRIGHT_NO_BINARY_XML=1` explicitly.

`"cache":"warm"` discards one warm-up per version; it doesn't guarantee a
hit. `"cache":"cold"` also requires **CLI `--clear-cache`**, which clears
cached results for **everyone using the model** before each measured query.
It doesn't unload resident columns or clear warm cases. Including the answer,
a warm case costs five queries, or nine with a baseline. Increase `--max-queries`,
`--timeout-ms` and `--max-rows` as needed: keep the row cap **above** all
results combined, including warm-ups.

### Run expected results over MCP

With `daxwright mcp definition --root app`, `"suite":"tests/cases.json"`
reads `app/tests/cases.json`. Like the CLI, MCP resolves `input.queryFile`
relative to the saved suite: `../src/queries/total.dax` stays in `app`.
Inline suites resolve paths from the root. Keep fixture JSON files directly
in the root. `--root` doesn't change the model used for edits. You can also pass JSON inline:

```json
{
  "target": {"desktop": 12345},
  "suite": {"cases": [{
    "id": "units", "kind": "dev model",
    "input": {"measure": {"name": "[Total Units]"}},
    "expect": {"value": {"kind": "integer", "value": "21"}}
  }]}
}
```

Use `{"target":{"desktop":12345},"suite":"cases.json","select":["units"]}`
to run one saved case. Omit `select` to run all. The server binds against
live metadata unless `edits: true` previews the startup TMDL. It needs
metadata and query access, not .NET. It writes nothing to the model. On a
live target, a selected fixture or snapshot refuses the **entire selection**
before connecting. Use the CLI for snapshots and Power BI fixture setup.

For **local synthetic fixtures**, start `daxwright mcp definition` and call
`test` with the following arguments. Use `kind: "fixture"` in the suite.
Both files follow the same startup-folder rule; either can be an inline
JSON object instead. For an entirely calculated model, use
`"target":{"duckdb":{"tables":[]}}`.

```json
{"target":{"duckdb":"data.json","semantics":"import"},"suite":"cases.json","select":["total"]}
```

Save a measure change and repeat the call. The server rereads the TMDL,
suite and inputs each time. Omit `edits`, `roles` and `asUser`. Check
`tests.source` (`localDuckDb`) and `tests.semantics` (`import` or `directlake`).
Omit `target.semantics` to infer it from the model. Unsupported cases are
`notRun` with a reason; confirm local answers in Power BI.

No sign-in is needed. [First use](../crates/dax-test/#duckdb-fixtures)
can take about 17 seconds to install packages with npm and Git, so
`--offline` doesn't expose `test`. Local calls share one Node worker until
the server exits, but each gets a fresh in-memory database. If the worker
fails or a running request times out or is cancelled, retry in the same session.

Check `tests.source` and `tests.injectedDefinitions` first, then `tests.ran`,
`passed`, `failed`, `notRun` and `issues` (failures first).
Only `ok` means all selected assertions passed. `degraded` means an assertion
failed; `refused` means the run was incomplete or couldn't start. `full: true`
returns `tests.cases` and, on completed runs, replay queries and actual rows.
Defaults: 16 queries, 1,000 rows total, 30 seconds live or 120 seconds locally.

### Run a synthetic fixture

By default every physical input needs a typed header. For large models,
set `"partial": true` beside `tables` in the [fixture file](../crates/dax-test/#partial-fixtures)
to leave unlisted tables empty and fill omitted columns with blanks.
Check `tests.fixtureDefaults.referencedBy` for cases that use those defaults.

For a small local test, including on Linux CI:

```sh
daxwright test tests/cases.json --model definition --fixtures tests/data.json --target duckdb --case total --format summary
```

This uses Node.js 22+, npm and Git, not .NET, Desktop or a service account.
The first run installs external packages through the configured npm registry.
Read `tests.source` (`localDuckDb`) and `tests.semantics` (`import` or
`directlake`). Override the inferred rules with `--semantics import` or
`--semantics directlake`, not by changing storage. A refusal exits 2.
See [limits, batch runs and CI](../crates/dax-test/#duckdb-fixtures).
Confirm the same cases on Power BI. Use a kept model for larger data.

**Hosted fixtures write to the workspace.** Use a dedicated workspace.

`daxwright test tests/cases.json --model definition --fixtures tests/data.json --config tests/targets.json --target hosted --case total`
creates one disconnected model, verifies the loaded rows and calculations,
runs the selected fixture cases and deletes it. Only the workspace is needed,
not an existing model. See [hosted permissions and recovery](../crates/dax-test/#hosted-fixtures).
On Windows, switch to `--target local` for a [disposable Desktop project](../crates/dax-test/#local-fixtures).
No open model, port or workspace is needed. Both targets use the optional
.NET helper for fixture setup and cleanup. Add `--check` for an offline
check without the helper, sign-in or writes. Fixtures test answers, not performance.
If the [helper stops responding](../crates/dax-test/#if-the-fixture-helper-stops-responding),
the CLI limits the wait and reports any unconfirmed cleanup. For an interrupted
temporary run, use `daxwright cleanup --fixture <run-id>` from the same account.

For repeated performance measurements, use
`daxwright fixture deploy recipe.json --workspace <workspace URL>` instead.
This [kept Import model](../crates/dax-test/#kept-import-fixtures) stays
until `fixture remove`. Query the returned model name with `--service`.

### Make a shape recipe

```powershell
daxwright fixture generate model.vpax --scale 0.1 --seed 7 --write recipe.json
```

Omit `--write` to preview offline. The file must be new. Include `Model.bim`
in the export. The CLI assigns names by position and copies no source text,
including DAX, literals, M or annotations. Calculated columns become generated
data; measures and tables without columns are omitted. Review counts and
relationships before sharing: a distinctive shape can still identify a model.

Exit 1 writes a **draft** if requested. Fill in null `rows`, `distinct`,
`type` and `unmatchedKeys` before deployment. Choose a unique `name`, then
use `fixture deploy` with the matching helper. Dates use consecutive days
from 2000-01-01, or seconds for a linked range that would exceed year 9999.
They don't reproduce the source calendar.

The defaults don't capture skew or correlation. Editing
[`stream` and `hotEvery`](../crates/dax-test/#shape-recipes) nearly matched
filter selectivity in a known example. That doesn't predict storage queries
or timings. [Compare against the source](roadmap.md#what-carried-over-to-a-shape-recipe)
before choosing a rewrite.

## Find gaps in measure tests

```sh
daxwright mutate definition --measure '[Sales in selection]' --suite tests/cases.json --fixtures tests/data.json --target duckdb
```

`tests` reports the unchanged run. The [impact index](#trace-change-impact)
selects fixture cases that can reach the measure, including callers and
uncertain references. At least one value or table assertion must run and
all that run must pass. Check `tests.cases` for `notRun`: a skipped case
could catch any survivor. The command loads
one synthetic fixture and changes only query definitions, never files or
deployed measures. Confirm DuckDB evidence with `--target local` (Desktop)
or `--target hosted --config tests/targets.json` (creates and deletes a
[temporary model](#run-a-synthetic-fixture)). Don't configure a dev model or reuse.

Read `mutations` in source order. Each entry shows the original span,
changed DAX and a case to try. Changes replace `ALLSELECTED` with `ALL`,
drop `KEEPFILTERS` or one calculation filter, or switch between strict
and inclusive inequalities. For example, test a slicer selecting only one product before
trusting a total computed with `ALLSELECTED`.

- `caught`: `case` failed its assertion or hit an attributable literal DAX `ERROR` (`cause`).
  Unknown engine errors never count. A later case can still catch the change.
- `survivedDifferent`: the cases run passed, but [equiv](#compare-a-rewrite)
  found a difference. It's a proven suite gap only if no cases were skipped.
  Inspect `context`, `row`, `before`, `after` and the two replay query indices.
- `survivedNoDifferenceFound`: agreement in `contexts` nonblank pairs, **not proof**. Check `skipped`.
- `notRun`: check, execution or comparison was incomplete. Read `reason`; this isn't a catch.

Exit 1 for a demonstrated gap, skipped cases or incomplete search, 2 for a refusal
(including a broken baseline), otherwise 0. A survivor without a
counterexample alone doesn't fail CI. Defaults: `--max-mutations 32`
(maximum 100), `--timeout-ms 120000`, `--max-queries 1024`, `--max-rows 10000`.
`omitted` counts later edits beyond the cap. Keep the JSON private.

## Search for a counterexample

`equiv` changes the filter context on existing data. `counterexample` changes
the data too. Give it a TMDL folder and two scalar expressions, or choose a
rule for one measure:

```sh
daxwright counterexample definition '[Volume]' '[Merged]' --seed 88
daxwright counterexample definition '[Volume]' --additive-over 'Sales[Ticket]' --seed 88
```

The rule compares `[Volume]` with `SUMX(VALUES(Sales[Ticket]), [Volume])`
in each context. Choose it only when the measure should add up at that grain.
An average or distinct count can legitimately violate it. Only this rule
treats a blank sum and zero as equal. Rewrites distinguish blank from zero.
As in `equiv`, `--tolerance` is an absolute difference for doubles (default
`1e-9`, `0` for exact). It applies to search, shrinking, confirmation and
the exported test. A difference alone doesn't say which answer is right.

Search runs on [DuckDB](#run-a-synthetic-fixture) without sign-in. Use
`--confirm local` to replay just the reduced example in a disposable Desktop
model, or `--confirm hosted --workspace <URL>` to **create and delete a
temporary model** in a dedicated workspace. Both use the fixture helper and
verify the loaded rows. They create Import models, so Direct Lake findings
stay unconfirmed. Keep the output private.

- `unconfirmed`: DuckDB found a difference. Power BI wasn't requested or
  couldn't verify it. Check `skipped` and `message` before retrying.
- `confirmed`: Power BI reproduced both typed values within tolerance and
  still saw the difference. Otherwise a successful replay reports
  `engineDisagreement`.
- `nothingFound`: no difference in the reported `datasets` and `contexts`,
  **not proof**. `inconclusive` means incomplete coverage or only blank pairs.
  Check `compared`, `bothBlank`, `refused`, `failed` and `timedOut`. A skipped
  comparison never counts as a match. Use the same numeric type on both
  sides: fixture replay can coerce a number to the expectation's type, so
  mixed numeric pairs are skipped. Exit 0 only for `nothingFound`, 1 for
  differences or incomplete evidence, 2 for invalid input or a refusal.

Inspect `finding.fixtures`, `finding.filters` (empty for the total) and
`finding.duckdb` in left/right order. `engine.queries` retains the finding's
replay, not the full search history. With up to 12 starting rows, shrinking
tries valid subsets smallest first with the same filter. Larger examples
try single deletions. `shrinkIncomplete` means a limit, failed comparison
or the larger search space prevented establishing minimum size for that
dataset and context.

Preview only by default. For a rewrite, choose the correct side with
`--expect left` or `--expect right` to preview a test of the **other** side.
The rule uses the sum of the rows as the expected total. `--write` creates a
new folder only, never replaces one. If confirmation was requested, only a
confirmed example is written. Check `written`. The test should fail until
you fix the measure.

```sh
daxwright counterexample definition '[Volume]' '[Merged]' --seed 88 --confirm local --expect left --write regression
daxwright test regression/suite.json --model definition --fixtures regression/fixtures.json --target duckdb
```

The same version, inputs and `--seed` (default 1) repeat the sequence.
`patterns` counts attempts, including inputs excluded by model constraints
before evaluation. Search tries empty, one-row, blank, zero, duplicate, tied,
unmatched key, out-of-calendar and fractional inputs. Before seeded
mixtures it samples up to 16 short string
literals and 48 numbers (including neighbors) from the expressions and
referenced measures and functions, across compatible columns. The search
checks types, nullability, uniqueness, sort mappings, relationships and
contiguous date keys on every subset. Use up to
32 physical tables and 512 columns, regular many-to-one relationships with
matching types and unambiguous Import or Direct Lake semantics. Calculated
tables and columns, calculation groups and complex calendar tags are out.

For date expressions, search starts with sparse sales in matching periods
of 2023 and 2024, including gaps, leap day and quarter and year boundaries.
It tries single days, March, January through June 15 and the total. For
example, on March 1, 2024, subtracting 365 days selects March 2, 2023,
not March 1. A complete date table stays fixed during shrinking: `initialRows`
counts variable rows only. `fixtures.calendars` stores the years and column
rules instead of hundreds of rows. Replay expands them before validation
and Power BI readback counts them against `--max-rows`.

Otherwise the total, blank filters and up to three distinct nonblank samples for
each of `equiv`'s top three columns are tried separately. Repeat `--column`
up to four times to replace that selection. Defaults: `--datasets 256`
(maximum 10000), `--max-queries 4096`, `--max-rows 10000` result rows,
`--timeout-ms 120000`. The budgets include shrinking and confirmation;
cleanup can take longer. `searchMs` excludes Power BI. `contexts` and
`compared` exclude shrink attempts, reported separately.

## Test as a role or user

`run`, `test`, `equiv` and the debugger commands use your own access by default. To
test a different view, add `--role <name>` once per role, `--as-user <UPN>`
once, or both. Use exact role names, not a comma-separated list.

```powershell
daxwright run --desktop 12345 --role East --role West --expression '[Total Units]'
daxwright equiv --desktop 12345 '[Total Units]' 'SUM(Dispatch[Units])' --role Viewer --as-user West@example.invalid
```

Desktop requires a role with `--as-user` and accepts fictitious users.
The service requires a real user and workspace admin rights for `--as-user`.
The signed-in caller still needs access to any required metadata.
To reproduce a result, replay `engine.queries` **with** `engine.identity.roles`
and `engine.identity.user` when present. Keep the arguments and output private.
See [verification and limits](../crates/dax-live/README.md#query-identity).

## Explain a visual cell

Use `explain --desktop <port> --query <DAX|-> --cell <JSON>` for a whole
measure. Add `--node <JSON path>` to explain just that subtree. Follow
`engine.nodes` for each step's parent and either its replay column or the
reason it could not be evaluated. Check `truncated` for a budget stop.

Use `probe --desktop <port> --query <DAX|-> --cell <JSON> --node list` to find
the path to a scalar. For the service, replace `--desktop <port>` with
`--service <workspace URL> <model>`. Pass that JSON path to `--node` with the same query,
cell and optional `--edits` folder. The [example and refusal codes](../crates/dax-debug/)
show how to distinguish a blank from a padded cell or a skipped branch.
Never log the result, definitions or replay text.

Paths can enter [model and `DEFINE` functions](../crates/dax-debug/#step-inside-a-function).
Read `bindings` for each parameter and its argument, then probe a parameter
use for its converted value. `why_blank --node <JSON path>` traces a scalar
even in a nonblank cell. `diverge` follows both definitions and reports
`engine.finding.operators` for an operator change with equal checked operands.

Use [`diverge` and `why_blank`](../crates/dax-debug/#find-a-difference-or-a-blank)
for a short answer instead of a tree. Read `engine.finding` and `engine.nodes`.
A `gap` means the reported step is a checked observation, not a proven origin.

```powershell
daxwright diverge --desktop 12345 '[Total Units]+2' '[Total Units]+3' --column 'Dispatch[Depot]'
daxwright why_blank --desktop 12345 --query 'EVALUATE ROW("v",DIVIDE([Total Units],0))' --cell '{"resultSet":0,"column":"[v]","row":{}}'
```

## Compare a rewrite

Supply two scalar expressions (including measure references), or a deployed
measure and a matching edited TMDL folder. The second form also compares
affected callers, using query-scoped definitions only.

```powershell
daxwright equiv --desktop 12345 '[Total Units]' 'SUMX(Dispatch, Dispatch[Units])'
daxwright equiv --desktop 12345 '[Billed]' --edits $model --column 'Dispatch[Depot]' --column 'Dispatch[Sku]'
daxwright equiv --service 'powerbi://api.powerbi.com/v1.0/myorg/Example' 'DispatchLab' '[Billed]' '[New Bill]' --tolerance 0
```

Only `ok` (0) means **no difference found in the reported contexts**.
That is evidence, not proof. `--column 'Dispatch[Rate]'` samples the first
three nonblank rates. Check `engine.comparison.skipped` for omissions;
use `--filter 'Dispatch[Rate]=12'` (MCP: `"filters":["Dispatch[Rate]=12"]`)
to target a specific rate. On `degraded` (1), inspect
`engine.comparison.verdict`: `different` reports a counterexample,
`inconclusive` means insufficient evidence, and a warning can qualify a
`noDifferenceFound` result. A refusal (2) has no values. Never log stdout:
it includes result rows, replay queries and possibly model definitions.
See [sampling, budgets and replay](../crates/dax-test/README.md).

### Compare whole queries

Use the same query inputs as `profile --compare`. Mix text (`--query`,
`--compare`) and UTF-8 files (`--file`, `--compare-file`); `-` reads one
query from stdin. No TMDL folder or trace is needed.

```powershell
daxwright equiv --desktop 12345 --query 'EVALUATE {1,2,2}' --compare 'EVALUATE {2,1,2}'
daxwright equiv --desktop 12345 --file original.dax --compare-file candidate.dax `
  --parameters '{"n":{"kind":"integer","value":"1"}}' `
  --parameters '{"n":{"kind":"integer","value":"10"}}' `
  --column 'Dispatch[Depot]' --filter 'Dispatch[Units] > 0' --filter 'Dispatch[Units] = 0'
```

The first pair agrees: order is unspecified and duplicates count. The second
runs six pairs. Each parameter set runs unfiltered, then once **per filter**
(not all filters together). Both queries must use every supplied name.
Each filter wraps each `EVALUATE` table in `CALCULATETABLE` with `KEEPFILTERS`;
`DEFINE`, `ORDER BY` and `START AT` stay outside. This does not rewrite
interactions or check whether the filter reaches the data.

`engine.comparison.pairs[].subject` identifies the one-based parameter set
and filter without printing bindings. Inspect `coverage` for counts and
`firstDifferences` for the dimension, example and zero-based result/row
indices. Compare all `EVALUATE` results in sequence:

- Column names (including case and position) and declared XMLA types must
  agree even on empty results. A name mismatch stops row pairing in that set.
- Repeat `--column` for a composite key using exact output labels, e.g.
  `[Id]`. Grain compares counts per key, including missing and repeated keys.
  Without keys it compares row count and duplicate group sizes. Rows always
  compare as a multiset of typed values, with no tolerance or blank coercion.
- `ORDER BY` must name projected columns. Changing or dropping sort keys
  changes the order contract. With the same keys and rows, only a different
  key sequence counts; ties can move freely. Project computed keys first.
- For 2 to 256 distinct text spellings (at most 64 KiB together, no carriage
  returns), Power BI groups bound strings using `==` in the same session.
  Outside those limits the summary discloses byte-exact comparison.

Defaults are 16 queries, 1,000 rows and 30 seconds in total, including one
extra query and one row per spelling for the text check when needed. Raise
`--max-queries`, `--max-rows` or `--timeout-ms` for larger cases. Incomplete
results, engine warnings and unsupported comparisons refuse rather than
matching a prefix. Agreement is evidence for these cases, not proof.

Over MCP call `equiv` with `queries: true`, `left` and `right` (or `leftFile` and `rightFile`),
and optional `columns`, `filters` and `parameterSets`. For example:

```json
{"target":{"desktop":12345},"queries":true,"left":"EVALUATE {@n}","right":"EVALUATE {ABS(@n)}","parameterSets":[{"n":{"kind":"integer","value":"1"}},{"n":{"kind":"integer","value":"-1"}}]}
```

Only the second case differs. Query comparison does not take `edits`,
`tolerance` or a scalar `query` template.

## Profile a query

```powershell
$query = 'EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot], "units", [Total Units], "bill", [Billed])'
daxwright profile --desktop 12345 --query $query
daxwright profile --desktop 12345 --query $query --rank
daxwright profile --desktop 12345 --query $query --details --runs 1
daxwright profile --desktop 12345 --query $query --without bill
daxwright profile --desktop 12345 --query $query --compare $query --edits $model
daxwright cleanup --desktop 12345
```

For a slow report, use **`--rank`** (MCP: `profile` with `target`, `query`
and `"rank":true`) instead of one `without` call per output. It measures
one shared baseline and omits each named output in turn. Read
`engine.profile.ranking.complete` and `columns`. Only treat `savedMs` as
a lead when `savingAboveNoise` is true. Check `reason` for skipped or
incomplete measurements. Shared work makes the savings non-additive.
See [ranking and budgets](../crates/dax-profile/#rank-a-slow-report).

Set `--max-rows` (`maxRows`) **above** the
total rows you expect, including warm-ups. Reaching the cap requests
cancellation without reading another row and discards that run's timing.
Trace startup, event waits and stop use one deadline, including queue time.
This bounds the client's wait for trace operations, not work in flight.
MCP cancellation interrupts startup and event waits. If it wins before
query registration, Daxwright sends no query. Power BI Cancel applies to
the whole session, not just one query.
If trace cleanup is unconfirmed, [retry cleanup](../crates/dax-profile/#recovering-a-trace)
after outstanding work settles.

Read `engine.profile.baseline.runs` and `median`. Use the original
[query IDs](#query-ids) to find that workload in saved captures. The default is three warm
runs per version for ranking, otherwise five warm
runs after one discarded warm-up per version. **`--clear-cache` drops cached
results for everyone using the model** before each cold run. It does not
unload columns already in memory. Tracing may need more permissions than
querying and does not support View As. After a killed run, use `cleanup`
from the same local account and target. See [scan summaries, comparisons,
hint criteria and failed runs](../crates/dax-profile/). Only `cleanup` is CLI-only.

Use **`--details` or MCP `details: true`** to inspect a slow run.
`topScans[].query` shows xmSQL or DirectQuery source text when available.
Look for `callback`, `estimatedRows`, `estimatedBytes` and `queryTruncated`.
`plan.topOperators` ranks physical operators by record count. This is
**business data**: queries can contain filter values and model names.
Never log these replies. See [limits and estimates](../crates/dax-profile/#inspect-a-slow-scan).

Over MCP, call `profile` with `target` and `query`. To compare a deployed
measure with an edit in the startup folder, repeat the query as `compare`:

```json
{
  "target": {"desktop": 12345},
  "query": "EVALUATE ROW(\"bill\", [Billed])",
  "compare": "EVALUATE ROW(\"bill\", [Billed])",
  "edits": true
}
```

Read `engine.profile.savedMs` (positive means faster), `savingAboveNoise`
and each side's `median`, `rangeMs`, `slowestScan` and warnings. Timing
alone doesn't establish equivalence. Instead of `compare`, use `without`
to omit a projection or `equiv` to test a rewrite. See the [MCP arguments
and evidence rules](../crates/dax-profile/#profile-over-mcp).

## Register the MCP server

Follow the [README setup and access precautions](../README.md#register-the-mcp-server)
for Copilot CLI, including live-only and offline-only use. Other stdio
clients launch `daxwright mcp [folder]` (MCP 2025-11-25 or 2025-06-18).
`daxwright mcp --offline <TMDL folder|model.bim|model.vpax>` exposes only `check`,
`lookup` and `impact` and rejects live calls. `daxwright mcp --offline schema.json`
exposes only `check` with `query` or `queryFile` and optional `parameters`
against the [saved schema](#check-app-queries-without-signing-in).
Both modes reread their input on each call.

For file inputs, Rayfin or `impact`, start with
`daxwright mcp --offline definition --root app`, `daxwright mcp --offline schema.json --root app`
or `daxwright mcp --root app` for live queries. Choose a trusted folder and
don't let other processes replace its directories while the server runs.
Paths are relative to `--root` (defaults to the startup model directory;
no default with a single file or no model). No absolute paths, links or
Windows reparse points. Only saved suites can use `..` in `queryFile`, within
the root. The server reads files anew on each call, never writes them.

Use `{"queryFile":"src/queries/total.dax"}` instead of `query` wherever it
appears, including templates and test inputs. Use `compareFile` for `profile`
and `leftFile`/`rightFile` for whole-query `equiv`. Don't supply both text
and a file for the same input. Individual query, fixture and test inputs
are regular UTF-8 files up to 16 MiB. Selected test cases share a 16 MiB
limit for expanded query files. MCP `impact` allows 16 MiB per text file,
Git blob or tree listing and 64 MiB total across both versions, including
directory entries and BIM/VPAX files. Narrow larger scans or use the CLI.

For a [Rayfin semantic model connector](https://github.com/microsoft/rayfin/blob/0979439a7a0806abd0ee48c2619b37f297ae1324/packages/guide/assets/docs/cli/connectors/index.md),
call `run` with `{"target":{"rayfin":"sales"},"queryFile":"src/queries/total.dax"}`.
On each live call, name exactly one `fabric-semanticmodel` entry in
`rayfin/rayfin.yml` under the root. Its `config.workspaceId` and `config.itemId`
must be literal GUIDs. Daxwright rereads the file and caches names by ID pair
after `az rest` verifies the workspace and finds a unique model name in its
semantic model list. It checks the XMLA database ID against `itemId` before
running DAX, including on reused connections. Retry after a failure to refresh
the names. Calls use your sign-in, not the app's. No auto-selection, environment
substitution or fallback. Without list access, supply the XMLA target directly.

For `impact`, supply exactly one of `object`, `git` (local revision) or
`against` (older model under the root). Add `queries` folders, `suites`
JSON paths, `reports` (an array of PBIR report or `definition` folders)
and `stats` (one `.vpax` path for a TMDL or BIM model). All paths are
relative to the root. For example:
`{"object":"Dispatch[Units]","reports":["Sales.Report"],"stats":"current.vpax"}`.
For `against`, optionally pair `againstQueries` folders in the same order.
Read `scope`, `status`, `notAnalysed` and `truncated` before ruling out impact.
The default 8 KiB reply prioritizes direct callers, tests and gaps over
sizes and report matches. Check `reports[].notAnalysed` too. `totals`
maps shortened or omitted lists (e.g. `/reports/0/references`,
`/current/sizes/objects` or `/reports`) to their original counts.
Retry with `full:true` (64 KiB) or use the CLI.

Example team guidance for `AGENTS.md` or a skill:

> For this project query only the DispatchLab model in the Example development
> workspace. If the target is unclear, ask for the workspace XMLA URL and model
> name before running DAX. Never paste query results into issues or commits.

Supply a [target on each live call](../README.md#make-a-first-live-call).
The server doesn't accept tokens. For example, pass these arguments to `run`:

```json
{
  "target": {"workspace": "powerbi://api.powerbi.com/v1.0/myorg/Example", "model": "DispatchLab"},
  "query": "EVALUATE ROW(\"v\", [Billed])",
  "maxRows": 5
}
```

| Tool | Example arguments | Result |
|---|---|---|
| `check` | `{}`, `{"expression":"[Billed]","strict":true}` or `{"target":{"desktop":12345},"query":"EVALUATE { [Billed] }"}` | Omit `target` for TMDL; add `lint: true` for [lint instead](#lint-dax). A target reads live metadata instead, never executes the supplied DAX. Omit expression and query for the whole model. |
| `lookup` | `{"kind":"measure","table":"Dispatch","name":"units"}` | [Matching definitions](#find-definitions) with DAX and source spans where available. Page with `offset`. |
| `impact` | `{"object":"[Billed]","queries":["src/queries"],"suites":["cases.json"]}` or `{"git":"HEAD"}` | [Offline callers, tests, query headers, PBIR references and VPAX sizes](#trace-change-impact). |
| `run` | `{"target":{"desktop":12345},"expression":"[Billed]"}` | Get typed rows. For debugging, run the original `query` and note the exact output labels. |
| `test` | `{"target":{"desktop":12345},"suite":"cases.json"}` or `{"target":{"duckdb":"data.json"},"suite":"cases.json"}` | [Run saved or inline assertions](#run-expected-results-over-mcp) on a live model or synthetic fixtures. |
| `equiv` | `{"target":{"desktop":12345},"left":"[Billed]","edits":true}` | Compare with local edits or supply `right` instead. Inspect `engine.comparison`. |
| `diverge` | `{"target":{"desktop":12345},"left":"[Billed]","right":"[Billed]+1"}` | Follow a difference to a checked step. Optionally select a `cell`. |
| `probe` | `{"target":{"desktop":12345},"query":"EVALUATE ROW(\"v\", [Billed])","cell":{"resultSet":0,"row":{},"column":"[v]"},"node":"list"}` | Discover paths, then replace `"list"` with an `engine.nodes` path array to inspect one occurrence. |
| `explain` | Same as `probe`, omitting `node` or supplying a path | Inspect the whole tree or a subtree, including refusals. |
| `why_blank` | Same as `explain`, with optional `node` path | Trace a typed blank in a cell or scalar step. A gap in `engine.finding` isn't a proven cause. |
| `profile` | `{"target":{"desktop":12345},"query":"EVALUATE ROW(\"bill\",[Billed],\"units\",[Total Units])","rank":true}` | Rank output costs. Omit `rank` for five warm runs of the original. Use `full: true` for individual runs or `details: true` for storage queries and top physical operators. |

Live `check` accepts `timeoutMs` and `full`, not edits or identity overrides.
Live query tools accept positive integer `maxRows` (total across result sets and
replays) and `timeoutMs`. All query tools except `run` take `maxQueries`. Only the four
debugger tools take `rowLimit` (1 to 1,000 rows per row probe).
All except `profile` accept `roles` (array of exact role names) and `asUser`
(UPN; Desktop also needs a role). Use `edits: true` to preview the complete
startup folder against the matching live model.
As on the CLI, changed definitions and their callers are scoped to the query.
Nothing is deployed. Keep the same target, identity and edits across steps.

For [whole queries](#compare-whole-queries), use `queries: true`.
For scalar `equiv`, supply **either** `left` and `right` (scalar DAX strings)
**or** a deployed measure such as `"left":"[Billed]"` and `"edits":true`
without `right`. Only `ok` means no difference was found in the tested
contexts. `tolerance` is absolute and applies only to doubles. Repeat the
pair with `diverge` to investigate a difference. Both tools accept `columns`
(up to four qualified grouping columns) and `filters` (DAX expressions)
for generated contexts. For a custom `query`, use one `EVALUATE` with one
`[__equiv]` reference and a `value` output, e.g. `EVALUATE ROW("value", [__equiv])`.
With `diverge`, omit `columns` and `filters` when supplying `query` or `cell`.

For a visual, copy the whole original `query`. Use a zero-based `cell.resultSet`
and the exact measure output label as `cell.column`. In `cell.row`, map the
other labels to the typed values from `run` that identify one row, including
subtotal flags. For example, `{"Dispatch[Depot]":{"kind":"string","value":"West"}}`.
Use `{}` for a single row. `probe` with `"node":"list"` lists paths without
executing DAX.

`tools/list` describes inputs, using examples for `target` and `cell`.
The server validates their full shapes. For output schemas, use the
[published contract](../crates/dax-contract/daxwright.schema.json) rather
than `tools/list`. Read **one** of `structuredContent` or the identical JSON text block.
`isError` marks `refused`, not `degraded`. Invalid arguments are JSON-RPC
errors. CLI budgets apply by default, including 100 rows for `run`, except
that `profile` defaults to 45,000 ms instead of 120,000 ms.
MCP accepts at most 100,000 `maxRows`, 1,024 `maxQueries` and 300,000
`timeoutMs`. XMLA queries that collect replay results share a 16 MiB budget per
call for replay text, column metadata and typed rows. Crossing it cancels
the query and refuses the result. This is separate from the reply limit;
it does not bound a single incoming row, profile measurements or metadata requests.
**Check `truncated` even on `ok`.**

Offline tools return `CommandResult`. Live tools return
[`McpResult`](../crates/dax-contract/daxwright.schema.json): by default,
successful and degraded answers omit replay DAX. `test` retains the budget
and usage but omits result rows; other compact answers omit the budget and usage.
Rankings retain query, row and elapsed time counts in `engine.profile.used`.
They keep diagnostics, explicit identity overrides and the same typed cells
as the CLI. Read `engine.queries[0].resultSets` for `run`. Debugger replay
indices still address `engine.queries`; an empty `{}` has no displayed data.
`equiv` keeps coverage and counts for the entire comparison, but only rows
cited by `firstDifferences`. Its `leftRow` and `rightRow` index the returned
rows, not the original result order. A full match exceeding 64 KiB refuses;
request compact results or use the CLI instead. Refusals retain usage but omit attempted
DAX by default.

To reproduce, repeat the same arguments with **`"full":true`** for the CLI
result including exact DAX and all comparison rows. `profile` returns
measurements instead, never replay DAX, result rows or raw events. Only
`details: true` adds storage query text. This runs the tool again,
not a saved result: keep the model, startup folder, sign-in and overrides
unchanged. Each result is limited to 64 KiB before the two MCP encodings.
An oversized full reply falls back to compact with `truncated: true`.
Lookup can return a shorter page, tests fewer issues with unchanged counts,
explanations a preorder prefix and
comparisons fewer examples. An oversized iterator difference can show just
the matched witness row on each side, with `iteration` rebased to `[0,0]`.
Use a subtree, tighter filters, a lower `rowLimit` or the CLI for more.
If even the indivisible evidence won't fit, the tool refuses rather than
cutting a value in half.

Up to eight calls can run concurrently, including calls still writing
their replies. Match replies by ID, not order.
`notifications/cancelled` with the original `requestId` interrupts the
active engine request and stops further replays. Cancelled calls have no
tool reply. The server keeps up to eight idle service sessions for reuse
with the same target, sign-in and timeout. It checks the Azure CLI profile
on each eligible call and reuses a token for at most one minute. Desktop,
impersonated calls and requests over two minutes are not pooled. Profiles
use separate sessions and a fresh trace per call. Profiles of the same
target wait for each other within the timeout. Closing stdin cancels active
profiles; keep it open until the reply. Other piped calls drain on clean
EOF. A stdio error cancels all active calls. If a profile cannot delete
its trace and the reply cannot be delivered, stderr reports the cleanup
instruction without any trace or model data. See [live models](../crates/dax-live/)
for freshness checks.
