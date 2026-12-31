# Project a VPAX into a recipe, not a renamed model

A renamed definition can still disclose literals, annotations and sources. Build a new [kept Import fixture](0011-kept-import-fixtures.md) using only ordinal names, scalar types, counts and relationship structure. Never copy expressions, even for measures; profile a separately written query instead.

Use the exported key columns rather than adding a high-cardinality `RowId`. Generate their domains in Power Query and verify row, distinct and unmatched key counts in the engine. Missing facts stop deployment; even complete counts say nothing about distribution, compression or which rewrite wins.
