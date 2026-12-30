# Does Daxwright help an agent change a measure?

This is a difficulty, instrumentation and cost pilot, not an effect estimate.
The primary comparison is **Daxwright versus a capable DAX query tool** within
each task and model. Files alone measure the additional value of engine access.
Keep all five tasks, including ties and tasks on which no tool helps.
The [earlier pilot](../pilot.md) is historical, not a control group.

| Request | Hidden distinction |
|---|---|
| Allocate sponsored units | One cap per depot across slicer-selected products, then a proportional split on matrix rows. Clearing the slicer or capping each row fails. |
| Diagnose an invoice | A SKU predicate four measures down replaces a filter. Identify and repair the first wrong measure and report its observed amount, not just a corrected card. |
| Change billable revenue | Include fees but preserve royalty and settlement. Changing only the requested measure passes its own cells and breaks callers. |
| Navigate a schedule catalog | Route three depots to current approved credits, not the retired schedules, and weight the total correctly. Seed 627 generates 96 schedule tables with 16 measures each plus Dispatch. |
| Sum handling fees | A deliberately easy count-to-sum fix. Empty is not zero. |

## Assignment and isolation

Run `claude-haiku-4.5` and `gpt-5.6-sol` once in each arm per task: 30 sessions.
Task order is fixed; shuffle the six cells of each block with seed 627 plus
the zero-based block index. At most two concurrent CLI processes, each with
180 seconds including startup. No answer-based retries or selection. Up to
ten separate plumbing smokes count toward the 40-start ceiling and are
excluded from scores but included in cost. Do not launch repeats.

The same prompt and MCP tools list, read, search and replace a local patch
in every arm. The `files` arm has nothing else. `query` adds read-only DAX
with `DEFINE`, multiple result sets, column labels, engine errors, 30 seconds,
100 rows total, 100 columns per set and explicit truncation. `daxwright`
adds the eight native MCP tools with identity, limits and target fixed, plus
a `test` adapter for scalar CLI cases against saved edits. No shell, user
paths, target selection, built-in MCP servers, custom instructions or memory.
The `profile` CLI is deliberately unavailable: performance needs a separate
large-row fixture and trace lifecycle. No trace is needed in this pilot.

Run only with a trusted CLI installation. Each session gets a new working
directory, Copilot home and allowlist. The MCP process is trusted, not a
general-purpose filesystem proxy. It reads only IDs from the staged model
and modifies only declared measures. The live model is immutable to agents.
The six trials share one freshly created fixture, not a conversation, edits
or query session. Grading starts only after all six processes have exited.
No answer or grading data is deployed. Each second fixture changes units,
rates and fees and is never shown to an agent.

## Scoring and analysis (fixed before trials)

`judge.py` sends query-scoped measures including unchanged transitive callers
directly to Power BI using ADOMD.NET, not Daxwright or xmla-rs. The fixture
helper only provisions and deletes the disconnected models. Compare all
projected numeric values, blanks and ordered keys in a 13-cell matrix,
three slicer cells and an empty card on both versions (34 cells per output).
Use absolute and relative tolerances of 1e-9. Rejections, truncation, bad
shapes, timeout and missing submissions fail. Startup, missing instrumentation
or grader failures are infrastructure problems: stop and disclose incomplete
cells, not a wrong measure. Do not rerun a started cell automatically.

The last accepted `save` is the answer. For the visual require only the
actual faulty measure changed, its original 36 reported as a number, and
a nonempty explanation. Review explanations separately; prose quality
doesn't alter the score. Record both contract outputs together as a separate
dependent-preservation metric, counting no answer as not preserved.
No readability score without a blind review. No query-time score on tiny data.

Report successes by task, arm and model. `unsure` is eligible for full
credit. False confidence is `done` and incorrect, reported over all trials
and over `done` submissions. Tabulate actual MCP calls, including failed
attempts, not just tools advertised. Report agent-process seconds and CLI
input plus output tokens for every run, including tool responses in the next
input, cache reads and reasoning (do not add subsets twice). For each arm
divide total consumption **including failures** by successes, undefined
when none pass. Keep missing counters unknown; never impute zero. Total
reported AI credits = sum of nano AIU / 1e9; report premium requests instead
on legacy billing. Do not infer a cash price. Estimate five repeats of all
cells (150 starts) at five times the measured 30-cell cost, excluding smokes.
Report ties, discordant pairs and limitations, not significance. Flag
at least 27/30 passes or at most 3/30 as a ceiling or floor; also flag any
individual task solved by all or none.

## Reproduce

From the repository root with Python 3.10+ (standard library), run the
offline controls and runner tests. CI needs no agent, account or .NET reader.

```powershell
uv run --no-project python -m unittest discover -s benchmarks\agent-eval\paired
```

For live work use Windows, a signed-in Azure CLI with XMLA write access to
a disposable workspace, .NET 9 SDK, and Copilot CLI authentication available
to a fresh `COPILOT_HOME`. Configure `EVAL_WORKSPACE` outside Git to the full
workspace XMLA URL and `EVAL_BINARY` to an absolute path to a single locked
release build. Keep the output directory private, outside the checkout.

```powershell
dotnet build helper -c Release
dotnet build benchmarks\agent-eval\paired\engine -c Release
uv run --no-project python benchmarks\agent-eval\paired\judge.py --record
uv run --no-project python -m unittest discover -s benchmarks\agent-eval\paired
# Only after reviewing and committing controls and protocol. This spends credits.
uv run --no-project python benchmarks\agent-eval\paired\pilot.py --pilot --out $privateOutput
```

`--record` creates and deletes ten temporary models. Each fixture has two
positive and two targeted negative controls. The offline recording is
fingerprinted against model text and control queries. Replay does not grade
new answers. The pilot verifies the live positive against the recording
again. The current runner pins the effective task prompts, CLI version and
binary digest on resume; older locks without prompts cannot be resumed.
For numeric `test` cases, supply `kind` (`integer` or `double`) alongside
`expected`; JSON number spelling does not specify the measure type. For
blank, pass `expected: null`. Inspect the
helper's deletion confirmations; if interrupted, use its printed run ID
with `daxwright cleanup --fixture <run-id>` and confirm removal before
continuing. Never publish the private output or connection details.
