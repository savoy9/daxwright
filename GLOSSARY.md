# Daxwright

Daxwright helps coding agents change DAX in a Power BI semantic model and show that the change is right. These are the terms its commands, code and documents share.

## Models and engines

**Model**:
A Power BI semantic model: its tables, columns, measures, relationships, calculation groups and functions.
_Avoid_: Dataset, cube, database

**Engine**:
The Power BI process that evaluates DAX against a model, in the service or in local Desktop. It is the only source of values.
_Avoid_: Server, backend, evaluator

**Service**:
Power BI in the cloud, as opposed to a local Desktop engine.

**TMDL**:
Tabular Model Definition Language, the text format that stores a model as a folder of files.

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
One measure value in a query's result, identified by the original query and a row in that result. A list of filters is not a cell, because rebuilding one from filters can change its value.
_Avoid_: Data point, coordinate

**Binding**:
Resolving each name in an expression to a model object, variable, function or query column.
_Avoid_: Resolution, linking

## Checking and testing

**Check**:
Deciding whether DAX is valid against a model, without running it.
_Avoid_: Lint, validate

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

**Equivalence**:
Two measures agreeing across a stated set of filter contexts. It is evidence, not proof, so a result reads "no difference found in N contexts".
_Avoid_: Equality, "the same"

**Outcome**:
The result every command reports: `ok`, `degraded` or `refused`.

**Degraded**:
A usable result reached by a stated fallback.

**Refusal**:
Declining to answer, with a reason, because a faithful answer can't be guaranteed. The decision comes from analysis, before anything is sent to the engine.
_Avoid_: Failure, error, unsupported

**Budget**:
The limits on queries, rows and time that an engine command runs within.

## Debugging and profiling

**Subexpression**:
A part of a measure that has its own value.

**Probe**:
A generated query that returns the value of one subexpression in one cell. It keeps the original query and changes only the measure.
_Avoid_: Trace, watch, evaluation

**Explanation**:
The values at every step of one measure in one cell.

**Divergence**:
The first subexpression whose value differs between two measures.

**Trace**:
A stream of events the engine emits about the queries it runs. It feeds the profiler and is unrelated to probes.

**Scan**:
One request from the formula engine to the storage engine.

**Replay query**:
The exact DAX that produced a reported value, returned with it.
