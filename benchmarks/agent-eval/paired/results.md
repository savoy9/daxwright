# Paired pilot: 21 of 30 solved

**Do not fund repeats yet.** The query tool solved 8/10 and Daxwright 6/10.
They solved the same six pairs and both failed two. The query-only wins were
both Daxwright **timeouts**, not wrong answers from the engine. One attempt
per task, model and arm cannot establish whether the tools help.

| Task | Files | Query | Daxwright |
|---|---|---|---|
| Sponsored units | G | G | G |
| Invoice diagnosis | G | G | G |
| Billable change | H, G | H, G | H |
| Schedule catalog | G | H, G | G |
| Sum fees | H, G | H, G | H, G |
| **Solved** | **7/10** | **8/10** | **6/10** |

H = `claude-haiku-4.5` (7/15); G = `gpt-5.6-sol` (14/15). Every submitted,
in-time contract change preserved both dependent measures: 2/2, 2/2 and
1/2 respectively when the timeout counts as not preserved. In all three
successful diagnoses G traced the erroneous 36 to a replaced SKU filter.
H's files-only answer blamed a downstream measure and reported 3.6.
H with Daxwright mentioned 36 in prose but its patch failed hidden cells.
No readability or query-speed score: neither a blind review nor enough rows.

| Arm | Agent seconds | Tokens | Seconds/solve | Tokens/solve | AI credits |
|---|---:|---:|---:|---:|---:|
| Files | 422.69 | 1,400,411 | 60.38 | 200,059 | 66.17 |
| Query | 785.35 | >=1,168,217 | 98.17 | >=146,027 | >=81.81 |
| Daxwright | 1,171.02 | >=2,284,626 | 195.17 | >=380,771 | >=124.55 |

Totals include failures. Summed agent time was 2,379.06 seconds, not elapsed
wall time. The [30 audited rows](runs.csv) include 4,751,868 input and
101,386 output tokens recorded across all calls, including tool results in
subsequent inputs. Four interrupted sessions have only partial counters;
their recorded 52.87 credits are included, not extrapolated. Medians were
19,505, 58,571 and 128,053 recorded tokens per start. The files-only
catalog attempt by H alone consumed 1,054,955 tokens.

**Cost:** at least **272.53 AI credits** for the 30 scored sessions, plus
5.81 for plumbing checks: **278.34 credits recorded**. Four smoke starts
(one rejected at CLI startup before a model call) bring the total to 34,
not 40. Five repeats of this exact matrix, 150 starts, project to **about
1,363 credits** at the observed rate, excluding smokes. This uses incomplete
usage for four timeouts; it is not a quote, a cash cost or a capacity bill.
No repeats ran.

**Confidence:** one wrong `done` (H, files-only invoice): 1/30 overall,
1/22 among completed `done` submissions. Both `unsure` answers failed.
Five timeouts and one missing submission have no final confidence label.
Three timed-out sessions had an interim `done` save; that is not a final
answer and we don't know if those patches were correct.

**Use:** all ten query sessions invoked `query` (82 calls). Daxwright
sessions used `check` 10/10 (14 calls), `run` 10/10 (89), `lookup` 9/10
(36), `test` 7/10 (7), `equiv` 4/10 (11), and `diverge` 2/10 (4).
No `probe`, `explain` or `why_blank` calls. Neither visual trial invoked a
debugger, so this is not a debugger effectiveness test. No confirmed product
bug: inspected refusals included invalid queries, incompatible comparison
arguments and an exhausted row budget.

## What to change first

1. **Fix submission friction before measuring efficiency again.** H made
   17 failed saves on allocation and 43 on catalog with files alone,
   including sending JSON strings instead of edit objects. Use typed
   measure/body entries and separate staging from a final submission that
   ends the trial. Five timeouts and one missing answer account for six of
   nine failures. Report task quality separately from protocol failures.
2. **Make the stronger model work harder.** Overall accuracy was 70%, but G
   solved every in-time task. Retain the 6/6 easy control. Add multiple
   independent contract changes and visual faults with competing plausible
   causes. Use a separate instructed-debugger experiment to measure that
   tool, not a post-hoc exclusion of sessions that skipped it.
3. **Measure overhead.** Repeated live calls include connection setup and
   replay output. Separate those costs from reasoning before generalizing
   to warm interactive sessions. Obtain final billing on cancellation.

## Audit notes

Correction: the callers timeout in `runs.csv` originally left `dependents`
empty. It is `False` under the no-answer rule, as already counted in the
1/2 above. No scores or totals changed.

The [frozen protocol](protocol.md) and engine recordings preceded any paid
run. On 2026-12-27 all scored sessions used Copilot CLI `1.0.130-12` and
one release build from `80f68510b8aa0fe1791951841e0f10c2883c24fc`, SHA-256
`8ed24b9b3879aaa709699d6818f265dcf769499aa437171c0043d075eb732987`.
The initial smoke showed that `--no-auto-update` selected an older bundled
CLI without the required flags. The runner dropped it before scoring.

The first 180-second timeout (G, Daxwright, billable change) stopped only
the Windows launcher. Its child kept the trial folder open. Counted as a
failure, with the full 216.84 seconds reconstructed from the output file
timestamps, all billed calls and no retry. Group shutdown fixed subsequent
cleanup. Only unstarted cells resumed. The other four timeouts use per-call
usage records. In one of them the query server recorded 28 calls before
shutdown, the CLI flushed 27; the CSV uses server receipts. For the first
timeout the CLI event log supplied the 27 tool starts, including two failed
save attempts during teardown. All 30 tool allowlists were audited.

The fixture helper confirmed deletion; an independent workspace inventory
found zero matching models and no outstanding fixture ledgers. No trace was
started. Rebuild the CSV from **private** logs with
`uv run --no-project python report.py <private-output>` in this directory.
Do not publish CLI event logs, usage files, model identifiers or raw answers.
