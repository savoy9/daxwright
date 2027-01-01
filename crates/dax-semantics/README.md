# DAX semantics

## Binding

`bind_model(&model)` visits the model's DAX expressions, including calculated
partitions (not M), calculation items, format strings, KPI expressions, role
filters and function bodies. It parses one body at a time. Check the loader's
diagnostics first: a partial model can be missing declarations.

For reverse references use `impact::ReferenceIndex::new(&model)`. Add
standalone query texts with `add_query`, then call `dependents` for one
or more objects without rebinding. `impact::select` resolves an exact
selector and `impact::changes` compares two loaded models. Traverse each
version separately; see the [impact command](../../docs/commands.md#trace-change-impact)
for evidence kinds and coverage limits.

```rust
for body in dax_semantics::bind_model(&model) {
    if let Some(measure) = &body.measure {
        for dependency in body.bindings.measures() {
            // One direct edge per occurrence, in model spelling.
            // Reverse these edges to find dependents of an edit.
            println!("{measure:?} uses {dependency:?}");
        }
    }
    for d in &body.bindings.diagnostics {
        let location = body.expression.file_span(d.span.clone());
        println!("{location:?}: {}", d.message);
    }
}
```

Use `bind_expression(&model, text)` for standalone DAX, `bind_query(&model,
text)` for a whole query, or `bind(&model, text, kind, table)` for an edit
in the same `SourceKind` and home table as a model body. The result owns the
`daxparse-core` tree. Walk `bindings.syntax.references(text)` with the **same text**
and call `bindings.target(reference.node)`. A qualified name, its member
and its qualifier are individually addressable. Local targets point into
that tree, not another parse. A `DEFINE` measure overrides the model measure
in the query, not in the separately bound model bodies. Query targets carry
declaration IDs and are not model edges. Query tables can't reuse names of
model tables or query variables. Query column names must be unique within
their table, query measure names across the query. A query column also
conflicts with a model measure on its table or a query measure on the same
`DEFINE TABLE`. A collision is an error even without a reference to the
declaration.

`external::compose` installs [deploy-time names](../../docs/commands.md#declare-deploy-time-names)
before expanding recipes. `Target::External` isn't a model object.
`bindings.external` records each use with its original span; never infer
columns or expressions from a matching name.

An unqualified `LOOKUPVALUE` search column binds to the result column's
table, even if the current row has a column of the same name. This applies
to each search pair, not to the search values or the optional alternate
result. Those expressions keep their surrounding scope.

`Target::Calendar` carries the owning table and calendar name. A calendar
can be a date set, a calendar argument or a metadata reference (`NAMEOF`,
`TABLEOF`), not an ordinary table. Variables and tables keep precedence.
Binding a name does not establish that its calendar has the required tags.

`WITH VISUAL SHAPE` binds `GROUP`, `TOTAL` and axis ordering to the input
of the preceding `DEFINE TABLE`, even when more definitions follow the
shape. Visual calculations use that table's columns, not unrelated model
measures. `DENSIFY` adds a query column to that table's output, so a filter
or sort on the result can refer to it. Binding is not a check of when a
generated column can be evaluated. Axis names are available in visual
calculations and function bodies, not throughout a query that happens to
define a visual table. The engine accepts both axes even in a one-axis
shape. The checker follows `DEFINE VAR` references and value arguments
from active expressions, including unused query measures. Omitted modes
act like `VAL` except on reference types. A read of an `EXPR` parameter
activates its argument or, if omitted, its default. Query functions can
forward reads to other query functions; across model trees the binder
recognizes direct reads but can miss further forwarding. Signature
inference stops at cycles and at 32 nested functions.

In `'Table'[Column].[Name]`, only `'Table'[Column]` is a reference. It
must bind to a column. `daxwright-model` does not retain column variations, so
the binder neither checks `[Name]` nor treats it as a measure dependency.
We have not evaluated this syntax on a model with a configured date
variation. The checker assumes neither a result type nor that the base
column is being read as a scalar.

Binding diagnostics have half-open UTF-8 byte ranges. `unknown-table`,
`unknown-member` (column or measure), `unknown-name` (bare name),
`ambiguous-name`, `duplicate-variable`, `duplicate-table`, `duplicate-column`,
`duplicate-measure` and `unavailable-axis` are errors. `unknown-function`
is a warning at binding time. [Checking](#checking) also considers whether
the model's function list is complete.
A suggestion is a spelling, not a safe automatic edit. Syntax diagnostics
remain on `bindings.syntax.diagnostics()`.

Row scopes follow model and `DEFINE` function results through the same
table expressions as inline DAX. A model walk caches inferred results per
definition. Unnamed projections preserve model column targets; a model
function's extensions bind to `Target::QueryColumn` at the call, not a
node in the separately parsed definition. The binder does not substitute
arguments. A name left unresolved by an open function result gets an
`unchecked-column` warning, not a missing-name error.

`Target::Unresolved` means insufficient evidence, not necessarily a diagnostic.
For example `INFO.VIEW.COLUMNS()` has no known output schema here. In
`ADDCOLUMNS` over that input, named additions are known but other names
can still come from the input. Unknown iteration, external parameters,
some optional/repeated arguments, and deep or cyclic table definitions
can also leave names unresolved. Do not assume the dependency list is
complete in the presence of unresolved names or syntax recovery. Binding
does not check types, argument counts, row-context legality or cycles.

### Binding evidence

[Synthetic queries](tests/binding.dax) record local Power BI Desktop results
on the [DispatchLab model](../../benchmarks/agent-eval/). Run each line separately
on a clean copy. They distinguish nearest-row columns from measures, column
arguments in a measure's home table, case, variable shadowing, `DEFINE`
visibility and alias scope. Matching uses Unicode lowercase, not a full
emulation of engine collations.

The [public test](tests/public.rs) binds the recovered model from **all 48**
[pinned folders](../../fixtures/README.md), including the four TOM rejects.
It checks every diagnostic against the inventory, not just the total:

- `bi-edge` and `bi-tom` test whitespace and fences with bare `x`, `a`,
  `lead`, `trail` or `both`, not declared variables or tables (17 errors).
  `bi-tom-props` uses three undeclared property markers as KPI expressions.
- `fuam-core` uses `workspace_monitoring_reports` in `COUNTROWS` and as a
  qualifier in `Workspace Monitoring URL` but never declares that table.
  The test verifies its absence in a clean load. Desktop rejected equivalent
  missing-table and bare-name controls on the synthetic model.
- `pbir-store` uses `KMeansClustering`, outside this catalog (warning only).

Of 87,217 references, 1,295 are unresolved. Inferring function results
resolved 149 more references across `pql-directquery` and `pql-testing`.

## Checking

`check(&load, Input::Model)` checks model bodies and direct measure cycles.
`Input::Query(text)` also checks cycles between `DEFINE` measures, separately
from model definitions. `Input::Expression(text)` checks a standalone expression.
All three return the same `dax_contract::CommandResult` without I/O.
Parser codes pass through; recovered bodies do not produce binding errors,
type errors or dependency edges. `check` uses `daxparse-editor` to explain syntax
errors and group only diagnostics linked by parser recovery. Two missing
closers at the same byte remain separate. A [verified insertion](../../docs/commands.md#check-dax)
sets `fix.replacement` and moves the span to the insertion point in the
original source. A spelling suggestion is not a safe `fix`.

Explanation and correction can reparse a prefix or the whole body. To keep
that work linear in source size, only the first 32 raw diagnostics per body
get editor assistance. If more remain, `truncated` is true and the rest
keep their original codes, messages and spans without grouping or fixes.

In a query `DEFINE` section, [daxparse-core v0.6.2](https://github.com/savoy9/DaxParse-RS/releases/tag/v0.6.2)
reports invalid declaration names at the target:

- `DAXP1207`: `MEASURE` and `COLUMN` require `Table[Name]` or `'Table'[Name]`.
- `DAXP1208`: `TABLE` accepts `Name` or `'Name'`, not `[Name]`.
- `DAXP1209`: `FUNCTION` requires an identifier or dotted name, not `'Name'` or `[Name]`.

The checker also reports these semantic errors:

- `unknown-function` is an error for a dotted name outside the catalog's
  built-in families when the model can list functions. `Coverage::Strict`
  also rejects bare unknowns and unknowns within those families.
- `argument-count` checks model and query functions using the bound
  declaration's lambda, not a comma count. On Power BI, `(a = 1, b) => a+b`
  accepted `(,2)` but rejected `(2)`; `(a,b = 2) => a+b` accepted both
  `(1)` and `(1,)`. The last required position sets the minimum; an empty
  slot needs a default there. An unreadable signature gets a warning, not
  a guessed count. For built-ins the check covers catalog bounds and complete
  `ROW` and `ADDCOLUMNS` pairs, not every optional, skipped or repeating slot.
- `argument-type` covers clear first-argument shape mismatches in selected
  column aggregations and table functions. It also rejects axis pairs and
  sort directions such as `DESC BLANKS LAST` in scalar or column slots
  when no skippable parameter can shift the argument. It does not predict
  scalar conversions.
- `evaluate-table` catches a measure returned directly by `EVALUATE`.
- `invalid-relation` checks directly projected results, including `ROW`,
  `ADDCOLUMNS` inputs and added columns, `COUNTROWS` and relations used
  by a model or query function (constants, arguments and omitted defaults).
  On Power BI, `ROWNUMBER` and `RANK` rejected constructors,
  `ROW`, `DATATABLE` and `GENERATESERIES` for having only generated
  columns (0xc13a0236). A `VAR` preserves that property; a `DEFINE TABLE`
  does not. `WINDOW`, `INDEX` and `OFFSET` rejected constructors, `ROW`
  and `DATATABLE` even as query tables because rows might repeat
  (0xc13a0221). `INDEX` and absolute `WINDOW` accepted `DISTINCT({1,2})`
  and `GENERATESERIES(1,2)` where `OFFSET` did not. The checker skips
  `MATCHBY`, `PARTITIONBY`, conditional results and unknown inputs.
  An unused `VAL` argument can hide a rank error even though it cannot
  hide a visual requirement.
- `measure-filter` catches a measure used directly in a Boolean filter of
  `CALCULATE` or `CALCULATETABLE`, including inside `KEEPFILTERS`. A measure
  in the row predicate of `FILTER` is valid.
- `no-row-context` covers a bound model column used as a value or an
  `EARLIER`/`EARLIEST` call in a definitely rowless context. A possible row
  suppresses this check; it does not prove there are enough outer rows.
- `circular-measure` points at a reference closing a cycle. Metadata references
  such as `NAMEOF([X])` do not evaluate `[X]`. Unresolved references, user
  functions and indirect dependencies can hide cycles.

The parser accepts column variations and `VAR` as an operand. `RETURN` takes the full
expression: Desktop returns 15 for `3 * VAR x = 4 RETURN x + 1`. Syntax
errors near these constructs are no longer downgraded to warnings. Parser
limits on nesting, element count and token length still produce warnings.

### Desktop comparison

[80 independent queries](tests/check.dax) were run on a clean local
[DispatchLab](../../benchmarks/agent-eval/) in Power BI Desktop. `ok` means
accepted (28, zero false errors); all others were rejected (52). The code
names the expected checker diagnostic, not an engine code. **49 caught, three
missed** (`gap`): a column inside `CALCULATE`
under `SUMX` after context transition, a nonnumeric string in arithmetic,
and `COUNTROWS()` without a home table.

The four queries with `VAR` after `+`, `&&`, `^` or `=`
previously reported `degraded` and skipped semantic checks. They now
parse and bind without diagnostics.

To refresh from the repo root, open a disposable copy as described in the
benchmark, set `$port` to that instance's local port and run in PowerShell:

```powershell
$cases = Get-Content crates/dax-semantics/tests/check.dax | Where-Object { $_ -notmatch '^--' }
Push-Location benchmarks/agent-eval
try {
    dotnet build engine
    $engine = '.\engine\bin\Debug\net9.0\Desktop.exe'
    & $engine $port --check
    if ($LASTEXITCODE) { throw 'Not clean DispatchLab' }
    foreach ($case in $cases) {
        $code, $query = $case -split ' ', 2
        $result = $query | & $engine $port
        if ($LASTEXITCODE -or (($result -notmatch 'engine_rejected') -ne ($code -eq 'ok'))) { throw $case }
    }
} finally { Pop-Location }
```

### Public folders

The [CLI test](../dax-cli/tests/check.rs) fixes the diagnostic inventory for
all 48 [pinned folders](../../fixtures/README.md): **13 errors and one
warning**, down from 13 errors and two warnings. The same 42 folders have
no errors. The four TOM rejects stop before binding (eight load errors):

| Folder | Explanation |
|---|---|
| `bi-edge` | A tab inside a column name. |
| `bi-tom` | `stringIndexingBehavior` requires compatibility level 1707. |
| `query-capacity` | Two unindented M template placeholders: each leaves an empty `source =` and one unreadable line. |
| `smv-contoso` | Unquoted multiword database and column names. |

Of the 44 clean loads, only `bi-tom-props` (three KPI markers) and
`fuam-core` (two absent table references) have errors, explained in
[binding evidence](#binding-evidence). `pbir-revenue` lost its `DAXP1006`
warning because `'Fact'[EstimatedCloseDate].[Date]` now parses and the
base column binds. The remaining warning is `KMeansClustering` in
`pbir-store`, still outside the function catalog.

### Replay the public dax-sql queries

From the repository root, use Node.js 22 and a fresh directory **outside**
this repository. The suite contains material with separate licenses. Fetch
it on demand; do not commit queries, models or results. The first command
block is a one-time checkout (PowerShell):

```powershell
$suite = Join-Path $env:TEMP 'dax-sql-5a1a3d8'
git init -q $suite
git -C $suite config core.autocrlf false
git -C $suite sparse-checkout set conformance
git -C $suite fetch --depth=1 --filter=blob:none https://github.com/djouallah/dax-sql.git 5a1a3d8e57f27f9770c0a54642ebe1e8609f4398
git -C $suite checkout --detach FETCH_HEAD
```

```powershell
node tools/check-dax-sql.mjs $suite | cargo run --locked -q -p daxwright --example check_dax_sql
node tools/check-dax-sql.mjs $suite | cargo run --locked -q -p daxwright --example check_dax_sql -- --lint
node tools/check-dax-sql.mjs $suite | cargo run --locked -q -p daxwright --example check_dax_sql -- --format
```

The [adapter](../../tools/check-dax-sql.mjs) uses the pinned suite's own
loader, checks query hashes and skips SQL. It projects tables, columns,
measures and complete calendar column groups into TMDL. The
[example](../dax-cli/examples/check_dax_sql.rs) prints one JSON line per
query with diagnostics, including the suite ID and Power BI's `accepted`
flag. The second command reports default lint findings instead of validity
diagnostics. The third also formats each accepted query, reparses it,
requires an identical second pass and compares the full `check` result
before and after. Compare these lines, not just the counts, across revisions.

All **7,585 accepted** queries pass `check` without warnings. DaxParse-RS
v0.5.0 and the binder cleared the [last 16 false refusals](https://github.com/savoy9/DaxParse-RS/issues/61):
six definitions after a visual shape, four `VAR.P`/`VAR.S` calls, three
digit-leading function name segments, two two-axis arguments and one
`BLANKS LAST` after a direction.

Of **312 rejected** queries, `check` refuses 13, warns on one and reports
nothing on 298. Only seven changed since DaxParse-RS v0.4.0: Power BI reports
division by zero at run time, not a syntax error. `check` does not evaluate values.

The checker still misses 17 errors previously masked by false missing-name
errors: ten missing time categories, one multi-column date argument, one
cross-calendar filter, one role-specific visibility error, three `RANK`
reset conflicts and one non-unique `EXPAND` input.
The replay does not enforce role permissions or evaluate filter contexts.

Default `lint` findings are separate from `check`. The upgrade adds findings
on 14 previously unparsed queries: `iferror` on 11 and `unused-variable`
on three. No existing findings changed.

## Function catalog

`dax_semantics::lookup("SumX")` returns a `Function` by ASCII case-insensitive
name, or `None`. `functions()` lists all the built-ins. Catalog lookup itself
does not consult a model.

`arguments` are **formal slots**, not indices into a particular call. Repeated
slots next to each other with the same `repeat_group` form a unit: for
`ADDCOLUMNS`, slot 1 is each new name and slot 2 is each expression.
`iteration()` distinguishes expressions evaluated for each input row (`Rows`),
each group (`Groups`) and ordering over a partitioned relation (`Window`).
`None` means no argument evaluated per input row, not that the engine does
no scanning. A clause such as `ORDERBY` borrows its rows from its parent.
`filter_effect()` describes this call, not its children. For example `FILTER`
returns fewer rows without applying a filter to its caller; `CALCULATE`
changes the context for its first argument. `volatility()` is intrinsic:
`SUMX` being stable does not make `SUMX(t, RAND())` stable. Check
`implicit_context()` separately for a required current, related or outer
row, a selected measure or the session. Stability assumes fixed inputs and
context, including the referenced measure and session language.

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

Two additional built-ins returned no Discover rows. The generator keeps
their observed signatures separate. On a temporary service model with
two years and twelve months, `HASH()` and `GROUPCROSSAPPLY()` each
reported a minimum of one argument. `HASH` accepted one through four
scalars and a 65-argument control, rejected a multi-column table and
returned a scalar. `GROUPCROSSAPPLY` accepted repeated grouping columns,
filter tables and name/expression pairs:

```dax
EVALUATE GROUPCROSSAPPLY(Days[Yr], Days[Mo], Days, "a", 1, "b", 2)
EVALUATE GROUPCROSSAPPLY(Days[Yr], VALUES(Days[Yr]), VALUES(Days[Mo]), "a", 1, "b", 2)
EVALUATE GROUPCROSSAPPLY("a", 1, "b", 2)
EVALUATE { COUNTROWS(GROUPCROSSAPPLY(Days)) }
```

The first returned 24 rows and four columns. A trailing name without
an expression was rejected. These observations establish roles and
return shapes, not iteration, volatility or filter behavior.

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

### Desktop controls

[Paired queries](tests/desktop.dax) and [numeric observations](tests/desktop.txt)
on Desktop 17.0.103.16 distinguish cases the signatures alone cannot settle.
The controls can falsify a classification, not prove determinism or validate
every overload. They cover ordinary model DAX, not visual calculations.

| Context | What changed in the controls |
|---|---|
| [Grouping](https://learn.microsoft.com/dax/summarize-function-dax) and [group filters](https://learn.microsoft.com/dax/summarizecolumns-function-dax) | Both summaries counted eight rows across groups, versus 24 without transition. Only `SUMMARIZE` supplied a grouping row to a nested `EARLIER`. `IGNORE` changed blank suppression, not the value's filters. `ADDMISSINGITEMS` restored two missing keys. |
| [Selection](https://learn.microsoft.com/dax/allselected-function-dax) and [lineage](https://learn.microsoft.com/dax/treatas-function-dax) | Largest group 3, outer selection 5, all 8. `NONVISUAL` restricted the keys but left 8 in the visual total. `TREATAS` returned a table; applying two tuples kept 3 rows versus 4 for independent filters. |
| [Related row](https://learn.microsoft.com/dax/related-function-dax), [lookup](https://learn.microsoft.com/dax/lookupvalue-function-dax) and [outer rows](https://learn.microsoft.com/dax/earlier-function-dax) | Related charges totaled 49, not the filtered 40. Lookup fallback saw eight rows each time, not a transitioned row. For nested charges 2, 5, 11, `EARLIER` read 5 and level 2 read 2. [EARLIEST](https://learn.microsoft.com/dax/earliest-function-dax) read the outer scalar 2, despite the reference's column return description. |
| [Time intelligence](https://learn.microsoft.com/dax/time-intelligence-functions-dax) | Inside a single May 4 row, `DATESYTD` on the date column yielded 125 days; `VALUES` as input yielded 365. `DATESBETWEEN` and `DATESINPERIOD` evaluated explicit bounds in the caller. Totals and balances evaluated argument 0 under period filters. The opening month balance read April 30, not May 1. No tagged calendar was tested. |
| [INDEX](https://learn.microsoft.com/dax/index-function-dax), [OFFSET](https://learn.microsoft.com/dax/offset-function-dax), [WINDOW](https://learn.microsoft.com/dax/window-function-dax) | Reversing order changed the previous row from 2 to 7 and prefix sum from 6 to 11. Dropping partitions changed the sum of first rows from 12 to 7. With no explicit relation the first selected charge was 5, not 2. A nonunique match key failed. Ordering, partitioning, matching and outer values must survive a replay. |
| [Selected measure](https://learn.microsoft.com/dax/selectedmeasure-function-dax) and [language](https://learn.microsoft.com/dax/userculture-function-dax) | A calculation item doubled 21; switching measures changed identity, name and format tests. Changing only the connection language reversed the two locale flags. Neither is safe to ignore during comparison. |

**Do not infer row counts from a rewritten query.** Projecting the bare
two-key `ROLLUP` returned 10 rows. `COUNTROWS` of that same expression
returned 3; with an aggregate extension it returned 10. This is an observed
shape sensitivity, not a general cardinality rule.

The remaining controls cover [table operations](https://learn.microsoft.com/dax/table-manipulation-functions-dax),
[hierarchy paths](https://learn.microsoft.com/dax/parent-and-child-functions-dax),
[CONTAINS](https://learn.microsoft.com/dax/contains-function-dax),
[ISONORAFTER](https://learn.microsoft.com/dax/isonorafter-function-dax),
[NAMEOF](https://learn.microsoft.com/dax/nameof-function-dax) and
[ERROR](https://learn.microsoft.com/dax/error-function-dax).

### Coverage and gaps

**345 of 475** built-ins have reviewed behavior, up from 263. The
[Desktop debugger controls](../dax-debug/src/tests/everyday.rs) cover nine
additional scalar type predicates, `NETWORKDAYS`, `ISAFTER` and `CONTAINSROW`.
No argument of these calls introduces a new row or filter context. That does
not establish reachability: on Desktop `CONTAINSROW` skipped an error on
empty input and in the second position of a tuple after a first-column miss.
`Function::argument` resolves repeated `SWITCH` and `LOOKUPVALUE` pairs
before the optional fallback.

In the 48
public folders, calls with unknown iteration, filter effect or volatility
fell from **3,163 to 640 of 32,435** (9.75% to 1.97%). These are occurrences
in all 7,034 recovered bodies, not evaluation frequencies. `USERCULTURE`
(699), `SELECTEDMEASURE` (320), `LOOKUPVALUE` (178) and `DATEADD` (176)
were the most frequent newly covered calls.

Of the 130 unknowns, 73 are `INFO.*`. The public calls still unknown are:

- `EXTERNALMEASURE` (357): the remote definition and execution context
  are outside the local evidence.
- `INFO.*` (272) and `COLUMNSTATISTICS` (3): metadata and storage state.
- `CALENDARAUTO`, `GROUPBY`, `CURRENTGROUP` and `USERPRINCIPALNAME` (two
  each): model-wide date discovery, a different grouping scope and identity.

Other gaps include tagged-week calculations, `FIRSTNONBLANK` and its
variants, `RANK`/`ROWNUMBER`, visual axes, sampling, `ROLLUPISSUBTOTAL`,
`SUBSTITUTEWITHINDEX`, logging and serialization. They lack paired controls.
For the exact list, filter `functions()` on `Iteration::Unknown` (the three
behavior fields currently have the same coverage). To rank public calls
after [fetching the folders](../../fixtures/README.md#public-models), run
`cargo test --release --locked -p daxwright-semantics --test public -- --ignored --nocapture`.

## Regenerate

Offline, from the repository root (Python 3.10+, standard library only):

```sh
python tools/function-catalog/generate.py
cargo test --locked -p daxwright-semantics
```

To replay `desktop.dax`, extend only a **disposable** copy of
[DispatchLab](../../benchmarks/agent-eval/). Keep its rows and measures,
set `[Total Units]`'s format to `0.000` and leave `[Billed]` unformatted.

1. Add `Tariff = DATATABLE("Sku", STRING, "Charge", INTEGER, {{"Kit",2},{"Box",5},{"Bag",11}})`.
   Relate `Dispatch[Sku]` many-to-one to `Tariff[Sku]`, active, single direction.
2. Add `Days = CALENDAR(DATE(2023,1,1),DATE(2025,12,31))`. Mark it as a
   date table on `Days[Date]`; leave it disconnected.
3. Add a calculation group `Adjustment` with column `Adjustment`, precedence
   5, and four items: `Twice = SELECTEDMEASURE()*2`,
   `Named = IF(ISSELECTEDMEASURE([Total Units]),1,0)`,
   `Identity = LEN(SELECTEDMEASURENAME())` and
   `Pattern = LEN(SELECTEDMEASUREFORMATSTRING())`.
4. Run each non-comment line separately using ADOMD.NET with `Locale Identifier=1033`
   on that instance only. Repeat the first with `1036` (second observation
   line). `projectedRows` counts the directly returned rows. The four
   commented queries at the end must be rejected. Compare before updating
   observations. Do not replace the benchmark or the service capture.

To update the engine facts, use an approved isolated model and a separate
checkout of [xmla-rs](https://github.com/savoy9/xmla-rs) at
`bf47c159120e0072ba22b3c2b2ab1983b8188a34`. This capture predates the driver
release used by `daxwright-live`. In PowerShell 7, set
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
