# DispatchLab pilot: without Daxwright

On 2026-12-21, Copilot CLI 1.0.126-4 ran `gpt-5.6-sol` once per task, in a
fresh process with the synthetic TMDL in the prompt. No Daxwright tools were
available. Desktop graded the returned expressions against 17 cells each.

| Task | Result | Agent seconds | Input tokens | Output tokens |
|---|---|---:|---:|---:|
| name | pass | 18.97 | 4,152 | 11 |
| arguments | wrong_blank | 15.41 | 4,186 | 23 |
| row | pass | 12.84 | 4,160 | 19 |
| filters | pass | 14.11 | 4,196 | 230 |
| blank | pass | 17.83 | 4,181 | 30 |
| total | pass | 11.86 | 4,190 | 194 |
| rewrite | pass | 10.59 | 4,191 | 142 |
| **All** | **6/7 passed** | **101.61** | **29,256** | **649** |

The arguments fix, `ROUND ( DIVIDE ( [Billed], [Total Units], 0 ), 2 )`,
compiled and handled a zero-unit dispatch. Only the empty East/Bag card
differed: Desktop returned blank instead of the requested zero.

Seconds include CLI startup but not grading. Tokens are the CLI's per-model
input and output counts, including cached input and reasoning respectively.
The first trial's counts were read back from its usage file. An earlier CLI
rejected a startup option before contacting a model; no task was retried
with an agent.

This is a smoke test of the runner and grader, **not evidence of tool impact**.
There was no tools arm, no repeated sampling and only one small synthetic model.
It measures returned expressions, not editing an existing project or finding
the problem in a large model.
