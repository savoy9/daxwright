# Daxwright

Daxwright is a collection of DAX authoring tools for agentic development in Power BI. These are the terms its commands, code and documents share.

## Models and engines

**Model**:
A Power BI semantic model: its tables, columns, measures, relationships, calculation groups and functions.
_Avoid_: Dataset, cube, database

**Saved schema**:
The names, types and relationships visible to one reader at the time of capture, without model expressions or data.
_Avoid_: Snapshot, model definition

**Engine**:
The Power BI process that evaluates DAX against a model, in the service or in local Desktop. It is the only source of values.
_Avoid_: Server, backend, evaluator

**Service**:
Power BI in the cloud, as opposed to a local Desktop engine.

**TMDL**:
Tabular Model Definition Language, the text format that stores a model as a folder of files.

**Function library**:
A versioned set of DAX functions shared across models. A package is one release of a library, including its helper functions.

**TOM**:
Microsoft's Tabular Object Model library. Its reading of a TMDL file decides what the file means.

**Oracle**:
An independent implementation whose answers a test treats as the truth, such as TOM for TMDL or a local engine's logged values for the debugger.
_Avoid_: Reference, baseline

## Contexts

**Filter context**:
The filters in force where an expression is evaluated.

**Row context**:
The current row an iterator or calculated column is on.

**Cell**:
One projected value, identified by the original query, result set, column and row. A list of filters is not a cell, because rebuilding one from filters can change its value.
_Avoid_: Data point, coordinate

**Binding**:
Resolving each name in an expression to a model object, variable, function or query column.
_Avoid_: Resolution, linking

## Checking and testing

**Check**:
Deciding whether DAX is valid against a model, without running it.
_Avoid_: Lint, validate

**Lint**:
Flagging valid DAX or model relationships that may be unintended, slow or against a team's conventions.
_Avoid_: Check

**Diagnostic**:
One reported problem, with a stable code, a source span and a message.

**False error**:
A diagnostic that calls valid input wrong. It blocks a release.
_Avoid_: False positive

**Missed error**:
Invalid input reported as valid. It is recorded as a known gap.
_Avoid_: False negative

**Snapshot**:
Recorded engine values for a set of measures and contexts, compared again after a change.

**Fixture**:
One complete set of synthetic input rows for testing a model's answers, independent of its real sources.

**Fixture semantics**:
The Import or Direct Lake rules used to interpret fixture rows, independent of how the source model stores its data.

**Fixture model**:
A disconnected model Daxwright owns and fills with synthetic rows. A temporary fixture model belongs to one test run; a kept fixture model stays available for repeated queries until explicitly removed.

**Recipe**:
The definition, seed and row generation rules for a kept fixture model.

**Equivalence**:
Two measures agreeing across a stated set of filter contexts. It is evidence, not proof, so a result reads "no difference found in N contexts".
_Avoid_: Equality, "the same"

**Outcome**:
The result every command reports: `ok`, `degraded` or `refused`.

**Degraded**:
A usable result reached by a stated fallback.

**Refusal**:
Declining to answer, with a reason, because analysis or a replay check cannot establish a faithful answer.
_Avoid_: Failure, error, unsupported

**Budget**:
The limits on queries, rows and time that an engine command runs within.

## Debugging and profiling

**Capture**:
A collection of query occurrences, with timings when recorded. Repeating the same query adds another occurrence.

**Exact ID**:
A fingerprint of normalized DAX text that keeps literal spellings. Matching IDs identify the same logical text, not the same results.

**Shape ID**:
A fingerprint of the same structure that also ignores ordinary literal values within each literal category. Output labels and sort directions still matter.

**Subexpression**:
A part of a measure or inline expression that has its own value.

**Probe**:
A generated query that returns the value of one subexpression in one cell alongside the original expression.
_Avoid_: Trace, watch, evaluation

**Explanation**:
The values or refusals at each step of a measure or inline expression in one cell.

**Divergence**:
The first subexpression whose value differs between two measures.

**Trace**:
A stream of events the engine emits about the queries it runs. It feeds the profiler and is unrelated to probes.

**Scan**:
One request from the formula engine to the storage engine.

**Replay query**:
The exact DAX that produced a reported value, returned with it.
