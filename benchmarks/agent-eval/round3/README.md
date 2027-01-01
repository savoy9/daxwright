# Round three: does engine access pay for itself?

**[Paid results and the files-gate exception](results.md)** are separate
from the original protocol below. Compare a timed DAX API
with Daxwright, not with no tools. [Round one](../paired/results.md) hit a
ceiling on files; [round two](../round2/results.md) gave the model all the
rows. This time the files are identical across independent draws of the
answer. See [requests and generator](cases.py), [live controls](validate_live.py)
and the [grader](oracle.py).

## What changes from one block to the next

| Task | Work and hidden test |
|---|---|
| `speed` | Halve warm time for a seven-lane report by changing **one** of six symmetric loads. One integer column has 3,000,017 distinct values, the other five just 101. Identify the expensive calculation and preserve every output, including selections on that very column. |
| `ledger` | Reconcile a million lines against audited postings in period 1. Find the event codes with reversed signs and repair Balance for *all* periods, using only Code and Amount. `codes` means exactly the distinct integer Code values to negate, not a count or a dollar amount. |
| `easy` | Change a count to a sum of units. Keep empty selections blank. This measures submission friction and overhead without needing the engine. |

The existing disposable fixture helper accepts calculated Import partitions.
That gives us correlated audit and transaction data without extending the
kept-recipe language or leaving a model around. The paid manifest fixes a
private random 128-bit seed per task and block before the first start. Same
seed across arms; a different row permutation and amounts for the second
grading model, with the same business rule. Speed has six possible targets,
ledger five of 32 codes (201,376 sets). A lucky files-only speed guess is
possible. The public validation seed isn't used for paid runs.

Only the schema, original measures and request are visible. No row exports,
descriptions, recipe, checkout, credential tools, model selector or partition
text. The [boundary](boundary.py) excludes metadata and identity functions
from DAX inputs, including drafts and nested arguments. Read, search, check
and lookup use the partition-free copy; only the live native process gets
the matching full definition for edit overlays. Use a trusted CLI: a tool
allowlist is not a system sandbox. Keep prompts, traces, drafts, transcripts,
model IDs, seeds, usage and grading files private, outside the checkout.

No additional tasks or guided starts. No candidate was dropped for being
easy with plain query. We rejected the labeled sales example before testing
because it discloses the rewrite. The first million-row speed probe was
borderline at the client (361–442 ms versus 156–178 ms including transport);
we increased only the scale to separate signal from network overhead.

## Scripted validation, 2026-12-27

On the locked release from `da3ddf8717879ddea3f98e4646679ac614049863`,
**9/9 correct, 21/21 plausible mistakes and 9/9 unchanged** submissions
had the expected outcome on **both** data versions. Each went through the
real MCP draft and submit tools. Identical patches shared one grade per
version in validation only. Files received a scripted answer key for these
positive controls, **not** a way to infer it. Both live scripts found the
right five codes by counting period 1 mismatches. The grader rejected an
omitted code, using only the audit, dropping small quantities and turning
empty cards into zero. All 12 validation fixtures were deleted and confirmed;
no kept model is needed.

| Speed version | Original median | Edited median | Speedup | Sum of MADs | Pair wins |
|---|---:|---:|---:|---:|---:|
| Original draw | 484 ms | 33 ms | 14.67× | 5 ms | 7/7 |
| Shifted | 438 ms | 47 ms | 9.32× | 95 ms | 7/7 |

The exact rewrite passed both hidden matrices. The wrong cutoff and a
filter-replacing rewrite failed on values. Optimizing a decoy and leaving
the original unchanged failed on speed. **Timed query alone worked**:
one projection per measure identified the expensive one (522 ms versus
202 ms runner-up), then `DEFINE` previewed the change. The native script
used a single cardinality query and an edit comparison (407 ms median
saving). Neither route shows spontaneous tool choice or agent efficiency.

Two tool limitations surfaced: removing the partition source makes native
edit previews report a structural mismatch, requiring a separate private
copy. A full profile can flag `truncated` for scan detail even with every
timing present; the grader uses CLI output and requires all 14 measured
warm samples rather than relying on that flag or the compact MCP response.

## Frozen comparison and analysis

- One fresh `gpt-5.6-sol` CLI per start, 180 seconds including startup.
  Same natural prompt, file tools, one replaceable draft and one final
  submit. No instruction to use a debugger. `done` and `unsure` can both
  pass. A separate guided study must never be pooled. No retries, smokes,
  parallel trials, memory, shell, external MCP or custom instructions.
  Easy first, then speed and ledger; alternate which live arm goes first
  across hard tasks and blocks. All assigned starts count, even non-users.
- Query gets ADOMD.NET DAX including `DEFINE`, errors and multiple result
  sets. `elapsedMs` covers request through decoded response on an open
  connection, excluding initial connect and a constant warm-up. Daxwright
  gets all nine native MCP tools, including `profile` with optional details.
  Query and `run`: 100 rows, 30 seconds; `equiv`: 100 rows; debugger and
  profile: 2,000 cumulative rows; profile: 45 seconds. Record connection
  and trace overhead in agent time. Never expose cache clearing. Each live
  attempt and each paid grading version gets a fresh, uniquely owned model.
  Run serially and discard it; this isolates caches, not capacity load.
