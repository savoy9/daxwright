# Stage generated measures outside the source definition

Keep the [recipe](0015-compose-measure-families-before-binding.md) authoritative.
Write a separate, complete TMDL folder without the recipe, using partial
table and perspective declarations in one extra file. This duplicates the
source bytes but neither the source reader nor the deployment reader has to
filter or reconcile two versions of a measure. A stage is a snapshot: compare
it to a fresh expansion before deploying, not when reading a model offline.

Own the entire stage. Record file fingerprints beside its `definition/` so
regeneration can distinguish obsolete output from local edits, even when a
base or a whole source file disappears. Never use manifest paths as write
targets. A fresh stage needs no history to reproduce the same measures.
For PBIP, include the deployment files beside `definition/` in that same
ownership boundary. Preserve the Fabric logical ID: the stage represents
the same item, not a second item to sync alongside the source.

[Lineage tags](https://learn.microsoft.com/en-us/analysis-services/tom/lineage-tags-for-power-bi-semantic-models)
identify objects across renames, must be unique in scope and need not be
GUIDs. Derive each tag from the family, the base's lineage tag (otherwise
its name) and the variant key, not the rendered name, expression, position
or file path. Changing a key denotes a new measure. A base without a tag
cannot keep its identity across a rename.
