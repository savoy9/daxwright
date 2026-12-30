# Power BI Import answers for dax-sql

`answers.jsonl.gz` contains **4,256 DAX requests and 18 controls**, recorded
from Power BI Service 17.0.108.17 on 2026-12-29 UTC. The five public suites
are `contoso` (2,070 published), `edges` (1,018), `features` (348), `limits`
(8) and `aac` (812). Compatibility is 1604 except for `features` (1701).
See [NOTICE](NOTICE) for both MIT notices. No SQL-front-end queries, other
suites, model binaries, or Microsoft client libraries are included.

The upstream [corpus](https://github.com/djouallah/dax-sql/tree/5a1a3d8e57f27f9770c0a54642ebe1e8609f4398/conformance)
has Direct Lake answers. We used its BIM definitions, roles and CSV data,
not its answers, to build the Import reference. Each entity partition became
an Import M partition. M reads the original field strings and nulls, then
converts them to the model's types. This lets Power BI perform load-time
conversions, including trimming. The two omitted `contoso/adv-info` results
are `adv-info-properties-catalog` and `adv-info-info-tables-under-rls-role`:
they can disclose a live catalog or identity. The recorder skips both.

## Replay without Power BI

From this directory, with Git, Node 22 and Python 3.11+ (standard library),
fetch the inputs once. The second checkout is the [tested Import compiler, v0.7.0](https://github.com/djouallah/dax-sql/commit/d1382d35253900de7eca7dfc08de519541aaf56a).
The commands below use a fresh scratch directory outside the repository.

```sh
work=$(mktemp -d)
git init -q "$work/corpus"
git -C "$work/corpus" fetch --depth=1 https://github.com/djouallah/dax-sql.git 5a1a3d8e57f27f9770c0a54642ebe1e8609f4398
git -C "$work/corpus" checkout -q --detach FETCH_HEAD
git -C "$work/corpus" fetch --depth=1 https://github.com/djouallah/dax-sql.git d1382d35253900de7eca7dfc08de519541aaf56a
git -C "$work/corpus" worktree add --detach "$work/compiler" FETCH_HEAD
npm install --prefix "$work/compiler" --no-save --package-lock=false --ignore-scripts @duckdb/node-api@2.0.1-r.2
```

The following steps are offline. Substitute another Import compiler checkout
to test a change, leaving the corpus pinned. No precomputed orphan flags are
passed: the generated SQL must check keys at execution.

```sh
node corpus.mjs "$work/corpus" "$work/local" run "$work/compiler"
python3 compare.py check "$work/local"
```

**The check exits 1 on any wrong or refused answer, including the catalog
difference below.** It also rejects missing, duplicate or stale replay
results. Each line of the archive holds the query ID and input hash, engine
version, date, compatibility level, SQL group, sample and ordering flags,
and either an error or all result sets. Column types apply to text-encoded
values; variant cells carry their own type. JSON `null` is blank, not `""`.
Dates, large integers, fixed-point decimals, NaN and infinities are not
converted to JSON numbers. An expected DAX error must be rejected, not
answered with an empty table. Error wording is not compared.

Results are positional, ordered for `ORDER BY` and otherwise compared with
duplicate counts. Numeric outputs are checked against the recorded Power BI
type. Integers and currency must agree exactly; doubles use the upstream
`1e-9 * max(1, |a|, |b|)` tolerance, without rounding away integer differences.
Dates are compared at 300 ticks/second. For independent diagnostics:

```sh
python3 compare.py check "$work/local" --exact  # also compare names, types and unrounded doubles
node contract.mjs "$work/corpus" "$work/local"  # upstream sameRows, not a typed check
python3 compare.py audit "$work/corpus"         # Import vs saved Direct Lake values
python3 -B -m unittest
```

## Replay with v0.7.0

Against the same recordings, both the typed comparison and `sameRows`
matched **4,255 of 4,256** requests and **18 of 18** key controls. The only
remaining difference is `adv-info-catalogs-this-model`, which filters on a
literal catalog name. The recording used a fresh name. No result was waived.

Compared with `9c94465`, ten wrong answers and four refusals now match:
seven metadata queries, three `TOPNSKIP` pages, one named-calendar
`DATESINPERIOD` and three expected invalid-date errors. No match became a
wrong answer or refusal. Five matches changed raw numeric types inside
`VARIANT` cells: `contoso/fuzz3` 0052 and 0111, and `features` queries
`adv-fe-fmt-formatted-by-fmt-ordinal-grouped`, `features-fmt-calc-items-summarize`
and `features-ols-calc-group-over-visible-measure`. In particular, currency
became `DOUBLE` rather than Power BI's `Decimal`. The values still compared
equal here, but larger amounts can lose precision. The local fixture runner
refuses DuckDB `VARIANT` columns.

## Original comparison

Compiling 4,258 requests in both modes yielded 2,636 with different SQL,
1,450 with identical SQL, 18 that compiled only in Import, and 154 Import
rejections. One identical-SQL result and one rejection were excluded above.
Replaying the same corpus with upstream `9c94465`, both comparisons (typed
casts and `sameRows`) matched **4,241 of 4,256** requests and **18 of 18**
controls. There were 11 wrong answers and four refusals. Matches
include 208 expected corpus errors and three intentional control errors.

| Published group | Match | Wrong | Refused |
| --- | ---: | ---: | ---: |
| Different SQL | 2,636 | 0 | 0 |
| Identical SQL | 1,441 | 8 | 0 |
| Import only | 15 | 3 | 0 |
| Import rejected | 149 | 0 | 4 |
| Key controls | 18 | 0 | 0 |

The earlier Import patch failed 93 different-SQL queries: 40 projected a
text key into a blank subtotal and 53 missed a blank propagated up the
Store, Country, Region chain. Replaying with each fix separately isolated
the two counts. On the first replay, 2,329 of 2,636 agreed on exact cell
values or error state; 307 more agreed within tolerance, ignoring output
labels and raw type differences. A clean repeat gave 2,330 and 306: the
last digits of floating-point aggregates can vary between runs.

The 15 differences at `9c94465` all pass against the original compiler and
its Direct Lake answers. None are waived:

| Count | Cause |
| ---: | --- |
| 3 | `COLUMNSTATISTICS` omits physical Import columns. |
| 3 | `INFO.PARTITIONS` (two) and `INFO.VIEW.TABLES` still describe Direct Lake. |
| 1 | `adv-info-catalogs-this-model` filters on a literal catalog name. The recorder uses a fresh name, so Power BI returns no rows. This is a deployment artifact. |
| 1 | `adv-fe-cal-datesinperiod-gregorian-months`: the forward start (2024-12-01) is absent from the tagged day column. [This is undefined](https://learn.microsoft.com/en-us/dax/datesinperiod-function-dax#remarks). Import returned 84 dates through 2025-03-30, Direct Lake and local SQL returned none. |
| 3 | `adv-fe-data-old-dates-classic-ti` and its two filtered variants return values instead of Power BI's invalid-date error. |
| 3 | `TOPNSKIP` is refused even though Import returns rows. |
| 1 | `adv-info-storage-direct-lake-has-rows` is refused instead of returning three false flags for absent storage objects. |

Of the different-SQL group, 1,780 matched the saved Direct Lake values,
278 more were within numeric tolerance, and 578 still differed (392 row
counts, 178 cell differences, eight error transitions). Identical SQL was
not a guarantee either. Within each model and query family, sort by SHA-256
of `20261229:<id>` and take the first 10%, rounded up. Of 182 sampled,
176 agreed exactly, five differed within tolerance and one Direct Lake
export rounded `9007199254740993` down by one. We therefore recorded the
whole group: 1,403 exact, 34 within tolerance, four rounded integer exports
and the eight differences above. No Direct Lake answer was substituted.

Across all 4,256, **609** differ beyond tolerance (395 row counts, 187
cell differences and 27 errors that became rows). The sample is already
included. Four old integer exports and the literal catalog name are not
evidence of a storage-mode change. In the changed-SQL group, 391 of the
392 row-count differences have fewer rows in Import, consistent with fewer
generated blank rows. Results also show trimmed trailing spaces and a
32,766 rather than 32,764 character limit. The 27 error transitions cover
15 old-date reads, eight long-text queries, three `TOPNSKIP` queries and
one storage metadata query.

## Re-record in a disposable service workspace

Use the same two checkouts, .NET 8, `az login`, XMLA write access and
`EVAL_WORKSPACE` set to the intended workspace XMLA URL. Keep all scratch
files private. The recorder creates, fully refreshes and deletes one owned
model per input file using the [fixture helper](../../helper). It never
replaces an existing model. The three additional files are clean, unmatched
and restored key snapshots. The offline runner reuses compiled plans across
the insert and delete. Probes cover active and inactive relationships, RLS,
a calculated column, a table calculated from that column, typed values and
an intentional error.

```sh
node corpus.mjs "$work/corpus" "$work/record" prepare "$work/compiler"
dotnet run --project record -c Release -- "$work/record/"*.prepare.json
python3 compare.py pack "$work/record" --answers "$work/new.jsonl.gz"
python3 compare.py check "$work/local" --answers "$work/new.jsonl.gz"
```

Re-run the recorder with the same files to resume from flushed query IDs
and hashes. Use a new directory for a fresh recording. After an interrupted
cleanup use `daxwright cleanup --fixture <cleanup-key>` with the key printed
by the recorder. Inspect errors, provenance and identifiers in the new
archive before replacing the reference; never regenerate it from local SQL.
