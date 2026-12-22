# Keep engine signatures separate from reviewed DAX behavior

Generate the offline catalog from the engine's `MDSCHEMA_FUNCTIONS` names and parameter roles, not a list scraped from a reference site. Discover also lists MDX, leaves DAX return types blank and cannot tell us, for example, which argument of `SUMX` runs in row context. Use Microsoft's DAX reference and [literal-table observations](../../crates/dax-semantics/tests/contexts.dax) for those facts, keeping the [sources and regeneration steps](../../crates/dax-semantics/README.md) with the crate.

An unknown fact is neither a negative answer nor a default. A checker must not reject a call on that basis, and a debugger that needs the fact must [refuse](0005-refuse-rather-than-guess.md). In particular, recognizing a function's name does not establish that it is stable or preserves context.
