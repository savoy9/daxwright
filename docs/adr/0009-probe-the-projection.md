# Probe the projected expression, not a query template

Follow the selected column to its evaluation site, add native companion columns there and carry them through renames. Keep inline expressions inline: in `ADDCOLUMNS`, moving `SUM(Dispatch[Units])` into a measure would turn the fixture's total of 21 into the current depot's total.

This narrows [ADR 0005](0005-refuse-rather-than-guess.md). Require an established evaluation context for each step, not a match for every sibling or result. Compare **all** original results and check reachability, the root, sentinel and reconstruction. These checks cannot detect swapped sibling labels, so test projection and context rules against independent engine values. An unclassified function with a checked value is `degraded`; an untraceable context, known counterexample or failed check still gives no value.
