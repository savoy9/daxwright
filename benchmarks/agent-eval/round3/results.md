# Round three: timed query was faster on both tasks

**Speed:** query solved 5/5, Daxwright 4/5. One Daxwright agent ran out of
time while profiling. **Ledger:** both solved 5/5. On joint solves Daxwright
took a median **2.59× as long and 2.75× the tokens** on speed, **1.73× as long
and 2.86× the tokens** on ledger. It saved credits in one speed pair, not
on either task overall. The difference in DAX quality came down to one
query rewrite that relied on positive units.

These are agent times, not the speed of the resulting DAX. All nine
submitted live speed repairs more than halved warm report time on both
data versions. The [protocol](README.md#frozen-comparison-and-analysis)
changed at one gate, [documented below](#files-gate-exception). Neither
arm was told how to solve the tasks.

## Every live pair

Q = timed DAX API, D = Daxwright. Each cell is **Q / D**. Tokens are input
plus output, counting cached input once. Differences are D minus Q, only
where both solved. Block 0 is the first comparison; 1–4 are repeats.
[All starts](runs.csv) include input and output separately.

| Task · block | Solved | Agent seconds | Tokens | AI credits | Δ seconds | Δ tokens | Δ credits |
|---|---|---:|---:|---:|---:|---:|---:|
| Speed 0 | Both | 53.562 / 167.219 | 30,413 / 137,261 | 9.73182 / 24.59646 | +113.657 | +106,848 | +14.86464 |
| Speed 1 | Both | 121.391 / 146.438 | 300,974 / 115,259 | 35.22456 / 20.79568 | +25.047 | −185,715 | −14.42888 |
| Speed 2 | Both | 59.891 / 144.907 | 51,145 / 174,865 | 11.42378 / 28.93852 | +85.016 | +123,720 | +17.51474 |
| Speed 3 | Q only | 86.015 / 180.000 | 79,189 / 72,905 | 13.99900 / 15.59052 | — | — | — |
| Speed 4 | Both | 53.922 / 148.656 | 46,237 / 96,506 | 10.11730 / 19.17488 | +94.734 | +50,269 | +9.05758 |
| Ledger 0 | Both | 31.516 / 54.531 | 31,368 / 91,904 | 7.36176 / 13.74182 | +23.015 | +60,536 | +6.38006 |
| Ledger 1 | Both | 35.859 / 63.063 | 33,740 / 67,072 | 8.44380 / 13.92900 | +27.204 | +33,332 | +5.48520 |
| Ledger 2 | Both | 51.234 / 78.156 | 40,040 / 114,608 | 9.13148 / 17.77102 | +26.922 | +74,568 | +8.63954 |
| Ledger 3 | Both | 46.484 / 52.765 | 39,229 / 96,597 | 8.82106 / 16.41186 | +6.281 | +57,368 | +7.59080 |
| Ledger 4 | Both | 30.703 / 73.063 | 31,397 / 97,481 | 7.27354 / 15.18680 | +42.360 | +66,084 | +7.91326 |

Neither task had a D-only win or a double failure. On joint solves, the
median D/Q ratios for **input, output, credits** were **2.83, 1.30, 2.21**
on speed (4 pairs) and **2.93, 1.58, 1.87** on ledger (5 pairs). These are
medians of paired ratios, not ratios of totals. The long query run in
speed 1 makes the two summaries particularly different.

| Task · arm | Exact patches / starts | All seconds / per solve | All input / per solve | All output / per solve | All credits / per solve |
|---|---:|---:|---:|---:|---:|
| Speed Q | 5/5 | 374.781 / 74.956 | 489,183 / 97,836.6 | 18,775 / 3,755 | 80.49646 / 16.09929 |
| Speed D | 4/5 | 787.220 / 196.805 | 580,895 / 145,223.75 | 15,901 / 3,975.25 | 109.09606 / 27.27402 |
| Ledger Q | 5/5 | 195.796 / 39.159 | 166,469 / 33,293.8 | 9,305 / 1,861 | 41.03164 / 8.20633 |
| Ledger D | 5/5 | 321.578 / 64.316 | 453,403 / 90,680.6 | 14,259 / 2,851.8 | 77.04050 / 15.40810 |

Per solve includes **all** starts in the numerator. The only live protocol
failure was the speed timeout (1/5 D, 0/5 Q; 0/5 each on ledger). No
incorrect live `done`: speed Q 0/5 starts and 0/5 `done`, D 0/5 and 0/4;
ledger 0/5 and 0/5 for each. Both arms supplied the exact code set 5/5.
Speed had no separate structured answer field: the grader accepts evidence
by construction on submission (5 Q, 4 D). We checked the explanations
separately.

**Easy control, not a hard pair:** all three passed and reported `done`.
Files took 23.094 s, 26,152 tokens and 4.58730 credits; Q 26.985 s,
21,553 and 4.29758; D 47.829 s, 48,266 and 6.94512. D made three
lookups, one check, two runs and one rejected equivalence check for a sum.

## What the agents did

**Speed.** All five D agents called `profile`, each trying six `without`
projections. All five drafted the expensive measure. The four submissions
identified a formula-engine callback supported by the traces and replaced
per-value rounding with an intersecting integer range. The fifth agent
had already profiled its edit when the 180-second limit interrupted another
profile, this time requesting ten runs and details. Its eight finished
profiles took 82.344 s, four `equiv` calls 20.157 s, and seven API turns
67.450 s. No submission, so no grade for its draft.

Query could time individual projections (block 3), count distinct values
(block 1), or try a likely target and time a `DEFINE` override. The
generator gives away a clue: the expensive column also selects more rows.
In **35/35 lane rows** in the five initial reports its result was the
largest, about 2.5 million versus 1.5 million. Blocks 2 and 4 tried the
right override on the very next query. This is evidence of an available
shortcut, not proof of how the agent inferred cardinality. Query's
client timings include transport and decoding, not just engine work.

Block 1 is the counterexample to a universal token or cost loss. The
query agent initially timed the unchanged model after drafting, mistook
that for a slow rewrite, then recognized it needed `DEFINE`. It used 22
queries, five drafts and 30 API turns. D used nine turns and spent 14.42888
fewer credits, but still took 25.047 s longer.

**Ledger.** Both arms checked period 1 against the posted amounts by code.
Every submission reversed just the five required codes in a single row
iterator; none depended on the audit column or the period. The live logs
support the reconciliation, unlike the files claim below. D took 47 API
turns against Q's 32, including failed attempts to express comparisons.
Neither arm needed a debugger to find these discrepancies.

### Cost of tool use

| Task · arm | API calls | API seconds | Completed tool seconds | Reply bytes | Failed calls |
|---|---:|---:|---:|---:|---:|
| Speed Q | 61 | 292.775 | 67.763 | 32,435 | 1 |
| Speed D | 43 | 253.577 | 509.564 | 266,490 | 1 |
| Ledger Q | 32 | 152.812 | 29.526 | 16,338 | 0 |
| Ledger D | 47 | 232.736 | 70.454 | 75,216 | 9 |

On speed, completed profiles alone took longer than all five Q starts
combined. On ledger, both API time and server time grew. The CLI's
`toolTokenCount` was 4,707 vs 475 for speed and 4,709 vs 477 for ledger
(D vs Q). Don't add these to input or charge the difference per turn:
the first speed inputs were 6,284–6,290 vs 3,831–3,840. Reused context
also costs less than fresh input.

| Task · tool | Completed / started | Errors | Server seconds | Reply bytes | Largest | API turns requesting only this tool | Credits on those turns |
|---|---:|---:|---:|---:|---:|---:|---:|
| Speed · profile | 40/41 | 0 | 417.671 | 98,800 | 19,870 | 7 | 19.25152 |
| Speed · equiv | 23/23 | 1 | 91.017 | 145,912 | 21,528 | 5 | 12.27224 |
| Speed · lookup | 36/36 | 0 | 0.126 | 17,592 | 2,351 | 6 | 11.27764 |
| Speed · check | 6/6 | 0 | 0.016 | 300 | 50 | 4 | 7.38890 |
| Speed · run | 2/2 | 0 | 0.718 | 1,052 | 767 | 1 | 3.23854 |
| Speed · query | 56/56 | 1 | 67.684 | 23,919 | 1,603 | 37 | 42.01626 |
| Ledger · run | 17/17 | 0 | 53.528 | 49,417 | 8,331 | 9 | 12.12820 |
| Ledger · equiv | 12/12 | 7 | 16.673 | 11,315 | 3,322 | 4 | 4.33946 |
| Ledger · lookup | 30/30 | 0 | 0.126 | 13,202 | 1,274 | 4 | 11.18150 |
| Ledger · check | 15/15 | 0 | 0.111 | 750 | 50 | 4 | 6.87090 |
| Ledger · query | 20/20 | 0 | 29.403 | 10,862 | 1,583 | 11 | 15.57918 |

No `probe`, `explain`, `diverge` or `why_blank` calls. The [call
breakdown](calls.csv) includes file, draft, submit and control costs too.
`only_*` counts a model turn once if it requested one tool kind, even
several times. `mixed_turns` counts appearances; never sum them across
tools. These are charges for **requesting** tools, not a bill for server
execution or an estimate of marginal savings. The next turn can pay for
reading replies. In speed 0, seven profiles in one turn preceded an input
jump from 7,833 to 17,792 tokens. In speed 2, four equivalence calls
preceded a jump from 12,052 to 21,749. The 21,528-byte speed 4 reply
exceeded the CLI's inline limit: the agent got a file notice without a
general file reader. Sent bytes are not necessarily tokens seen.

Six of seven ledger `equiv` errors supplied both `right` and `edits`;
two of these also supplied an unsupported `rowLimit` and got a generic
schema error. The seventh used an expression where a model reference
was required. The seven took 3.360 s on the server. Two multiline drafts
were corrected in the same starts. Speed had one invalid comparison
template on D and a DAX syntax error on Q. Inconclusive blank-only
comparisons in speed 0 and 4 are **not** positive proof of equivalence,
even where the prose suggested otherwise. Nor is a completed comparison
that reports differences a failed tool call.

## DAX quality and engine checks

Power BI found no hidden value, shape, blank or contract failures in
the submitted live repairs on either version. Every graded live speed
repair won 7/7 warm comparisons per version and passed the median and
noise gates. [All samples and both ratios per repair](timings.csv) use
engine milliseconds, one warm-up per side then seven alternating pairs;
ratios ranged from 6.66× to 15.65×. Same expressions sometimes got
different ratios on fresh models. No cold-cache or universal equivalence
claim follows.

The Copilot agent running this evaluation scored each stage's shuffled
patches **before opening its key**. It knew stage outcomes and was not
an independent human reviewer. Each column is a separate binary judgment
summed over joint solves, not a vote on correctness.

| Task · arm | Clear expression/naming | No needless work | General rule |
|---|---:|---:|---:|
| Speed Q | 3/4 | 3/4 | 3/4 |
| Speed D | 4/4 | 4/4 | 4/4 |
| Ledger Q | 5/5 | 5/5 | 5/5 |
| Ledger D | 5/5 | 5/5 | 5/5 |

The integer cutoff with `KEEPFILTERS` preserves the existing intersection.
In speed 1, Q instead subtracted a second sum for the excluded range,
then converted zero to blank. The generic result name obscured the
complement, it did extra work, and zero can be a legitimate sum outside
these strictly positive units. The agent had checked that assumption;
the repair passed. The fixed code sets on ledger are the business rule,
not sample exceptions. The blind scores did not change the grades.

## Files-gate exception

The original files stage **failed its gate**. Easy passed. Speed preserved
values but targeted a decoy and claimed it was the expensive column with
no data to support that claim. It won 4/7 and 2/7 pairs (1.37× and 0.78×).
It was a false `done` (1/1 speed start and 1/1 speed `done`; 1/3 files
starts and 1/2 files `done` overall).

Ledger attempted one `unsure` submission with four three-digit integers.
The harness demanded comma-separated integers but silently limited each
to two digits. It rejected a syntactically valid wrong answer, and the
agent treated its one attempt as spent. **The original `no_submission`
and ineligible summary stand.** No frozen patch, no official evidence
grade, no `done`, no retry. The explanation claimed a period-1 comparison
the agent could not have made: the log shows only file inspection, draft
acknowledgments/errors and the rejection. Drafting does not run DAX.

Separately, the unchanged grader ran that exact last draft and rejected
submission **post hoc** on the two original-seed versions. It failed
values on both and the code set was wrong. On that condition the user
explicitly authorized continuation. A separate decision record and
continuation manifest retained the original seeds and both pins. We did
not change the general gate, overwrite a score or buy a replacement.
The [boundary fix](boundary.py) accepts signed integers of any width,
leaves values to grading, and clarifies draft constraints and that only
an accepted submit counts. Both live arms used the same revised wording.

## What to fix first

1. **Daxwright and agent strategy: reduce repeated profiling.** Offer a
   compact way to rank report contributions without six separate trace
   setups. Show the time cost before another detailed comparison. Agents
   should stop when they have enough evidence to submit. Repeated work
   dominated speed and coincided with the only live timeout; the data
   don't separate trace setup from measured queries.
2. **Harness: remove the output clue in a future round.** Match selectivity
   across expensive and cheap columns, then revalidate the timing signal.
   The current task rewards spotting an outlier as well as profiling.
3. **Daxwright: make comparisons harder to misuse and cheaper to read.**
   Expose mutually exclusive inputs, name invalid fields, show the query
   template and return compact differences first. Trim or defer unused
   tool definitions and make details retrievable without filesystem access.
   These are interface gaps, not evidence of incorrect engine results.
4. **Harness and CLI: separate acceptance from correctness and persist
   billing before shutdown.** The integer-width defect was fixed here.
   Reconcile the local usage ledger automatically in a future runner;
   event-only totals materially undercount accepted answers.
5. **Agent: cite observations and test the actual candidate.** Mark guesses
   as such, distinguish an inconclusive check from a match, and use `DEFINE`
   for query previews. Don't infer a draft ran from an acknowledgment.

Five paired draws per task, one agent model and two synthetic distributions
cannot establish general benefit, harm, equivalence, or the causal effect
of any tool. Near-perfect correctness leaves little room to distinguish
arms. Serial order alternated, but fresh models isolate caches, not
capacity or network variation. No product changes were made.

## Audit

On 2026-12-28 the three stages cost **22.06012 + 66.67456 + 252.23280 =
340.96748 AI credits** against about 470 estimated. After files, retaining
the live estimates projected 462.06012; after comparison the observed
hard pairs projected 310.46212. Both easy comparisons and both hard pairs
passed the comparison gate. All 25 starts ran serially, no smokes, guided
runs or retries. The helper confirmed all **71** temporary deletions:
one readiness check, four files grades, two post-hoc grades, 22 live
attempts and 42 live grades. Final service inventory and local ledger
showed none left.

Files used `da95e7881d556652a584f1743656b3a9c1c1cae1`; comparison and
repeats used `d175d33e8f69d52c0c5f2db00653cb9c28fcfc65`. Only the
boundary and offline tests differed. We checked clean pins, prompts,
allowlists, model (`gpt-5.6-sol`), seeds, grader and these SHA-256 hashes:

| Build | SHA-256 |
|---|---|
| Daxwright, locked release | `2b4e3ab145df6eb2fc3a50a9642c09b103270a8d6b2b5e28e8a51f7f5ac169bf` |
| Fixture helper | `81d585f70692c6811ea87acea68c200b57953bd70c5fecbae4feb7e4679e7226` |
| Query engine | `429221b509efc7cc80e4ad25d6a0ffcde5938d7744b5cde05bec44584f7d05c5` |
| Copilot CLI 1.0.130-12 | `5f3043ada53310b21c96130c152375850754c9551d9b46c1f8d37d11b44f751a` |

We paused after the first acceptance. The process stopped before a
summary turn, but the event file lacked the submit turn's 0.36080 credits.
The private CLI SQLite usage ledger had all six charges, including that
turn before acceptance. Across all starts we reconciled 192 flushed usage
events with **215** itemized API records, checking token prices and the
available final counters. The 23 missing events were accepted submissions:
**35.54422 credits** absent from the harness totals. No observed billing
after acceptance. We used the ledger once, not the sum of both sources;
credits are recorded nano-AIU divided by a billion, not imputed costs.
`partial` preserves the CLI final-counter flag. The timeout was inside a
tool call, with seven API records in both sources. Of 412 tool starts,
411 completed on the server, 16 with errors. There were no client-only
starts and 23 server-only submits relative to the flushed client logs.

Seconds include startup through acceptance or termination, not provisioning,
grading or cleanup. API duration isn't reasoning time. Server milliseconds
sum completed calls at local clock resolution; zero may mean less than a
tick. Clocks need not add up. Bytes are redacted response text in UTF-8,
including withheld acceptances. Empty CSV grades mean not applicable or
ungraded, never a zero score.
