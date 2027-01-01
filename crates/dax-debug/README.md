# Debug a visual cell

Use `--desktop <port>` or `--service <workspace XMLA URL> <model>` with full
metadata access. By default an administrator may see more rows than the
report viewer. For all four commands, pass the same [identity options](../dax-live/README.md#query-identity)
(`--role` once per role, `--as-user` for a user) to discovery and replay.
Each invocation uses one verified identity for the baseline and every replay.
The caller reads metadata and snapshots separately. `list` can therefore
show definitions that the query identity cannot use.

Impersonation does not relax the metadata requirements. The synthetic
service test model lacked `TMSCHEMA_CALCULATION_EXPRESSIONS` even for the
caller, so we verified restricted debugger values on Desktop only.
The same query rules apply to Import, Direct Lake, DirectQuery,
Dual and composite models. You manage data loads between queries. A refresh
timestamp or bookmark alone does not invalidate a replay; changed model
definitions or changed original results do.

On a disposable copy of [DispatchLab](../../benchmarks/agent-eval/),
this PowerShell 7 example filters to West but reads the child after `REMOVEFILTERS`:

```powershell
$q = 'DEFINE MEASURE Dispatch[Demo] = CALCULATE([Total Units]+2,REMOVEFILTERS(Dispatch[Depot])) EVALUATE SUMMARIZECOLUMNS(TREATAS({"West"}, Dispatch[Depot]),"Score",IGNORE([Demo]))'
$cell = '{"resultSet":0,"column":"[Score]","row":{}}'
$argsForCell = @('probe','--desktop',$port,'--query',$q,'--cell',$cell,'--node')
$list = daxwright @argsForCell list | ConvertFrom-Json
$child = $list.engine.nodes | Where-Object expression -eq '[Total Units]'
$path = ConvertTo-Json -InputObject $child.path -Compress
$result = daxwright @argsForCell $path | ConvertFrom-Json
$result.engine.queries[-1].resultSets[0].rows[0][0]  # integer 21, not West's 3
```

`--query -` reads the original UTF-8 DAX from stdin. `--edits` takes a complete
[matching TMDL folder](../dax-live/README.md#previewing-edits) on both invocations.
No deployment or model writes. All four commands also work [over MCP](../../docs/commands.md#register-the-mcp-server)
with `edits: true` for the startup folder.

`list` reads metadata but runs no DAX. Each `path` is a JSON array of opaque
[node IDs](../../docs/adr/0006-shared-json-formats.md): each call site on the
way into another measure or function, then the selected node. Query definitions use the
original query text; model and edited bodies use their exact expression text.
Choose by path and span, not by matching text when an expression repeats.
An optional `refusal` explains why that occurrence cannot be selected.
`dax_debug::analyze` exposes the same analysis without I/O.

Use exact output labels as in `run`, with the zero-based `resultSet` and every
typed grouping key, e.g. `"row":{"Dispatch[Depot]":{"kind":"string","value":"West"}}`.
For a matrix, specify **both** axes and all Boolean subtotal flags, not the
index. If the header result has no `ORDER BY`, the debugger asks the engine
to verify the index instead of trusting the order in which headers arrived.
For `EVALUATE { [Total Units], 0 }`, use `[Value]` and `{}`. For
`EVALUATE { (1, [Total Units]), (2, 0) }`, use `[Value2]` and `{}`.
The selected constructor column must have just one nonliteral expression,
whose uncoerced value identifies exactly one row. For
`EVALUATE ROW("v", [Total Units]+2)`, use `[v]` and `{}`. Inline expressions
keep their query spans and are not converted to measures.

The baseline, optional address check, calculation group selection, independent row check
when required and companion share `--max-queries` (4), `--max-rows` (2,000)
and `--timeout-ms` (30,000). Unsorted headers and multi-cell constructors
cost one extra request per cell, shared across steps in `explain`.
The exact DAX texts are in `engine.queries`.
Only the selected value or row set is returned, at the original result
ordinal in the last replay; other result sets are empty after comparison.
`ok` (0) and `degraded` (1, with reason) may carry a typed `blank`. `refused`
(2) carries usage but never values. **Never log stdout:** even discovery and
replay text can contain private definitions.

## Step inside a function

Keep the original query. `probe --node list` follows calls into model and
`DEFINE FUNCTION` bodies, including nested calls. Each call's `bindings`
pairs the parameter declaration (including type and passing mode) with
the argument text. This is **not** a value: probe a parameter use for
the typed value at that point. For example, the inner `x` in
`Lab.Check([Total Units])` can have two different answers:

```dax
DEFINE FUNCTION Lab.Check = (x : STRING EXPR) =>
    CALCULATE(x, Dispatch[Depot]="West")
EVALUATE SUMMARIZECOLUMNS(TREATAS({"East"},Dispatch[Depot]),"v",IGNORE(Lab.Check([Total Units])))
```

On DispatchLab, Desktop returned `"3"` for `EXPR` (West, at use) and
`"13"` for `VAL` (East, once at the call). The replay keeps the original
signature and arguments so Power BI performs conversions too: `INT64 VAL`
bound to `2.8` gave integer `3` even inside `x*0`. Each projection still
has to reconstruct the original cell. Spans refer to the query, model
`function.expression` or edited TMDL, never to the replay function.

Use the path with `probe`, `explain` or `why_blank --node` to select a
scalar inside the body. A skipped branch has no value, so the whole
explanation may be `degraded` even when the selected branch checks out.
Table and reference parameters, shadowed model references, volatile
arguments and unverified calculation-item or iterator contexts can leave
gaps. A nested call passed as an argument needs a proven unguarded use
in the caller's context to step into that argument independently.

## Inspect rows

Select the table argument to see just its rows, or select a scalar in the
iterator body to see the input columns **and** the scalar on each row. For
example, on DispatchLab using the same `$cell`:

```powershell
$iter = 'DEFINE MEASURE Dispatch[Demo] = SUMX(VALUES(Dispatch[Sku]),[Total Units]+1) EVALUATE SUMMARIZECOLUMNS(TREATAS({"East"},Dispatch[Depot]),"Score",IGNORE([Demo]))'
$argsForRows = @('probe','--desktop',$port,'--query',$iter,'--cell',$cell,'--node')
$steps = (daxwright @argsForRows list | ConvertFrom-Json).engine.nodes
$units = $steps | Where-Object expression -eq '[Total Units]'
$id = ConvertTo-Json -InputObject $units.path -Compress
$answer = daxwright @argsForRows $id --row-limit 1 | ConvertFrom-Json
$replay = $answer.engine.nodes[0].replay
$replay.rows  # rowCount "2", limit 1, truncated true
$answer.engine.queries[$replay.query].resultSets[$replay.resultSet]
```

A row probe returns one node. `replay.column` identifies the selected scalar
by label and is absent for a table. The other columns are the original input
columns. Rows are a multiset: keep duplicates, don't infer iterator order or
join two samples by position. An empty table has columns and zero rows.
`replay.rows.rowCount` is a decimal string from a separate engine count.
`--row-limit` defaults to 100 per bag (1–1,000). The effective `limit` can
be lower: `--max-rows` pays for the complete visual replays and the decoded
rows returned. A shorter list sets **both** `replay.rows.truncated` and the
command's `truncated`, even on `ok`. Multi-cell constructors, unsorted
matrices, partly grouped rows and three-level steps instead refuse a clipped bag with
`probe-row-limit`. The visual itself must never be truncated.

Inputs need 1–16 known scalar columns. They include model tables, `VALUES`,
`DISTINCT`, `FILTER`, grouping-only `SUMMARIZE`, same-table `ALL` (existing
combinations, not a cross join), `CROSSJOIN`, `TOPN` including boundary ties,
`CALCULATETABLE`, `CALENDAR` and single date columns in `DATESBETWEEN` and
related date functions. `ADDCOLUMNS` and `SELECTCOLUMNS` need explicit
name/expression pairs. A direct rename and a computed field can filter very
differently: the probe reads the materialized aliases from the original
table, never replacing them with like-named model columns. Look for
them in `COUNTROWS`, two-argument `SUMX`, `AVERAGEX`, `MINX`, `MAXX`, `MEDIANX` or `FILTER`,
or a direct `FILTER` or `VALUES` filter of `CALCULATE` or `CALCULATETABLE`.
Three-argument `MINX` and `MAXX` also allow a probe of the **table input**.
The replay keeps the variant flag; the two-argument body reconstruction
would lose it, so per-row body probes still refuse. The `FILTER` predicate
shows all input rows; the `FILTER` table shows only survivors.

For an `IF` arm, `replay.rows.skipped` contains the input fields of each
displayed row where the arm did not run, **without** a value. Reached rows,
including blanks and empty strings, stay in the result set. `rowCount` and
the display limit cover both kinds together.

For example, select `[Total Units]` inside
`SUMX(VALUES(Dispatch[Depot]), MAXX(VALUES(Dispatch[Sku]), [Total Units]))`.
The result set holds depots and their outer body values. For each displayed
parent at index `i`, `replay.rows.children[i]` is part of that same record:
`{kind:"reached",data,rows}` holds the child result set and its own count,
limit and truncation metadata, or `{kind:"skipped"}` means the inner
iterator did not run. An empty `data.rows` is a reached empty domain.
At three levels, follow `children` again for each middle row. Look up
`replay.column` in the leaf columns. Both parent inputs must give
unique keys: `VALUES` or `DISTINCT` of one column, `ALL` of one or more
columns, or grouping-only `SUMMARIZE`. `FILTER`, `TOPN` and `CALCULATETABLE`
can wrap these domains without duplicating a key. The replay keeps the
original expression, including boundary ties and the distinction between
`VALUES` and `DISTINCT` on a blank key. Each child stays with the **whole**
parent tuple. Even when the middle input is empty for every parent,
`replay.column` still names the selected scalar. Nesting more than three
deep, duplicate-prone parents and unproven demand are refused.
For an iterator in a `VAR` initializer, the independent check accepts
direct eager uses such as `RETURN n+1`, not `RETURN IF(test,n,0)`.

Boolean calculation filters, including inside `KEEPFILTERS`, are row probes
too. For `CALCULATE([Total Units], Dispatch[Depot]="West")`, select the
comparison to see every distinct depot and its Boolean result, even in an
East cell. The replay uses `FILTER(ALL(Dispatch[Depot]), ...)` in the original
filter slot. Multiple columns from one table produce existing combinations,
not a cross join. Scalar aggregation arguments do not add row keys.
Literal `IN` lists and `&&`/`||` predicates work with the same checks.
Select the whole predicate if the right side is skipped on some rows.

In `CALCULATE` and `CALCULATETABLE`, select **`KEEPFILTERS(...)` itself**
to see the distinct keys visible after context transition and *all* the
call's filters. Select its argument instead for the predicate results or
input table **before** application. For example, in a West cell:

```dax
CALCULATE([Total Units], KEEPFILTERS(Dispatch[Depot] = "East"))
```

The predicate is true for East, but the wrapper has no rows: East
intersected with West is empty. Without the wrapper, East replaces West.
These are visible keys, not an enumeration of all filters on the model.
The engine projects `VALUES` for one key or existing tuples for several
keys from one table. It checks a `CALCULATETABLE` of those keys against
an independent `CALCULATE` of the row serializer. No intersection in Rust.
For example, `FILTER(ALL(Dispatch[Depot]), ...)` and `VALUES(Dispatch[Depot])`
retain their lineage. An unknown or mixed-table key set cannot establish
that projection. `SUMX(KEEPFILTERS(table), ...)` changes the iterator's
transition instead: probe the enclosing result, not that wrapper.

The companion keeps the whole input and original body in `ADDCOLUMNS`.
It checks the count, re-aggregates the full bodies (counts matches for
`FILTER`) and rebuilds the parent with the captured child. Even a small
floating-point change can refuse the node. Simple legacy probes bound
`TOCSV`, not the iteration.

Nested, conditional, partly grouped, extended-input, multi-cell constructor and matrix row steps cost **one extra
query** each (normally three requests for `probe`, two per such step after
the shared baseline in `explain`). The [independent check](src/rows/proof.rs)
rebinds the source path and span, walks out through the original calls,
guards and transitions, and projects tagged rows with `CONCATENATEX` rather
than the companion's `ADDCOLUMNS`/`TOCSV`. Both commands use the same
[verification step](src/verify.rs) to reserve both queries, charge the
independent rows and check room for the companion. Both complete bags count
against the row budget, including every child, before the display limit. The bags
must agree on fields, typed values, reachability and duplicate counts within
each parent. A missing check or a mismatch refuses the step.

Matrix checks enumerate all groups at the chosen grain without rollups,
with a keep marker. They need unpadded axes over the same `SUMMARIZECOLUMNS`
and a lossless ordered index. With no header order, replay the original
results plus two witnesses: headers sorted by every `SUBSTITUTEWITHINDEX`
term and a copy of each key carried through `SUBSTITUTEWITHINDEX` itself.
Require a permutation of the complete axis and matching contiguous indices
starting at zero. Conflicting or incomplete explicit orders still refuse.

**Partly grouped keys.** A filter on `(Depot, Sku)` can be intact at
detail and grand total, but split at the Depot subtotal. The debugger
never replaces pairs with separate lists or changes a rollup. It checks
two different cases:

- For a single two-column `TREATAS` on one table directly in an unpadded
  `SUMMARIZECOLUMNS`, use the selected Boolean subtotal flags, not blank
  keys. Independently enumerate all groups at that grain without rollups,
  retaining the original filter, and check the root and complete bag.
  If both columns or neither are grouped, the split at another grain
  does not disqualify the cell. If just one is grouped, allow a direct
  `COUNTROWS` input or one two-argument `SUMX`, `MINX`, `MAXX`, `MEDIANX` or `AVERAGEX` whose
  same-table keys include **both columns or neither** and whose scalar body
  cannot change filters except through that row transition. Simple
  aggregate measures qualify; explicit body filters, nested iterators and
  unproven measure calls do not. Apply the same check to `FILTER` predicates
  and `TOPN` ranking expressions in the input. A copied model body must not
  capture a query override. Check the consumer even for its table
  argument. Renamed outputs, level filters and calculation groups do not
  qualify for this exception.
- A unique parent such as `SUMMARIZE(Dispatch,Dispatch[Depot],Dispatch[Sku])`
  transitions **one pair at a time**, not a multi-row filter. In an
  unfiltered summary without calculation items, keep the whole parent in
  both projections. Each descendant needs a disjoint unique same-table
  key, such as `VALUES(Dispatch[Rate])`. Compare every child bag under its
  own parent, including empty bags.

The [codec](src/rows.rs) sends tagged ASCII fields, not formatted CSV values
or JSON. It distinguishes empty text from blank, encodes text by character
code before case folding, and uses invariant integer digits, four currency
places and whole-second ISO dates checked against the original. Doubles use
two small integer parts of the binary significand and a power of two, not
rounded decimal text. Fractional-second dates, unsupported exponents,
nonfinite numbers, text over 512 UTF-16 units or characters the engine can't
encode, and malformed or incomplete records do not produce values.

## Explain the tree

Using the same `$q`, `$cell` and `$path` as above:

```powershell
$argsForTree = @('explain','--desktop',$port,'--query',$q,'--cell',$cell)
$tree = daxwright @argsForTree | ConvertFrom-Json
$part = daxwright @argsForTree --node $path | ConvertFrom-Json
```

`engine.nodes` is in preorder. The first node is the selected root; each
other `parent` is a zero-based index into this list, including across measure
calls. `--node` takes a full occurrence path from `probe --node list` or a
previous explanation. It narrows the output, not the original filter context.
Every step has either `refusal` or `replay`. Find
`engine.queries[replay.query].resultSets[replay.resultSet]`. If `replay.rows`
is present, read the row set as above. Otherwise match `replay.column` by
exact name in `columns` and take that column of `rows[0]`.

The baseline, batches of up to eight separate typed probes and any retries
share `--max-queries` (32 DAX requests), `--max-rows` (20,000 across all
sets) and `--timeout-ms` (90,000 including metadata). Scalars outside
iterators run first. Scalars in `SUMMARIZECOLUMNS` can share a projection.
A changed result, missing column or failed check discards that projection.
On a stable snapshot, the command tries those steps singly within the
remaining budget.

For other scalar projections and bounded row probes, one request can
carry up to eight independent `EVALUATE`s. Each repeats and checks the
entire visual. This requires a single original `EVALUATE` and no changes
to a shared `DEFINE` variable. Steps needing an independent row proof
still run separately. The debugger reserves room for each visual and
divides the remaining row allowance among the packed probes. A late DAX
error keeps the checked prefix, refuses the failed step and tries the
remaining steps separately if the budget allows. Read `replay.resultSet`
even for a single-cell visual. Discarded queries retain their DAX but no rows.
Under impersonation a redacted engine error stops the whole explanation;
it is not a signal to try individual probes.

`ok` means every selected step has a value. A partial tree or fallback is
`degraded` if it still has verified values. A budget stop sets `truncated`
and marks unfinished nodes. With no verified values, drift or an interrupted
session (including a deadline that prevents final verification), `refused`
retains usage, attempted query texts and any available tree without values.

## Find a difference or a blank

```powershell
daxwright diverge --desktop $port '[Total Units]+2' '[Total Units]+3' --column 'Dispatch[Depot]'
daxwright diverge --desktop $port '[Billed]' --edits $folder
daxwright diverge --desktop $port $q ($q.Replace('+2','+3')) --cell $cell
daxwright why_blank --desktop $port --query 'EVALUATE ROW("Score",DIVIDE([Total Units],0))' --cell $cell
```

Both commands share `explain`'s limits **across the invocation**, including
both sides, replays and retries. They use the same verified identity and
query-only edit closure. `diverge` compares live against the edited version
of the named subject, not every other affected caller. Specify the caller
to debug it. `why_blank --edits` diagnoses the edited version.

Read `engine.finding.kind` and `cell`, then `engine.nodes` (left and right
for a difference, one node for a blank). Each has the expression, source
span, occurrence path and replay pointer described above. `source.kind: dax`
addresses the corresponding original query, including generated contexts
or template substitution, before adding preview definitions. Attempted
queries keep exact DAX; only selected evidence retains data. Never log it.

`ok` (0) can report a `difference` or `blank`: unlike `equiv`, the debugger
is answering a question, not gating a rewrite. A `gap` means **the origin
could be in the unchecked step**. This is a `degraded` (1) observation,
not a claim to have found the first difference or explained the blank.
Fallbacks and budget stops also degrade an answer. Without checked roots
or on interrupted verification the result is `refused` (2), without values.

### Choosing and comparing a cell

- Two expressions use [equiv's sampling](../dax-test/) including totals,
  blanks, single values and pairs. `--column` and `--filter` customize it.
  `--query` **instead** searches one `equiv` template with `[__equiv]`
  and output `[value]`. Take the first unequal paired row in `EVALUATE`
  then serialized typed-key order. Missing rows cannot witness a value.
  With `--cell`, pass two full original queries (or one with `--edits`),
  or two expressions and a template. Matrix cells need explicit keys.
- `noDifferenceFound` covers only `contexts` paired rows, not a proof.
  Compare typed values exactly, including blank versus zero versus empty
  text. Signed double zeroes match. Equal roots, including cancelled errors,
  are not counterexamples. Reuse both original result sets as baselines;
  reserve half the remaining query allowance for the second explanation.
- Follow unequal children in argument order, `CALCULATE` filters before
  the expression they affect. Prune equal subtrees. Follow checked `RETURN`
  values and variable uses back to their initializers, not declaration order.
  Parentheses and verified aliases need not match. Pair like operations by
  position, never by text search. Follow a new three-argument `IF` only with
  a checked Boolean test, a matching returned arm and a skipped other arm.
  A new arithmetic operation on the same checked scalar has no counterpart
  for its extra literal: report the operation and the original scalar.
- Follow each side's own function definition, even for identical call text.
  For a changed unary or binary operator, `finding.operators` names the
  left and right operators only when the operand expressions match and
  both replays show equal typed operands. In the [Desktop controls](tests/findings.py),
  shifting February 28, 2025 back a year selects February 29, 2024 with
  `<` and February 28 with `<=`. `diverge` reports `["<","<="]` with
  `false` and `true` at the two comparisons.
- For a single added or removed `KEEPFILTERS` in a matched calculation,
  `finding.keepFilters` is `added` or `removed`. Both selected replays
  show the **effective keys**, even for the plain argument. The `cell`
  identifies the outer sample; generated blank contexts have an empty
  row key, so read the corresponding `EVALUATE` in the replay. Clipped,
  equal or unmatched keys cannot establish this change.
- For `SUM(t[c])` versus `SUMX(t,t[c]+1)` in an otherwise identical query,
  report the two aggregates, not an invented row step inside `SUM`. Check
  the complete input, column read, literal and changed body first. For a
  direct column comparison inside `FILTER` versus a Boolean calculation
  filter, compare the projected key domains and predicate results. Only
  identify unequal, row-invariant literals when the same operator changed
  truth on a shared key and no key is missing. Other changes of shape can
  leave a gap.
- Compare complete row bags with multiplicity. For scalar row differences
  `iteration` gives the two zero-based replay row indices for the same
  typed input. Follow only that row. Truncation, nested bags and ambiguous
  duplicates cannot identify a first differing row. A different unique
  input can still witness a change if all multiplicities agree. Calculation
  items stay in the explanation at their application sites; trace aligned item bodies
  only when checked, not through unrelated transformations.

### Tracing a blank

`why_blank` returns `notBlank` for a nonblank root. With `--node`, the
selected scalar is the root even if the cell is nonblank. For `blank`, follow
verified measure and function calls, variables, `CALCULATE`, selected branches and
blank-propagating operands. `cause` distinguishes `explicitBlank`, `branch`,
`blankOperand`, `zeroDenominator`, `blankDenominator`, `noRows` and
`missingMatch`. A skipped arm has **no** value. `evidence` points to the
denominator or to an extra `ISEMPTY` check in the same scalar frames as
a blank `SUM`, `AVERAGE`, `MIN` or `MAX`. `COUNTROWS` and complete iterator
inputs also identify empty tables. For `SUMX`, `AVERAGEX`, `MINX`, `MAXX`
and `MEDIANX` with two arguments, a nonempty, complete set of blank body
values gives `blankOperand`, not `noRows`. `MEDIANX` can return blank
even with a number among the blanks. That mixed case stays `degraded`:
the result proves neither an empty input nor an all-blank body.
For a blank one-argument `SELECTEDVALUE`, `evidence`
gives the checked count of visible values, including blank. Zero yields
`noValues`, one `blankOperand`, and more than one `multipleValues`.
Only a blank `RELATED` **key** with nonblank foreign
keys on every captured input and an unambiguous active many-to-one
relationship identifies a missing match. An alternate key between the same
tables leaves a gap because `USERELATIONSHIP` can change which key applies.
Nullable attributes alone do not prove a missing match.
Unsupported propagation, including opaque item transformations, leaves a gap.

### Reproduce the findings

[Offline tests](src/explain/finding/tests.rs) are invented fixtures. The
[CLI controls](tests/findings.py) require a live **synthetic** Desktop model.
Stage the copy below, open its `DispatchLab.pbip`, refresh if necessary,
then supply only that instance's port. Close without saving.

```powershell
cargo build --locked -p daxwright
$lab = Join-Path $env:TEMP "findings-$([guid]::NewGuid())"
uv run --no-project python crates\dax-debug\tests\findings.py $lab
uv run --no-project python crates\dax-debug\tests\findings.py $lab --port $port
```

On Desktop, `diverge` went from 9 to **13 of 13** original plants. It
found `2` versus `3` inside `MEDIANX`, the changed `SUM`/`SUMX` aggregate
boundary, `"East"` versus `"West"` across filter forms, and the edited
caller's reached `[Total Units] + 1` versus `[Total Units]`. **Four more**
matched: an else arm, reversed filter forms on SKU, a grouped `AVERAGEX`
body and a variable used as a divisor. Separate negative controls still
report gaps for `PRODUCTX`, a different input column, unequal predicate
domains, clipped inputs and an exhausted budget. **9 of 10**
blank causes were localized in that run; `SELECTEDVALUE` with multiple
values was uncertain. None missed. Separate controls cover cancelled roots, signed
zero, empty text, identity, skipped arms and budget cuts. These results
are for the synthetic fixture, not the service.

On a disposable service fixture with the eight synthetic Dispatch rows,
[`verify_filters`](tests/findings.py) matched the expected keys in **9 of 9**
explanations. Eight returned `ok`; the mixed `REMOVEFILTERS` case showed
East and 13 units but the separate modifier had no standalone rows. Under
West the two-column OR kept only West/Box (3 units). Inside `SUMX` over
depots, only the East iteration kept East; West and North each had an
empty child. All **8** `diverge` pairs returned `ok` (Boolean and table
filters, both calculations, both directions), as did `why_blank` on
the empty intersection (`noRows`).

For the walkthrough, compare `CALCULATE([Billed],Dispatch[Depot]="East")`
against the same measure with the predicate inside `KEEPFILTERS`, using
`--column 'Dispatch[Depot]'`. The former `probe-table` gap became
`keepFilters: added`: the second sample (blank depot) showed East versus
no keys. Changing the depot literal as well still left a gap. Separate
`SELECTEDVALUE` checks reported `multipleValues` at three visible depots
and `noValues` at zero. The Desktop staging script adds a blank depot,
so its unrestricted count is four.

## Calculation items

For `[Wrapped] = [Total Units] * 2`, a cell showing 18 under
`SELECTEDMEASURE() * 3` can now explain **18 → 6 → 3**: the applied item,
the original body, and the measure it called. Select the item for the
transformed value or a body step for the value before transformation.
`list` includes candidate items and prior-period paths without querying
the engine. Only the active items appear in `explain`. A constant branch,
name or format result has no body below it.

In `SUMMARIZECOLUMNS`, one extra companion observes selections at measure
calls in their caller's context, including a local `CALCULATE`. It counts
against both commands' budgets. Each replay checks the selection again and
checks a fresh seed against the item transformation. The group stays visible.
Replaying a child as a new measure could apply the item twice. Instead the
debugger expands **all** measure references in the scalar capture under
`CALCULATE`, rebinds it, freezes the child and reconstructs the application
and its caller. A matching root alone is insufficient: `a-a+5` can hide a
wrong `a`.

The [item rules](src/items.rs) cover:

- `CALCULATE(SELECTEDMEASURE(), dates)` with `DATESYTD`, `DATESQTD`,
  `DATESMTD`, `SAMEPERIODLASTYEAR` or `DATEADD` by −1 day, month, quarter
  or year on a qualified date/time key.
- `SELECTEDMEASURE()` plus, minus or times a numeric literal. Two such
  groups can stack; the higher precedence is outermost.
- `VAR p = CALCULATE(SELECTEDMEASURE(), prior) RETURN DIVIDE(SELECTEDMEASURE()-p,p)`
  with a prior `DATEADD` or `SAMEPERIODLASTYEAR`. The two sites have separate
  spans and paths, current first. A blank or zero prior gives no answer.
- `IF(ISSELECTEDMEASURE(...), literal, SELECTEDMEASURE())` or the same test
  with `SELECTEDMEASURENAME() = "name"`, plus direct name and format-string
  results for known model measures. Identity-dependent items don't use
  query definitions or edit previews. A dynamic format as a value needs a
  tested literal choice over `SELECTEDVALUE`.

### Where an item applies in an iterator

Compare `SUMX(VALUES(Dispatch[Sku]),[Wrapped]+1)` on the eight-row
DispatchLab with `Triple` selected. **As the body of a measure** the
result is 135: the item wraps the sum of 45 once. **Inline** the result
is 129: only `[Wrapped]` is tripled, on each SKU. With `Offset[Add]`
(precedence 5) under `Scenario[Triple]` (10), the results are 150 and
174. On Box, `[Wrapped]` goes from 20 to 25 to 75, not 65. The aggregate
inside `[Total Units]` still sees 10. The item does not apply again to
the nested reference.

- For a projected measure whose body is a two-argument `SUMX`, `MINX`,
  `MAXX`, `MEDIANX` or `AVERAGEX`,
  expand all model calls under `CALCULATE` before collecting row contexts,
  including those in variable initializers. Match the ordered expression
  tree back to the original occurrences. Apply arithmetic only to the
  rebuilt measure, never to the child, count or serialized rows. A single
  `REMOVEFILTERS` item such as `Overall` must instead change the domain
  of **both** row queries. This covers `VALUES` and `DISTINCT` of an
  ordinary column, optional `FILTER`, two levels, simple `IF`/`VAR`
  and filter-free `CALCULATE`.
- For an arithmetic item applied to a model measure **in** one iterator,
  `MAXX` over the input proposes a name per group. Each reached row must
  confirm it after context transition, the transformed seed, the expanded
  application and its reconstruction. A local `CALCULATE` can select the
  item. Different selections across rows cannot share one item path.
  A failed check is not a skipped `IF`.
- Both cases need the independent complete row comparison, even for one
  level. It rebinds the original spans and expands references separately.
  Increase `--row-limit` if necessary: these item steps refuse a clipped
  bag. `probe` normally needs all four requests.

On West, `Triple` around the same measure gives 24, but changing the
selection to `Plus` inside the iterator gives 54; explicitly selecting
`Triple` again gives 24, not 60. Do not strip the outer group or assume
every group write reactivates it. Group writes inside an already transformed
body, sideways recursion, unproven selection expressions, residual
references (including variables and filters), and non-arithmetic row
applications remain uncertified. Scalar callees must be closed aggregates,
arithmetic or simple column selections. The selection query covers up to 128
call/group pairs; larger paths retain ordinary guards. Expansion is bounded
to 256 body steps and 64 KiB of source per capture.

## Adding debugger support for a function

Start in [support.rs](src/support.rs), not the language catalog. For an
iterator, choose its argument path, table input, capture, independent proof
for input and body, nested check, grouped filter, blank and calculation-item
roles. Check each arity separately. Leave unverified roles off: being able
to replay rows does not establish why an aggregate is blank.

Add accepted and refused examples to the [iterator tests](src/tests/iteration.rs).
Keep the proof bound to the original expression, not the replay. Check the
rows against Desktop and include a damaged replay that keeps the same total.

## Limits

[Projection tracing](src/visual.rs) follows the selected result through
variables, `TOPN`, `CALCULATETABLE`, `KEEPFILTERS`, `FILTER`, padding and
renames. It adds native columns beside the expression in `SUMMARIZECOLUMNS`
(using `IGNORE`), `ROW`, `ADDCOLUMNS`, `SELECTCOLUMNS` or `SUMMARIZE`.
A single scalar constructor becomes a one-column `ROW` plus diagnostics.
For a direct multi-cell constructor the replay keeps the whole table,
checks the expression independently in a `ROW` and uses `CROSSJOIN` with
one diagnostic row, without introducing a row context for the expression.
No selection by source order, output position or approximate equality.
Multiple evaluations can share a table. Every original column, typed value,
blank, duplicate and row position must still match in every result.

Ordinary scalar arguments with unchanged context inherit their caller's
filters. Variable definitions keep their declaration context even when used
inside `CALCULATE`. The debugger follows eager uses through other variables.
Without an eager use, it checks each conditional use in its own context
(up to 16) and shows the initializer only if at least one ran. A missing
path is not a skipped path: if even one use is unaccounted for, the
initializer is refused. In iterators the separate row check follows direct
uses in `RETURN` through `IF` arms and `CALCULATE`, keeping skipped inputs
separate from reached blanks. A partly grouped filter in a conditional
use also limits the initializer probe. Unused definitions and demand through an
unproven row context still have no certified value.

The engine checks reachability for `&&`, `||`, `AND`, `OR`, `IF`, `IFERROR`,
`SWITCH` tests and results, `COALESCE`, `SELECTEDVALUE`, single-value
`CONTAINSROW` and literal `DIVIDE` fallbacks outside iterators. A blank
numerator skips the `DIVIDE` fallback even for a zero denominator. `IF.EAGER`
arguments and `LOOKUPVALUE` search and alternate values run in the caller.
A thrown error is not a scalar value. An unreached step is not a blank.

Period calculations such as `TOTALYTD` retain the call around argument zero;
explicit date-set bounds run in the caller. A filter modifier or date table
can supply context without being a selectable scalar or supported table.
Omitted arguments stay omitted; dynamic formats do not replace
native values. A returned expression depending on an unclassified function is
`degraded`. Dependency checks follow measures, variables, computed query
columns and user-defined functions. An argument whose context or reachability is unknown is refused
locally. Unknown tuple lineage still blocks row probes. A changed original
result invalidates even an otherwise stable sibling.

At each copied measure call the engine checks calculation group selection
in that context. An inactive group, `SELECTEDMEASURE()` or a direct
`CALCULATE(SELECTEDMEASURE(), REMOVEFILTERS(...))` over ordinary columns can
pass. Do not strip a group to bypass its transformation: on Desktop the
original body could still see the selection, but the stripped copy could not.

| Code | Meaning |
|---|---|
| `probe-partial-group` | A split filter or parent key could change the rows seen by the iterator. |
| `probe-iterator`, `probe-table` | Unsupported row context, table input, column shape or modifier. |
| `probe-row-limit`, `probe-row-count`, `probe-encoding` | No room for a sample, inconsistent count or a value cannot be decoded exactly. |
| `probe-row-proof`, `probe-budget` | The independent source path or full row comparison failed, or there is insufficient budget for both replays. |
| `probe-calculation-context` | The selection, item, chosen branch or complete capture cannot be established. |
| `probe-volatile` | The selected expression, a filter or its branch decision depends on a volatile call. |
| `probe-untested`, `probe-projection`, `probe-matrix` | No traceable expression, faithful frame or lossless ordered axis mapping. |
| `probe-constructor` | The expression cannot be identified or its type or value changed in the constructor. |
| `probe-metadata` | Required model or security metadata is unavailable. [Inapplicable features](../dax-live/README.md#what-is-read) do not count as missing. |
| `probe-missing`, `probe-ambiguous`, `probe-padded`, `probe-unreached` | No unique evaluated node in the requested cell. |
| `probe-changed`, `probe-truncated`, `probe-snapshot` | Incomplete or changed evidence; no prefix is an answer. |
| `probe-root`, `probe-sentinel`, `probe-recombination` | A copied root, constant measure or parent reconstructed with the child disagreed. |

The [offline corpus](src/tests.rs) is **kind: fixture**: invented DAX, model
metadata and typed results, not captured visual queries. `cargo test -p daxwright-debug`
needs no engine. For the opt-in Desktop check, open and refresh a disposable
DispatchLab copy (use level 1702 or set `compatibilityLevel` to 1606 in the
copy before opening), set `DAX_PORT` to that instance only and run:

```sh
cargo test --locked -p daxwright-debug --features live-tests desktop_ -- --ignored --test-threads=1
```

The independent live oracle wraps one occurrence in `EVALUATEANDLOG` in its
original parent, checks that the original result did not change and compares
only unambiguous logged cells. Missing logs are not successes. `desktop_explain`
also compares two calls to the same measure under different filters and a
fraction against a separate hand-written engine query.

The [everyday measure controls](src/tests/everyday.rs) use hand-written
engine queries, not logs. To include `calendar_steps`, add a calculated
`Period` table to the disposable copy with expression
`SELECTCOLUMNS(CALENDAR(DATE(2024,1,1),DATE(2025,12,31)), "Day", [Date])`,
refresh, and replace `desktop_` in the command with `everyday`.
On Desktop, 176 scalar values (19 blanks) and 84 predicate selections
(360 rows) matched, including filtered cells, empty selections and totals.
Another 33 scalar selections were correctly skipped, not counted as values.
No missing or ambiguous logs were counted. Removing guards or changing
context, constants or row domains exposed 215 differences in 237 damaged
comparisons; the other 22 coincided and provide no negative evidence.

On the eight-row fixture the first CLI comparison matched 16 hand-written and
80 seeded variations with unique logs. One blank had no log; three skipped
branches were refused. Removing the frame in 82 changed replays gave 38
contradictions, all detected by reconstruction. The gated test includes a
broken `CALCULATE` replay. These are fixture observations, not evidence for
service targets or arbitrary visual queries.

`desktop_projections` independently checked 194 cells across generated
expressions, filtered and renamed tables, a matrix, subtotals and blanks.
A separate Desktop run matched 180 unique `EVALUATEANDLOG` observations
from 216 selections; 36 missing or ambiguous logs earned no credit.
No contradictions. The existing swapped-label control still passes the
runtime checks but disagrees with independent engine values.

For `scenario_calculation_items`, add a `Scenario` calculation group to the
disposable model with `Choice` as its name column and precedence 10. Set
`discourageImplicitMeasures`. Define `Same = SELECTEDMEASURE()`,
`Overall = CALCULATE(SELECTEDMEASURE(), REMOVEFILTERS(Dispatch[Depot]))`,
`Triple = SELECTEDMEASURE()*3` and
`Special = IF(ISSELECTEDMEASURE([Total Units]),99,SELECTEDMEASURE())`.
Run the command above with `scenario_calculation_items` instead of `desktop_`.
It checks outer and nested calls, including the raw child under `Triple`.
`Special` cannot certify the identity of a query-defined measure; for a
direct call to `[Total Units]` the literal branch skips the body.

The [extended live controls](src/tests/items/live.rs) need these additions
to that disposable copy. Use `items` as the test filter:

- `Dispatch[Stamp] = DATE(2025,1,1+Dispatch[Units])` related many-to-one to
  the date/time key `Dates[Date]` of `CALENDAR(DATE(2024,1,1),DATE(2026,12,31))`.
  Mark `Dates` as a date table.
- `[Total Units]` format `#,0`; `[Wrapped] = [Total Units] * 2` with dynamic
  format `IF(SELECTEDVALUE(Dispatch[Depot])="East","0.00","0.000")`.
  Add `[Masked] = VAR a=[Total Units] RETURN IF(ISBLANK(a),BLANK(),a-a+5)`
  and `[Shift] = CALCULATE([Total Units],Scenario[Choice]="Plus")`.
- `Scenario` items `Plus` (+5), `YTD`, `MTD`, `QTD`, `LY` (same period last
  year), `Previous` (−1 day), `Delta` (growth above with −1 day), `Label`
  and `Pattern` (name and format), and `ByName` (return 77 for Wrapped,
  otherwise pass through). Add `Side = CALCULATE(SELECTEDMEASURE(),Scenario[Choice]="Triple")+1`
  and `Trap = IF(SELECTEDMEASURE() IN {1,7},SELECTEDMEASURE(),SELECTEDMEASURE()*3)`.
  Add group `Offset` with precedence 5, name column `Choice` and item
  `Add = SELECTEDMEASURE()+5`.

Desktop matched **451 typed comparisons** (117 blanks): 376 card checks,
72 grouped checks including subtotals and 3 checks of a body reading its
own group. Hand-written queries used the original objects, explicit dates
and literal controls. Four damaged replays failed as expected (selection,
period, seed and frozen child). No logs or service results counted.

`iterator_items` uses that same extended model. It compares the row steps
to native SKU groups without items, checks the two precedence levels and
the original measure calls, and refuses a mixed row selection. Under
`[Total Units]*0` the sum stays zero even if the replay triples the child
again or loses context transition. The independent rows caught both faults;
the guards also rejected a changed seed, selection and numeric type.
For an empty `AVERAGEX`, `Plus` returns integer 5 on the measure but
inlining `+5` returns double 5. Let the engine apply the item to the
closed measure and its reconstruction rather than coercing either result.

On synthetic Desktop Import data, `EVALUATEANDLOG` independently confirmed
45 iterator-child selections (101 rows) and 17 table selections (64 rows)
in cards. Another two child and two table selections matched in ranked
windows (four and five rows respectively). No contradictions; 107 other
card selections and two window selections lacked sufficient evidence.
The log rounds fractions, so exactness was checked separately: on a
25,000-row `fr-FR` fixture the first 1,000 displayed `MAXX` rows matched
native typed results by key, including doubles, currency and date/time.
These are not service checks. A partial-tuple subtotal lost a row even with
a matching companion count. Re-aggregation caught this example; it cannot
certify completeness. See the [split controls](#why-a-matching-maximum-is-not-enough).

### Desktop iterator controls

The [live checks](src/tests/iteration/live.rs) require a disposable
DispatchLab copy with these calculated tables. Use `DATATABLE` with integer
keys and quantities and string attributes. Relate `Flow[Shop]` to
`Outlet[Shop]` and `Flow[Item]` to `Ink[Item]` (many to one). Add measure
`Flow[Units] = SUM(Flow[Qty])` and refresh. Use `iterator_lab` instead of
`desktop_` in the live command above. The tests only issue queries.

```dax
Outlet = DATATABLE("Shop",INTEGER,"Area",STRING,{{1,"A"},{2,"A"},{3,"B"},{4,"B"}})
Ink = DATATABLE("Item",INTEGER,"Color",STRING,"Grade",STRING,
    {{1,"Blue","L"},{2,"Red","H"},{3,"Blue","H"},{4,"Red","L"},{5,"Gold","L"},{6,"Gold","H"}})
Flow = DATATABLE("Shop",INTEGER,"Item",INTEGER,"Qty",INTEGER,
    {{1,1,12},{1,2,9},{1,3,7},{1,4,5},{1,5,4},{2,1,6},{2,2,0},{2,3,6},{2,6,1},
     {3,1,3},{3,2,1},{3,4,8},{4,2,2},{4,6,6}})
Period = SELECTCOLUMNS(CALENDAR(DATE(2025,1,30),DATE(2025,2,3)),"Day",[Date])
```

On Desktop, hand-written queries matched 7 nested cards (26 parents,
118 children), 2 conditional cards (8 inputs), 12 tables checked both as
inputs and with a scalar (73 rows each way), 3 type controls (12 rows)
and 152 matrix cells (140 rows at 112 plain cells, 54 at 40 atomic cells).
That is **188 selections, 504 rows**. A separate nested measure check
preserved one skipped parent and matched 10 children. All eight damaged
replays were rejected, including a change to the shared child before
building the companion. No logs, ambiguous observations or service results
are included. The [offline regressions](src/tests/iteration.rs) are fixtures.

### Seeded Desktop comparison with native queries

Use a disposable DispatchLab with the `Scenario` group described above,
including `Plus = SELECTEDMEASURE()+5`. Add this disconnected calculated
table, refresh the copy and set `DAX_PORT` to its local engine only:

```dax
Sample = DATATABLE("Token",INTEGER,"Weight",INTEGER,
    {{BLANK(),1},{BLANK(),1},{0,2},{1,2},{2,BLANK()},{3,0}})
```

```powershell
$env:DAX_SEED = '4107'
$env:DAX_CASES = '480'
cargo test --locked -p daxwright-debug --features live-tests tests::random -- --ignored --nocapture --test-threads=1
```

The [generator](src/tests/random.rs) selects a unique occurrence using
`probe` and derives a separate native query for each trial. It never uses
the debugger's reconstruction as the oracle. Compare exact typed values
and whole unordered bags, including duplicate and skipped rows, parent
values and children keyed by parent. A blank isn't empty text; signed
zeros compare equal. A failed comparison prints the seed and zero-based
case; set `DAX_CASES` to that index plus one to replay through the failure.

The original generator, before adding `MINX` and `MEDIANX`, gave these
Desktop results before and after iterator item replay:

| Seed | Trials | Unique | Item refusals | Matches | Rows after | Scalar skips |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4107 | 480 | 455 | 62 to 0 | 348 to 410 | 1,810 | 45 |
| 17639 | 1,000 | 926 | 132 to 0 | 699 to 831 | 3,638 | 95 |

Seed 4107 previously refused 51 for context and 11 for row proof.
Neither run found a wrong typed value or incomplete bag. Independently
confirmed scalar skips are not values. Counts exclude repeats within
each seed, not across seeds.

Four damaged controls exposed a lost filter hidden by a zero multiplier,
a missing duplicate, a changed numeric type and a blank replaced by zero.
These are synthetic comparisons, not logged observations or service results.

### MINX and MEDIANX controls

The generator now includes both functions in nested, calculation-item,
matrix and conditional probes. A damaged `DISTINCT(Sample)` control loses
a duplicate but keeps the median at integer 1. Only the row comparison
detects the loss. Run the [focused comparisons](tests/iterators.py) on the
seeded model above and a separate eight-row copy **without** calculation
groups for split filters:

```powershell
python crates/dax-debug/tests/iterators.py $env:DAX_PORT
python crates/dax-debug/tests/iterators.py $plainPort --plain
```

On Desktop, the same 465 unique probes (seed 4107, 480 trials) and 32
focused commands gave:

| Support | `ok` | `degraded` | Refused | Wrong values |
| --- | ---: | ---: | ---: | ---: |
| Before | 399 | 9 | 89 | 0 |
| After | 454 | 1 | 42 | 0 |

All 42 remaining refusals were independently confirmed unreached scalars.
The mixed blank median was the only gap. Counts exclude oracle queries,
node listings and deliberately damaged controls.

### Composed queries against Desktop logs

Use an unmodified, disposable [DispatchLab](../../benchmarks/agent-eval/)
copy (eight rows), not the extended models above. Open and refresh it, set
`$port` to that instance only and close without saving afterwards. The
[trace reader](tests/trace/Program.cs) requires .NET 9 and permission to
create a temporary trace. From the repository root:

```powershell
cargo build --locked -p daxwright
dotnet build crates\dax-debug\tests\trace
uv run --no-project python crates\dax-debug\tests\logged.py $port --regressions
foreach ($seed in 4107,17639,82123,96377) {
    uv run --no-project python crates\dax-debug\tests\logged.py $port --seed $seed --cases 480
}
```

The [generator](tests/logged.py) composes scalar calls, local variables,
branches, transitions, table operators and iterators independently of the
visual. It keeps unsupported shapes in the sample. The grammar marks one
source span before discovery. The trace reader executes the original and a
copy with `EVALUATEANDLOG` around that occurrence and, for row steps, its
input tables and outer body. It checks all result sets, types, order and
values, and separates events by session and matching `QueryEnd`. Neither
the debugger nor the replay supplies the expected value.

One event can hold many contexts. Match by all grouping and iteration keys,
never by position. Compare complete multisets with duplicates, parent values
and children. A repeated key cannot establish per-iteration scalar values
from separate scalar and domain events.
The calibration saw `rowCount` 8 with only 2 rows under a limit of 2,
three contexts in one scalar event, a skipped arm without an event, an
optimization notice without data and `1/3` rounded to `0.3333`. Missing,
ambiguous, shortened or changed evidence earns no match. The grammar uses
small integers, text keys and blanks, not rounded numeric or date logs.

The second instrumented copy logs a **table**, not one scalar per key.
The generator binds cell keys before local filter changes and the full
parent tuple before transition. `GENERATE` pairs each materialized input with
one `ROW` containing the selected expression and its `IF` reachability.
The rewritten iterator consumes the logged values. `GENERATEALL` supplies
a marked context for an empty input; a filter removes the sentinel before
aggregation. Thus two identical inputs produce two records, a skipped
arm lacks a value and a reached blank has a value field. This uses neither
the debugger's generated DAX nor its codec. Each log form must preserve
the original results to count, and the two must agree when both are conclusive.
Neither condition proves that materializing an input was neutral. Exclude
the unsafe transitions below even when the keyed log looks complete.

#### Why a matching maximum is not enough

On Desktop 17.0.103.16, group `Ink[Color]` under
`TREATAS({("Blue","L"),("Red","H")},Ink[Color],Ink[Grade])`. At Blue,
`SUMX(VALUES(Ink[Color]),[Units])` returned **34**. Logging only `[Units]`
in the original iterator showed Blue 21 and Red 13. The transition on
Color can replace the grouped member while retaining Grade L. In contrast,
materializing the input with `ADDCOLUMNS` before aggregation returned 21;
`COUNTROWS` and `CONCATENATEX` also saw just Blue. This happened without
matrix indexing or rollups. With both keys grouped, Blue/L returned 21;
with neither grouped, both rows survived. Separate column filters changed
Blue's **own** value to 34. `KEEPFILTERS` or even adding zero to the body
changed the original total to 21. None is a faithful repair.

In the two-axis synthetic matrix, 18 of 26 split subtotals had complete
original child logs. All 18 lost one row in the materialized replay.
Four `MAXX` packets passed the ordinary checks: Blue at all outlets
(21 vs 13), area A (18 vs 5), shop 1 (12 vs 5), and Red at shop 1
(9 vs 7). The [damaged packets](src/tests/iteration.rs) fail against the
logged bags. The runtime cannot assume a second projection would catch
this shared loss, so it refuses the risky shape **before** replay.
Even a disjoint `VALUES(Ink[Item])` lost a row when the body removed
Color under the three pairs Blue/L, Red/H and Red/L.

`--regressions` reproduces the shared loss on DispatchLab: at East under
East/Kit and North/Bag, the original `MAXX` child logs East 6 and North 1.
The keyed rewrite logs only East 6, despite an unchanged visual. Require
refusal there, but compare detail and grand total against the logs. The
same suite checks duplicate facts with blank bodies and split parent
keys at all three grains. `ISINSCOPE` tags distinguish rolled-up keys from
single visible values. Under East/Kit, North/Bag, North/Kit and West/Box,
child-only logs check both `SUMMARIZE` over the pair and `VALUES` over Rate
without materializing either domain. Independent lists would also admit
East/Box and West/Bag. These controls are separate from the seed counts.

#### Seed comparisons

**Audit of the previous 496 keyed-only matches** (4107 and 17639):
215 row selections had no grouping keys, 193 grouped only Depot with no
split filter or split parent, 71 grouped both Depot and Sku, and 17 were
scalars with no tuple. None relied on materializing the unsafe transition.
The 19 returned scalar selections in tuple visuals had direct logs; no
iterator or table selection in those visuals was previously admitted.

**Current results**, 480 trials per seed, excluding repeats within a seed.
Credit the direct log first, then the keyed table log. A match requires
both `probe` and the selected `explain` step to agree with the log.

| Seed | Selections | Direct | Keyed only | Total matched | Refused before to after | Unverified | Wrong or incomplete |
|---|---:|---:|---:|---:|---:|---:|---:|
| 4107 | 479 | 162 | 264 | 426 | 75 to 53 | 0 | 0 |
| 17639 | 479 | 165 | 277 | 442 | 79 to 37 | 0 | 0 |
| 82123 | 479 | 171 | 261 | 432 | 76 to 47 | 0 | 0 |
| 96377 (fresh) | 479 | 168 | 261 | 429 | 83 to 50 | 0 | 0 |

On the original two seeds, **868 of 958** matched, up from 804.
Of the 89 tuple-filter controls, 33 matched, four were not reached and
52 still refused for partial grouping. Of the 32 split parent keys, 31
matched and one was not reached. The original 26 unreached steps and
seven ambiguous constructors remain refused. Of the 64 gains, 19 tuple
selections had direct logs; 14 tuple and 31 parent selections used keyed
logs only. No returned pattern needed a native-only comparison. This is a stress mix
on a synthetic model, not an estimate of how often report queries fail.

**Original direct-log baseline.** The following table compares seeds
**4107** and **17639** (four selections overlap across seeds) before and
after widening nested parents and `MINX`, **before** the keyed logs and
the further changes below. Unverified means the debugger returned a
value but the direct log could not establish it.

| Pattern | Selections | Refused before | Refused after | Matched after | Unverified after |
|---|---:|---:|---:|---:|---:|
| Derived one-column parent | 82 | 74 | 13 | 7 | 62 |
| Multi-column parent | 44 | 44 | 30 | 0 | 14 |
| `MINX` | 58 | 58 | 8 | 5 | 45 |
| Ordered matrix | 53 | 27 | 18 | 13 | 22 |
| Unsorted matrix | 57 | 57 | 57 | 0 | 0 |
| Three levels | 74 | 74 | 74 | 0 | 0 |
| Multi-cell constructor | 102 | 102 | 102 | 0 | 0 |
| Tuple-filter visual | 110 | 91 | 91 | 19 | 0 |
| Plain nested parent | 23 | 5 | 5 | 0 | 18 |
| Duplicate-prone input | 53 | 1 | 1 | 2 | 50 |
| Other row step | 100 | 13 | 13 | 22 | 65 |
| Table | 53 | 10 | 10 | 33 | 10 |
| Scalar | 149 | 7 | 7 | 129 | 13 |
| **Total** | **958** | **563** | **429** | **230** | **299** |

Before widening, 218 matched and 177 were unverified. Refusals fell from
58.8% to 44.8%, but only **12** additional selections had conclusive logs.
By code (`probe-` prefix omitted): `iterator` 272 to 83, `untested` 159
unchanged, `partial-group` 89 to 111, `row-proof` 28 to 57 and `unreached`
15 to 19. All 89 partially grouped iterator/table selections stayed refused.
The extra `partial-group` refusals are split outer keys previously rejected
as unsupported iterators.

Ranked and grouped subsets preserve a unique key, unlike an arbitrary fact
table. They let common top-N and per-group measures use the existing complete
row check. `MINX` uses the same two-argument replay as `MAXX`. Desktop can
optimize away the outer log even when child logs exist. Separately from the
random counts, **five** focused comparisons matched, including ranked
`SUMMARIZE`, a tied `TOPN(1,ALL(...))` returning two parent tuples, and a
filtered-context ranked subset. The random sample alone did not verify a
multi-column parent with the first log form.

**Resolving the 299 unverified selections.** By first failed check, 134
events lacked the exact context keys, 50 reused a key across scopes and
19 had duplicate inputs. Optimization notices accounted for 89 (53 input
tables, 24 outer tables, 12 both). Seven lacked a context entry: five
skipped arms and two reached blanks. None was a short table. The keyed
logs confirmed **all 299**, including all 14 returned multi-column parents
and 45 previously unverified `MINX` selections. No separately derived native
queries are counted. These results concern this synthetic model, not
arbitrary models or the service.

`--regressions` also checks `MEDIANX` separately from the seeded totals.
The trace logs the original result row (including a blank on empty input)
and an instrumented bag; ADOMD supplies the original scalar type. On the
eight rows, median units is integer 2. Median rate is double 8.5, not the
integer 9 from seven distinct rates. Replacing both occurrences of rate 8
with blanks gives double 7.5: dropping blanks would change the answer.

### Unsorted axes, third levels and constructors

The [focused comparison](tests/coverage.py) uses the same two seeds and
unmodified disposable DispatchLab as above. Build the trace reader, then:

```powershell
cargo build --release --locked -p daxwright
uv run --no-project python -B crates\dax-debug\tests\coverage.py $port --controls
```

We tried matrices first because Power BI generates indexed axes. Nested
iterators come next: a third level can be hidden behind a measure call.
Direct `EVALUATE` constructors are more characteristic of hand-written
queries than visuals. This is a priority judgment, not a frequency estimate.

* **Headers are not positions.** Desktop returned Kit, Box, Bag for the
  unsorted header result but assigned ascending indices to Bag, Box, Kit.
  Index zero in North was Bag (4 units), not Kit (1). Even equal cell
  values would not establish the mapping.
* **Totals are not rows.** The third level needs its own separators,
  count, reachability and complete records under each middle key.
  Replacing a nonwinning blank by zero or changing its key can preserve
  every maximum. [Damaged replays](src/tests/iteration.rs) also change
  indices, headers, siblings, parentage, skips and multiplicities, including
  rows beyond the display limit. All must fail.
* **Constructors are not source-ordered.** `{[Total Units],0}` returned
  0 before 21. A text sibling converted 21 to text, a fractional sibling
  made it double, and `{[Total Units],21}` produced two indistinguishable
  matches. These controls refuse rather than guess.

Numbers are **refused / direct log / other match**. Before, the other
matches were native-only. After, **every one of the 229** previously
native-only matches also matched the keyed log. None remained native-only,
unverified or wrong. The first three rows are the
entire three original pattern buckets, 233 selections. The rest cover the
additional affected cases: ordered matrices with three levels and row or
table selections inside generated outer `VAR` initializers. Each selection
counts once per seed. Before is `d1d089a`, without keyed logging.

| Pattern | 4107 before | 4107 after | 17639 before | 17639 after |
|---|---:|---:|---:|---:|
| Unsorted matrix | 29/0/0 | 4/5/20 | 28/0/0 | 0/9/19 |
| Three levels | 36/0/0 | 7/0/29 | 38/0/0 | 3/0/35 |
| Multi-cell constructor | 54/0/0 | 3/23/28 | 48/0/0 | 4/20/24 |
| Ordered matrix subset | 7/0/0 | 0/1/6 | 10/0/1 | 1/1/9 |
| Derived parent subset | 7/1/2 | 1/2/7 | 4/1/2 | 0/1/6 |
| Duplicate-prone subset | 1/0/2 | 1/0/2 | 0/0/4 | 0/0/4 |
| `MINX` subset | 5/1/3 | 1/3/5 | 1/0/4 | 0/0/5 |
| Multi-column parent subset | 5/0/2 | 1/2/4 | 10/0/0 | 6/1/3 |
| Plain nested subset | 3/0/1 | 1/0/3 | 2/0/1 | 0/0/3 |
| Other row subset | 6/7/7 | 0/8/12 | 6/3/3 | 0/8/4 |
| Table subset | 3/2/0 | 0/4/1 | 5/2/0 | 0/7/0 |
| **Focused total** | **156/11/17** | **19/48/117** | **152/6/15** | **14/47/112** |

Both `probe` and the selected `explain` step had to match. For all returned
values, native DAX derived from the generator's original marked source
projects each depth separately with `GENERATE` and `CALCULATETABLE`. A
single flattened result would lose empty parents. Compare typed fields,
body values, skips and duplicates keyed by the complete ancestor path.
The native query uses explicit cell filters **only** for this fixed grammar
without `ALLSELECTED`, shadow filters, relationships or rollups. It never
uses the debugger's query or packet. Credit a log first when the original
instrumentation is conclusive. Neither comparison found a wrong value or
missing row.

Of 357 focused selections, **308 refusals fell to 33**: 17 split parent
tuples, 9 unreached steps and 7 ambiguous constructors. Of 324 matches,
95 had direct logs. Keyed logs confirmed 64 third-level steps, 39 unsorted
matrices, 52 constructors and 74 other selections. These 229 overlap the
original unverified sample; do not add them to the 299 above. Separately,
all 89 partly grouped tuple-filter row/table controls (45 and 44) still
refused **before** the selected-grain and consumer checks above.