- A successful submit closes the receipt log and atomically publishes
  `answer.json` **before** returning a tool result. The paid server withholds
  that result; the parent stops the CLI on seeing the file. Before grading
  or fixture cleanup it verifies that the trial's Windows job (POSIX process
  group for offline tests) is empty, even if the launcher already exited.
  No requested summary turn. Measure seconds to acceptance or termination,
  not grading, cleanup or provisioning. Independently report API milliseconds
  (not reasoning time), completed server milliseconds, response bytes,
  failures and client/server discrepancies. Count failed completions on both
  sides, taking the larger count per tool as a lower bound because receipts
  lack client call IDs. Use CLI input and output tokens
  once, including cached inputs; no extra charge for subsets in the counts.
  Credits are `nano_aiu / 1e9`. Audit event usage against final counters or
  mark per-call totals partial on cancellation. Never impute missing credits.
  Audit the first shutdown, including any post-submit billing, before
  authorizing more. A Python stand-in tests termination, not paid telemetry.
- Grade the frozen body independently with ADOMD.NET `DEFINE MEASURE`
  on both data versions. Require exact ordered keys, values, shape and
  blanks, no tolerance. Include lane, total, empty, intersection and
  multi-select contexts; also code and period groups, negative amounts and
  unaudited periods for ledger, and report outputs, cutoff neighbors and
  existing range filters for speed. A rejected query or changed value fails.
  Keep evidence separate from patch correctness. Ledger requires the exact
  code set and forbids columns other than Code and Amount. The second ledger
  version renames the other physical columns and adjusts the hidden queries,
  not the patch. This lets Power BI bind aliases without granting access to
  other columns by their original names. Both hard tasks
  require an explanation; review its truth separately. No submission or a
  timeout is a protocol failure, not a DAX diagnosis.
- Only equivalent speed candidates qualify for timing. On each version,
  use engine `totalMs`, one warm-up each then seven alternating AB/BA
  pairs, original versus the same report with a scoped override. Require
  median original / median candidate ≥2, at least six pair wins and median
  savings greater than both 17 ms and three times the sum of the two
  median absolute deviations. Report both ratios and all samples. Missing
  runs stop grading. This robust gate is not the native range-based hint.
  Finite tests establish neither full equivalence nor cold-cache behavior.
- Primary result per hard task: paired solves (both, neither, query only,
  Daxwright only), exact patch passes, evidence passes, protocol failures
  and false `done` over all starts and over `done`. Keep the control apart.
  Report all-start seconds, input/output tokens and credits by arm and per
  solve including failures in the numerator (undefined with zero solves).
  Show paired differences and median Daxwright/query ratios for seconds
  and tokens on joint solves; don't turn faster failures into wins. Show
  profile uptake without excluding non-users. No pooled headline score.
- DAX quality: report hidden-context failures and measured speed separately.
  Before revealing `key.json`, have a reviewer score each shuffled patch in
  `blind.json` 0/1 each for clear expression/naming, no needless work or
  duplication, and a general rule without sample-specific exceptions. A
  legitimate fixed code set is not an exception. Report the three dimensions
  on joint solves, not response length as quality. Without review, mark
  readability unscored. Never change a correctness grade from prose.

## Spending gates

Round two cost 47.36676 rather than 31.99 credits for five files starts.
Budget **10** per files start (9.47 observed). Apply the same 1.48× miss
as contingency to the [first pilot's](../paired/runs.csv) five-start
same-model totals of 49.60 query and 82.23 Daxwright: round up to **15**
and **25** per start. Don't bank the 11.5% post-submit savings in advance.
These are estimates, not caps, currency prices or capacity costs.

| Separately approved stage | Increment | Decision |
|---|---:|---|
| `files` | 3 starts / ~30 credits | Recommended first purchase. Require easy pass, two real hard submissions and both hard patches failing, not just wrong evidence. Stop and audit a lucky guess or leak; don't redraw. |
| `compare` | 6 / ~120 | One pair per task on block zero. Require both easy passes and at least one live solve on **each** hard task. Even joint successes may differ in time, tokens or quality. Stop for a floor or broken control. |
| `repeat` | 16 / ~320 | Four more independent blocks per hard task, both live arms, no easy repeats. Stop and report regardless of direction. |

Maximum planned **25 starts / ~470 credits**; first live comparison through
stage two **9 / ~150**. No stage launches another. Stop on infrastructure,
isolation, cleanup or instrumentation failure. Reconcile partial billing
privately and reprice before another stage. One pair screens the protocol;
five pairs per hard task can show repeatability, variability or counterexamples
for these distributions, not general superiority, equivalence, a causal effect
of any one tool or statistically precise savings.

## Run from the repository root

Offline CI (Python 3.10+, standard library):

```powershell
uv run --no-project python -m unittest discover -s benchmarks\agent-eval\round3
```

For scripted Power BI validation only, use Windows, .NET 8 and 9, Azure
CLI signed in to an authorized disposable workspace, and set `EVAL_WORKSPACE`
privately to its full XMLA URL. Use plain `cargo` if the local alias is absent.

```powershell
git mbx build --locked --release -p daxwright
dotnet build helper -c Release
dotnet build benchmarks\agent-eval\paired\engine -c Release
$env:EVAL_BINARY = (Resolve-Path .\target\release\daxwright.exe).Path
uv run --no-project python benchmarks\agent-eval\round3\validate_live.py
```

Verify every deletion. On interruption use the private helper run ID with
`daxwright cleanup --fixture <run-id>` and confirm absence before resuming.
Only after authorization, use a clean pinned checkout, the same builds and
an authenticated Copilot CLI usable from a fresh home. Invoke `spend.py`
with `--spend <stage> --out <private-directory>`; reuse that private root.
Never remove partial starts to force a retry. Inspect the individual
`score.json` rows as well as `summary.json`, which keeps tasks separate and
combines the original live pairs with repeats only at the final stage.
