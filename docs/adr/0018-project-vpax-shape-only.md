# Project a VPAX into a recipe, not a renamed model

A renamed definition can still disclose literals, annotations and sources. Build a new [kept Import fixture](0011-kept-import-fixtures.md) using only ordinal names, scalar types, counts and relationship structure. Never copy expressions, even for measures; profile a separately written query instead.

Use the exported key columns rather than adding a high-cardinality `RowId`. Generate their domains in Power Query and verify row, distinct and unmatched key counts in the engine. Missing facts stop deployment. Use consecutive days for date keys unless a range, including unmatched keys, would exceed year 9999. Then use seconds across the whole linked group so joins still agree.

VPAX doesn't give us the distribution. Default streams missed the skew in our [comparison](../roadmap.md#what-carried-over-to-a-shape-recipe). Editing the recipe nearly reproduced selectivity when we knew how the source was generated. Even then, matching counts don't guarantee the same compression, storage queries or rewrite ranking.
