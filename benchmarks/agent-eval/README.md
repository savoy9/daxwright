# Can an agent fix the measure?

For the three-setup experiment, see the [frozen round-one pilot](paired/results.md)
and [round two: calibration stopped after five repairs passed](round2/results.md).
[Round three](round3/results.md) compared timed queries with Daxwright on
report optimization and reconciliation. The Desktop baseline below predates all three.

Seven tasks share DispatchLab, an invented eight-line dispatch model.
Each trial adds **one** broken measure to a fresh copy of its TMDL. The
agent gets that model and a user's report, and returns a DAX expression.
It never gets the grader, the other tasks or a Git checkout. See the
[first pilot](pilot.md) for results without Daxwright.

| Task | What goes wrong |
|---|---|
| `name`, `arguments`, `row` | A renamed column, too many arguments, or arithmetic without a row context |
| `filters` | The denominator clears the product filter too |
| `blank` | A zero-unit dispatch looks like a missing dispatch |
| `total` | An allowance is applied once instead of once per depot |
| `rewrite` | A filter overwrites the SKU selection; the grand total still matches |

## Replay offline

Run from this directory with Python 3.10 or later (standard library only).
Use `python` in place of `uv run --no-project python` if preferred.

```powershell
uv run --no-project python run.py --dry-run
uv run --no-project python -m unittest discover
```

CI stages the tasks and checks the recorded Desktop responses in
`holdout/desktop.json`. Each broken expression must fail for the intended
reason and both fixes must pass. A fingerprint ties the responses to the
model and exact control queries. Replay cannot grade a new expression.
CI also checks that the report config includes a theme collection. Without
it, Desktop loads the model but cannot render even the blank DispatchLab page.
The runner tests substitute a process and engine; neither command calls an agent.

## Run a trial

Use Windows with Power BI Desktop (PBIP enabled), the .NET 9 SDK, and a
signed-in Copilot CLI with `--available-tools` and `--usage-output-file`.
Open **only the synthetic project** `DispatchLab.pbip` in a fresh Desktop
instance. Use a disposable copy of the three `DispatchLab*` entries and
close without saving. Refresh it if Desktop hasn't calculated the table.
Use the local port for that instance, not a service address. For example,
with the Store edition, find the port file created when opening the project:

```powershell
Get-ChildItem "$HOME\Microsoft\Power BI Desktop Store App\AnalysisServicesWorkspaces" `
  -Recurse -Filter msmdsrv.port.txt | Select-Object LastWriteTime, FullName
$port = (Get-Content '<new msmdsrv.port.txt path>' -Encoding Unicode).Trim()
dotnet build engine
uv run --no-project python run.py --pilot --port $port --model gpt-5.6-sol --task blank --out results\first
```

**`--pilot` spends agent credits.** Repeat `--task` to select several, or
omit it to run each task once. Pick a new output directory for each run.
There are no retries. Every trial starts a new process with a two-minute
limit. Baseline allows no file, shell, network lookup or Daxwright tools.
Only the staged TMDL and prompt are sent as task content. The CLI's tool
allowlist is not an OS sandbox: use a trusted installation without extra
hooks or extensions. Keep raw answers and usage files local.

`trials.jsonl` records the task, arm, requested model, elapsed agent seconds,
per-model token counters when reported (otherwise null), pass flag and
first failure. Answers must fit a single parenthesized measure expression;
extra declarations fail as `invalid_expression`. An engine rejection, unexpected row shape, wrong
blank or wrong value fails that trial. Agent startup errors, timeouts and
grader process errors stop the run. Any failure gives a nonzero exit.

For the local MCP arm, add `--tools <config.json>` to the same invocation.
Use the [Copilot MCP configuration](../../docs/commands.md#register-the-mcp-server)
with **`"args": ["mcp", "--offline", "definition"]`**, not an absolute model path: each
trial runs in its own temporary directory. Include just `mcpServers.daxwright`
and list `check` and `lookup` explicitly, not `*`. Confirm the CLI exposes the named tools before comparing
arms; the arm records configuration, not whether the agent used a tool.
Keep model, tasks and budget fixed and repeat both arms before drawing conclusions.

## How grading works

TOM checks the Desktop table, calculated partition and base measures before
the pilot. ADOMD.NET runs query-scoped `DEFINE MEASURE` expressions on
localhost only. Nothing is deployed. The trusted control and candidate run
separately; no control expression is embedded alongside the answer.

[The queries](holdout/cells.dax) keep blank rows with a constant column:
13 matrix cells including subtotals, three with two slicers active, and an
empty card. The grader checks the ordered keys and compares all 17 values
to the recorded good result, with relative and absolute tolerances of
`1e-9`. Blank is distinct from zero. It never compares answer text to a
solution. A pass means no difference found in those contexts, not proof
of equivalence elsewhere.

## Add a task

1. Add an entry to `tasks.json` with a unique ID, a simple measure name,
   a single-line broken expression and a user report. Keep all data synthetic.
2. Under the same ID in `holdout/controls.json`, write `good` and
   `alternative` expressions and the expected `failure` (`engine_rejected`,
   `wrong_value` or `wrong_blank`). Include a context that reveals the
   error. If changing the matrices, update their expected sizes in `grade.py`.
3. With the clean project open and helper built, run
   `uv run --no-project python run.py --record --port $port`. This queries
   Desktop for all three versions of every task but runs no agent. Review
   the changed keys and values, replay offline, and commit the recording.
