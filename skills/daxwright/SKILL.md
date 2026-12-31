---
name: daxwright
description: Use Daxwright to write, rename, check, test, debug or profile Power BI DAX. Covers TMDL measures, calculation groups, functions and Rayfin .dax queries.
---

# Daxwright

Use available MCP tools or the CLI (`daxwright --help`). Report skipped steps.

- **Offline:** use a TMDL `definition` folder for edits. For `check`, `lookup`,
  `lint` or `impact`, a `.bim` or `.vpax` also works. A VPAX without `Model.bim`
  gives only names and expressions. Report the gap. Offline MCP offers `check`,
  `lookup` and `impact`, or just `check` for a saved schema. If advertised, prefer
  `queryFile` under `--root` or the startup folder to copying DAX.
- **Live:** supply the same target and identity on each call. Desktop uses
  Windows sign-in; the service uses `az login`. Keep live data and replay DAX private.

Read JSON `status`, not just MCP `isError`. **Never treat `degraded` or `refused` as a pass.**

- `ok` (0): check coverage and `truncated`. Static checks don't verify values.
- `degraded` (1): investigate missing coverage, differences or failed assertions.
- `refused` (2): fix the reported cause and retry, or report the blocker.

Read only the relevant task guide:

| Task | Guide |
|---|---|
| Write or generate measures, calculation groups or functions | [Author](references/author.md) |
| Change or rename a model object, or share functions | [Impact and comparison](references/change.md) |
| Write or rewrite a Rayfin `.dax` query | [Query contract](references/queries.md) |
| Investigate a wrong, blank or slow result | [Diagnosis](references/diagnose.md) |
| Add tests or synthetic data | [Tests and fixtures](references/tests.md) |
