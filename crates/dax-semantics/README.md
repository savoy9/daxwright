# DAX function catalog

`dax_semantics::lookup("SumX")` returns a `Function` by ASCII case-insensitive
name, or `None`. `functions()` lists all the built-ins. There is no I/O,
model binding, type checking or evaluation.

`arguments` are **formal slots**, not indices into a particular call. Repeated
slots next to each other with the same `repeat_group` form a unit: for
`ADDCOLUMNS`, slot 1 is each new name and slot 2 is each expression.
`iteration()` identifies the table slot and the slots evaluated for each row.
`filter_effect()` describes this call, not its children. For example `FILTER`
returns fewer rows without applying a filter to its caller; `CALCULATE`
changes the context for its first argument. `volatility()` is intrinsic:
`SUMX` being stable does not make `SUMX(t, RAND())` stable.

`min_args()` and `max_args()` are bounds, not a grammar. An absent maximum
means a repeating signature, not a guarantee of unlimited engine capacity.
Optional slots, overloads, grouping and omitted arguments still need binding.
`returns` describes the shape, not a scalar data type or a promise that the
function is legal in every position. `Unknown` means insufficient evidence:
do not infer a diagnostic or a safe probe from it ([ADR 0008](../../docs/adr/0008-source-the-function-catalog-from-the-engine.md)).

## Evidence

The December 2026 service capture in [engine.txt](tests/engine.txt) accounts
for all 627 `MDSCHEMA_FUNCTIONS` rows:

| Leading `ORIGIN` | Rows | Disposition |
|---|---:|---|
| 3 or 4 | 473 | DAX built-ins, including `INFO.*`, visual calculations and functions with incomplete semantics |
| 1 | 154 | Explicit exclusions: MDX signatures, not DAX. Retain each name, even repeated overloads and names shared with DAX. |

Each line contains the origin, `FUNCTION_NAME` and then `PARAMETERINFO.NAME`
in order. `?` means `OPTIONAL`, `*` means `REPEATABLE` (a following number
is `REPEATGROUP`), `!` means `SKIPPABLE`. No parameter rows means no formal
arguments in this capture. Names and flags are engine facts. The engine gives
descriptions, not a kind enum, and DAX `RETURN_TYPE` and `PARAMETER_LIST`
were empty. No descriptive text, connections or model identifiers are stored.

| Fact | Additional evidence |
|---|---|
| Argument kinds and return shapes | Parameter descriptions and the per-function syntax and return sections in [Microsoft's DAX reference](https://learn.microsoft.com/dax/dax-function-reference), including [INFO](https://learn.microsoft.com/dax/info-functions-dax). [UNION](https://learn.microsoft.com/dax/union-function-dax) and [CROSSJOIN](https://learn.microsoft.com/dax/crossjoin-function-dax) require two tables despite one repeating formal. |
| Row context | [Aggregation functions](https://learn.microsoft.com/dax/aggregation-functions-dax), [FILTER](https://learn.microsoft.com/dax/filter-function-dax), [GENERATE](https://learn.microsoft.com/dax/generate-function-dax), [CONCATENATEX](https://learn.microsoft.com/dax/concatenatex-function-dax), [TOPN](https://learn.microsoft.com/dax/topn-function-dax), [RANKX](https://learn.microsoft.com/dax/rankx-function-dax) and the per-row parameter descriptions. |
| Filter context | [CALCULATE](https://learn.microsoft.com/dax/calculate-function-dax), [CALCULATETABLE](https://learn.microsoft.com/dax/calculatetable-function-dax), [RELATEDTABLE](https://learn.microsoft.com/dax/relatedtable-function-dax), [KEEPFILTERS](https://learn.microsoft.com/dax/keepfilters-function-dax) and the linked modifier pages. |
| Volatility | [RAND](https://learn.microsoft.com/dax/rand-function-dax), [RANDBETWEEN](https://learn.microsoft.com/dax/randbetween-function-dax) and the [local](https://learn.microsoft.com/dax/now-function-dax) and [UTC](https://learn.microsoft.com/dax/utcnow-function-dax) clock/date functions can vary across evaluations. This does not predict cache or refresh timing. Ordinary deterministic operations are individually listed, not inferred from a prefix or lack of contrary evidence. |

[Four queries](tests/contexts.dax) use only the literal rows 2, 4 and 9.
[Recorded observations](tests/contexts.txt) are named numeric witnesses
(the ordered text `942` is stored as digits). The paired controls distinguish
iteration from context transition, replacement from intersection, and
clearing from retaining a filter. They do not test relationships, model
measures, visual shapes, Desktop or every optional argument. These are
original queries and factual classifications, not copied documentation or
third-party implementations.

## Regenerate

Offline, from the repository root (Python 3.10+, standard library only):

```sh
python tools/function-catalog/generate.py
cargo test --locked -p dax-semantics
```

To update the engine facts, use an approved isolated model and a separate
checkout of [xmla-rs](https://github.com/savoy9/xmla-rs) at
`bf47c159120e0072ba22b3c2b2ab1983b8188a34`. The MIT driver runs the capture
only; it is not a dependency of this workspace. In PowerShell 7, set
`$driver` to that checkout and set `WORKSPACE` (full XMLA address) and
`MODEL` in the environment. Use an existing Azure CLI login.

```powershell
Copy-Item tools\function-catalog\capture.rs,crates\dax-semantics\tests\contexts.dax "$driver\examples"
cargo build --manifest-path "$driver\Cargo.toml" --example capture
foreach ($mode in 'functions', 'contexts') {
    az account get-access-token --resource https://analysis.windows.net/powerbi/api --query accessToken -o tsv |
        & "$driver\target\debug\examples\capture.exe" $mode > "$env:TEMP\$mode.txt"
    if ($LASTEXITCODE) { throw "Capture failed: $mode" }
}
```

The example requests only the function rowset (rejects more than 1,024 rows)
or the four fixed one-row queries. Engine timeout is 10 seconds, retries off.
Review the temporary files **outside git**. Verify every new name and label
is generic; never import user functions, tenant identifiers, raw responses,
tokens or model data. Compare `contexts.txt` against the recorded witnesses;
investigate changes rather than accepting them automatically.

Copy the reviewed `functions.txt` to `tests/engine.txt` in this crate. Review
new or changed roles and returns in [generate.py](../../tools/function-catalog/generate.py)
and behavior in [lib.rs](src/lib.rs), including slot indices. Add literal
witnesses for newly understood contexts. Regenerate offline and inspect the
diff. New unreviewed functions retain their signatures with unknown behavior;
new origins or duplicate DAX names require explicit review.
