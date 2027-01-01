# Keep one owned model for binding, with optional source positions

`daxwright-model` stores the names, types, relationships and expressions that DAX can refer to, not a copy of TOM or the folder layout. Tables own their members, including hidden ones. Relationships use pairs of names in the spelling of the target declarations, not file paths or engine IDs. The live loader can build the same types without a file or a syntax tree.

The TMDL loader combines partial declarations before it checks references. A `ref` orders objects; it does not require the object to exist. Conflicting properties get a diagnostic and keep the first value. A broken reference leaves the endpoint absent, not a guessed target. Callers get the usable part of the model alongside diagnostics and must check for errors before treating it as complete.

An object can point at its declaration, but a DAX diagnostic needs more: indentation and line endings can change at every line, and a partial declaration can put the expression in another file. Each expression therefore keeps its own optional mapping to file bytes. Expressions from metadata need only their text.
