# Live binding model

`Target::Desktop(port).load()` and `Target::Service { workspace, model }.load()`
open and close one session. `dax_live::load(&mut connection)` borrows an
existing `xmla_rs::Connection`. It reads metadata only. The convenience
connections use a 30-second engine timeout per request, no retries and, on
the service, Azure CLI tokens kept in memory. On session loss discard the
connection and reload from the beginning. Never combine two sessions' IDs.

## What is read

The [projection](src/rows.rs) selects fields from 19 typed TMSCHEMA readers
in `xmla-rs` v0.1.0. `TMSCHEMA_DATA_COVERAGE_DEFINITIONS` has no typed reader:
Discover reads ID, PartitionID and Expression only when referenced. Object IDs
join the rowsets, not names or row positions. Numeric enum decoding shares
the TOM values used by `dax-model`. Levels and calculation items use ordinals.
Item ordinals may have gaps; unspecified ordinals (-1) retain their relative
row order. Blank optional KPI bodies and permission filters mean no expression.

The boundary is the [binding model](../dax-model/src/lib.rs), not a backup:

- Hidden and private tables, hidden columns, hierarchies, functions, roles,
  filters and metadata permissions are included. Roles are not membership or
  evidence of the current user's rights. Membership and data sources are
  never requested.
- Calendars have names, not column groups or time units. Perspectives,
  translations, culture objects, refresh policies, annotations, variations,
  aggregation/grouping metadata and shared M expressions have no corresponding
  binding objects. The model culture itself is included.
- Partitions retain DAX or M bodies and coverage, not SQL, entity connection
  information or refresh ranges. KPI target, status and trend expressions
  are included, not graphics. There are no file locations.

Missing required values, broken links, unknown enum values, permissions errors
and other failed reads refuse the load. A versioned rowset explicitly reported
unavailable by the engine is listed in `LiveModel.unavailable` (for example,
calendars below 1701 and functions below 1702); references into it still fail.
The CLI reports this even if another diagnostic already refused the check.
Use an identity with full metadata access: XMLA cannot distinguish an object
silently hidden from that identity from one that does not exist. Build-only
access is not verified. Separate requests are not a transaction; compare a
stable model.

## Equality test

The [test](src/tests.rs) compares the existing [TOM facts](../dax-model/tests/tom/facts.rs)
without digesting text. It reports differing objects and fields, not their
values. It compares the binding model, not every engine property. Normalizations:

1. Source paths, offsets and indentation maps are file-only. Compare expression
   text, converting CRLF to LF as the TMDL reader does. No DAX reformatting,
   case folding or whitespace trimming.
2. Match named objects by exact spelling, including their parent. XMLA has no
   TMDL `ref` order. Hierarchy levels and calculation items **remain ordered**.
3. Drop only type 3 internal row-number columns and type 7 calculation-group
   partitions. They are engine machinery; the group itself lives on the table.
4. Resolve null/zero optional IDs as absent. Resolve explicit column names and
   types before inferred ones; Automatic and Unknown have no concrete type.
   Only for a measure or calculated column with a body and **no TMDL type**,
   exclude the engine-inferred result type. Explicit types must match.
5. The TOM facts encode absent and empty optional text alike because TOM can
   omit empty strings, and encode default flags and enum values by absence
   on both sides. Non-default settings, permissions and relationship endpoints
   still compare. A missing required expression fails before comparison.

**Fixture (offline):** `cargo test --locked -p dax-live` replays
`tests/rows.json`, projected from a disposable, synthetic DispatchLab Desktop
model at level 1702. It includes populated function, calendar, hierarchy,
relationship, role, KPI, detail rows, dynamic format and calculation group rows.
Only fields used for assembly are recorded, not connection details, timestamps,
lineage or data. `tests/fixture` overlays the benchmark's database and Dispatch
table. To reproduce, copy the three `DispatchLab*` entries from
`benchmarks/agent-eval` outside git, overlay the contents of `tests/fixture`
on the copy's `DispatchLab.SemanticModel/definition`, then open that PBIP
in a new Desktop instance. Set `DAX_RECORD_PORT` to **that instance only**
and `DAX_RECORD_PATH` to a new absolute file outside git. Run:

```sh
cargo test --locked -p dax-live --features live-tests record_desktop -- --ignored
```

The recorder also checks the calendar column group and reference readers,
and requires a match before writing. Review the file before replacing the
recording. Never record a real model.

**Live (opt-in):** set `DAX_TMDL` to the matching definition folder and
either `DAX_PORT` for Desktop or `DAX_WORKSPACE` (full XMLA URL) and `DAX_MODEL`
for an approved dev model. Keep real definitions and failure output private.

```sh
cargo test --locked -p dax-live --features live-tests compare_engine -- --ignored --nocapture
```

CI does not enable `live-tests`, even when running ignored public-model tests.
