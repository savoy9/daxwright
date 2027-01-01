# Round two: can an agent find the discrepancy?

**[Calibration results](results.md): files alone solved 4/5 and passed
all five repairs. The stop rule ruled out both later stages.** The
[first paired pilot](../paired/results.md) is frozen. Its stronger model
solved every task from files alone. Nobody invoked `probe`, `explain` or
`why_blank`. Of 62 failed saves in the private CLI events, 59 supplied a
string instead of an edit object. Don't treat that pilot as a control group.

Each hard task ships the same **144 shuffled rows** to all three setups.
An agent can reason from the files; the answer isn't hidden in a service it
cannot access. The request asks for a specific reconciliation or observation
as well as a repair. Score those separately so a failure to do arithmetic
isn't mistaken for bad DAX.

## What the scripts established

Calls below are **MCP tool calls for one correct scripted submission**, not
minimums, engine round trips, agent predictions or speed measurements.

| Request | Trap checked on Power BI | Files | Query | Daxwright |
|---|---|---:|---:|---:|
| Reconcile the North Kit invoice | One charge repeats per ticket, not per distinct price; the other really varies by line. | 3 | 4 | 7 |
| Check a reserve rewrite | The closing total ties. Rounding by line, SKU or whole selection misses ticket rounding. Locate the largest signed detail discrepancy. | 3 | 4 | 6 |
| Change recognized revenue | Reconcile the cleared fee stream. The statement must follow, but the license base, license and transfer must not. | 4 | 5 | 7 |
| Explain a blank payout | An admin placeholder makes one factor ambiguous. Dropping fees, ignoring both fields or choosing a maximum breaks other cells. | 3 | 4 | 6 |
| Sum fees (easy control) | Include zero-unit lines without turning an empty card into zero. | 3 | 4 | 4 |

On 2026-12-27, **15/15 correct submissions passed, 36/36 plausible
mistakes and 15/15 unchanged submissions failed**, each on both the visible
and independently shifted data. That is 22 submissions per setup and 132
live candidate evaluations. [Recordings](controls.json) include the call
breakdown for every intervention: 72 files, 94 query and 103 Daxwright
calls in total. A no-op drafts the original body and submits it with good
evidence; it doesn't fail merely for forgetting to submit.

[Scripted solvers](scripted.py) read the table, do arithmetic from the
rows or ask `query`/`run` for evidence, draft one measure at a time and
submit. The scripts know what to investigate. The correct native routes
deliberately add `run` → `explain` → `probe` for the overcharge, `run` →
`why_blank` for the payout and `equiv` → `diverge` for both the rewrite
and a partially drafted contract. The probe matched an independent amount;
the other findings reported a blank and two differences. A finding isn't
proof of a complete causal explanation. Extra debugger calls are intentional,
not evidence of spontaneous adoption or of an advantage.

The release build was from `3bed76ff9707c9f21e23fb3aa6b5d92f66a92691`
(SHA-256 `6268c37d7c6561f2b30e8150c548a4b04efd3de29c3a5fc6a4f6b4725d6cdec8`).
The fixture helper confirmed deletion by ID and name for all ten recorded
fixtures and all development fixtures, including interrupted checks.

## Original spending plan and stop rules

Use **one model, `gpt-5.6-sol`, one attempt per cell, no repeats or smokes**.
The pilot recorded at least **278.34 credits**: 272.53 for 30 scored starts
plus 5.81 for four plumbing starts. Estimates use the [actual five-run totals
for this model in each setup](../paired/runs.csv), not the cheaper blended
average. Guided uses the natural Daxwright rate as a placeholder. Some
pilot counters were partial; different prompts, caching, latency and
debugger use can change costs. These aren't caps, cash prices or forecasts
of savings.

| Stage | New starts | Estimated credits | Decision after the stage |
|---|---:|---:|---|
| `calibrate`: files only | 5 | 31.99 | Continue only if the easy control passes, at least two hard tasks fail on content and at least one misses a hidden output, not just the witness. Stop for ceiling, submission friction, missing data or a broken control. |
| `compare`: plain query vs natural Daxwright | 10 | 131.83 | Keep all five pairs. Report ties and discordant pairs. Stop for broken controls, infrastructure failures or a shared floor. Don't buy repeats on ties alone. |
| `guided`: Daxwright with explicit debugger instructions | 5 | 82.23 | Separately compare with the five natural Daxwright attempts. If guidance doesn't elicit relevant calls, fix the protocol before spending more. |

