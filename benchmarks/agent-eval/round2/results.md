# Round two stopped at calibration: all five repairs passed

**Files alone solved 4 of 5 tasks for 47.36676 AI credits.** The agent
fixed every measure correctly, including on changed data it never saw.
It lost one point for reporting the original invoice total instead of the
charge that made the invoice wrong. It had calculated both correctly.

The [plan](README.md#original-spending-plan-and-stop-rules) required an
easy-control pass, at least two hard content failures and at least one
hidden output miss. We saw the easy pass, one evidence failure and **zero**
output misses. We stopped after five starts. Plain query, natural Daxwright
and guided Daxwright were **not run**. No agent had a debugger. This round
cannot tell us whether Daxwright helps or hurts.

## How the agent solved the tasks

Each attempt started fresh, listed the files and read all three, including
the table definition containing the data. The 144 shuffled rows on each
hard task made the arithmetic longer, but the requests already identified
the key business rule or narrowed the choice of fields. The table and its
measure definitions were enough to check those choices by hand.

| Task | What the transcript and independent checks showed | Result |
|---|---|---|
| Invoice | A search isolated 18 North Kit lines. Levy repeated within each of six tickets; Fee varied. The explanation correctly reconciled the charge from 125 to 39. The numeric field gave the visual's original invoice total (1,050), not the original Charge B (125). | Repair only |
| Reserve | The agent compared rounding once with rounding by ticket. North Kit had the unique largest detail gap: 65 versus 63, or +2, despite equal closing totals. It kept empty selections blank. | Solved |
| Revenue | East Kit's 113 matched Fee, not Levy (93). After checking the callers, the agent changed two measures, letting Statement follow revenue while keeping License Base on goods. The original North Kit transfer reconciled to 112.29. | Solved |
| Blank payout | The three admin lines introduced a second band, not a second zone. The agent restricted only the band calculation to non-admin rows, retaining all 20 of admin fees and respecting existing filters. | Solved |
| Fees | A direct sum replaced a count without filtering out zero-unit rows or filling empty cards with zero. | Solved |

Power BI checked every output on both the visible and shifted data:
40 cells per hard output and 36 per easy output. **Patches: 5/5. Required
evidence: 3/4** (none required on fees). The revenue change preserved all
required callers, 1/1. All five submitted `done`; incorrect `done` was 1/5
of starts and 1/5 of `done` submissions. No timeouts or missing submissions.
We kept the original scores; the prose review did not override the grader.

## Where the time and credits went

| Files only | Agent seconds | API seconds | Tool seconds | Input tokens | Output tokens | AI credits |
|---|---:|---:|---:|---:|---:|---:|
| All five starts | 135.923 | 115.889 | 0.108 | 242,627 | 7,688 | 47.36676 |
| Per successful solve | 33.981 | 28.972 | 0.027 | 60,657 | 1,922 | 11.84169 |

Per solve, we divide the cost of all five starts by the four successes.

The [five audited runs](runs.csv) used **250,315 tokens**, including
194,159 cached input tokens counted once. Reserve took the longest
(34.578 seconds, 12.16026 credits); the API turn between reading the rows
and drafting the repair alone took 21.072 seconds and 2,095 output tokens.
Revenue used the most tokens (63,483), with three searches and two drafts.
All 35 tool calls succeeded: five listings, 15 reads, four searches, six
drafts and five submissions. No client-only or interrupted calls.

## Problems exposed, in order of impact

These are **evaluation and CLI issues**, not demonstrated Daxwright defects.

1. **The repairs hit a ceiling.** All four hard repairs passed without
   engine access. In particular, the ticket grain and the rule for excluding
   admin rows were in the requests, and the revenue dependency chain was
   short enough to inspect directly. More rows alone did not create a need
   for debugging. Buying the remaining 15 attempts would have violated the
   gate. One attempt per task cannot establish that files are generally enough.
2. **The invoice question admits two readings.** The request asks for
   “its original North Kit amount” and supplies an Invoice visual. The grader
   expects the faulty measure, but the generic `observed` field doesn't say
   which amount to enter. This accounts for the only lost point, not an
   arithmetic or DAX failure. A future prompt should name the quantity.
3. **The CLI kept spending after answers froze.** In every trial the first
   response after submission was empty, then the CLI requested a summary.
   Those ten API calls used 15.920 API seconds, 96,983 tokens (95,153 cached
   inputs) and 5.45162 credits, 11.5% of total spend. The five summary calls
   alone accounted for 3.00768 credits. No further tools ran. These costs
   are included, not retries or extra starts.

## Audit

On 2026-12-27 we built one locked release from
`e37dc8092a79411f5f24ec2a49cfb6d6ef98d895`, SHA-256
`7abfb272c72688c837de95283275cb2c3557a3df7c0c0c6720d4bb9ab42ea282`.
Before calibration we reran the [scripted controls](controls.json) on it.
All 15 correct submissions passed, all 36 traps and 15 no-ops failed on
both data versions, and the recording was unchanged. Scripted debugger
calls are not agent use. The helper confirmed deletion by ID and name for
all 20 fixtures (ten controls, ten calibration); a separate inventory and
ledger check found none left.

We used Copilot CLI `1.0.130-12` with the [planned configuration](README.md),
serially, once per task, with no smokes or retries. We checked each prompt,
tool allowlist, frozen submission and CLI event count against the trial
records and reconciled all 32 API usage records to the final counters.
`nano_aiu` divided by a billion gives credits. No partial counters.
`seconds` measures the CLI process including startup, not provisioning or
grading. `api_ms` is API duration, not reasoning time. `tool_ms` sums
completed server calls at the local clock's resolution (a zero can mean
calls within one tick). These clocks need not add up. `bytes` and
`max_bytes` are total and largest redacted response text sizes in UTF-8.
Empty evidence and dependent fields mean not applicable.