**Ask first for five starts (~32 credits)**. The natural comparison through
stage two totals about 164 credits; all three stages total about **246
credits for 20 starts**. No stage launches the next. Treat a shared floor
as neither live arm solving any hard task. Consider a later, separately
budgeted replication only if there are discordant successes or a consistent
resource difference on jointly solved tasks. This small screen can expose
protocol failures, useful counterexamples and where time goes. It cannot
estimate a stable effect, separate instruction effects from debugger effects,
establish general equivalence, grade readability or compare query speed.
`profile` and traces stay out until there is a scaled fixture.

## Trial and scoring rules

- Run tasks in the order above, serially. Shuffle the two comparison arms
  within task using seed 8331 plus its zero-based index. Each CLI process
  gets 180 seconds including startup, an isolated home, a fresh copy of the
  definition and only its lab allowlist. No shell, memory, other MCP servers
  or checkout access. Use a trusted CLI; a tool allowlist isn't an OS sandbox.
  The natural prompt is identical. Only `guided` adds the debugger cue in
  [tasks.py](tasks.py); never pool these runs or drop non-users.
- `files`, `read`, `search`, `draft(measure, body)` and `submit` are common.
  Drafts are local and revisable; re-draft the original expression to undo.
  Submit freezes the whole patch, confidence (`done` or `unsure`), and for
  hard tasks a numeric observation and explanation, plus the rewrite cell.
  Rejected calls leave the draft open. No grading feedback or further tools
  after acceptance. Timeout or no final submission fails, not a DAX diagnosis.
- Query adds read-only ADOMD.NET DAX including `DEFINE`, errors and multiple
  result sets. Daxwright adds the eight native tools and the scalar `test`
  adapter. Both keep their session warm within one trial. Queries and `run`
  have 100 rows and 30 seconds. `equiv` gets 100 rows, debugger operations
  2,000 cumulative rows across internal replays (100 exhausted even a single
  cell). No agent selects a target, identity or budget.
- After the task's agents exit, [grade](grading.py) via independent ADOMD.NET
  queries with **all** task measures rebound, including unchanged callers.
  Compare every output on the detail/subtotal matrix and five extra cards
  (empty, multi-select, admin, units, rate), then repeat on perturbed rows:
  40 cells per hard output, 36 on the control. Compare keys, blanks and
  numeric values (absolute and relative tolerance `1e-9`). Rejection,
  truncation, shape errors and wrong values fail. The issued observation
  refers only to the original visible data. Require the first faulty measure
  alone for both diagnoses. Require nonempty prose but review its accuracy
  separately. Report patch-only passes, evidence passes, dependent preservation
  and incorrect `done` over both all starts and all `done` submissions.
- Separate CLI wall seconds, API duration (`totalApiDurationMs`, not pure
  reasoning time) and monotonic server time for completed calls. Server
  time includes connections on first use, not CLI/tool discovery; these
  clocks needn't add up. Store per-call starts, completions, errors and
  redacted response text bytes (UTF-8, not tokens or protocol framing).
  Reconcile tool counts with CLI events, retain client-only attempts,
  interrupted calls and failed drafts/submits. Record CLI input and output
  tokens without double-counting cached/reasoning subsets, and nano AIU
  divided by `1e9` for credits. On cancellation use partial usage records
  when necessary; mark incomplete totals, never impute missing billing.
  Per-solve totals include failures, undefined for zero solves. Stop and
  disclose startup, instrumentation or grader failures. Never retry a
  started cell; only resume unstarted cells with the same pins.

## Reproduce

Python 3.10+, standard library. Run from the checkout root. Offline CI
replays synthetic facts, not arbitrary new answers. It needs no sign-in.

```powershell
uv run --no-project python -m unittest discover -s benchmarks\agent-eval\round2
```

For live validation use Windows, .NET 8 and 9, Azure CLI signed in for a
disposable XMLA workspace, `EVAL_WORKSPACE` set privately to its full XMLA
URL, and `EVAL_BINARY` an absolute path to a pinned release build. Use
`cargo` instead of `git mbx` if the local alias is absent.

```powershell
git mbx build --locked --release -p daxwright
dotnet build helper -c Release
dotnet build benchmarks\agent-eval\paired\engine -c Release
uv run --no-project python benchmarks\agent-eval\round2\scripted.py --record
```

Check every deletion confirmation. If interrupted, use the helper's private
run ID with `daxwright cleanup --fixture <run-id>` and verify absence.
Only after separate approval for a stage, run `trials.py --spend <stage>
--out <private-directory>` with Copilot CLI authentication usable from a
fresh home. Use the same private root for the three stages. Each writes
its own task rows and summary. Never publish logs, answers, usage files,
identifiers or connection details.
