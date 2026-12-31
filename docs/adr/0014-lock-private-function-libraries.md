# Lock private function libraries beside the model

Use DAX Lib's `manifest.daxlib` and `lib/functions.tmdl` layout, but record private installs in a model-side lock file. Annotations alone can't tell us a function was deleted or retain its original fingerprint, source commit and license. Keep supplied annotations intact rather than claiming a private release came from DAX Lib.

Install whole packages, including helpers. Resolve exact private dependencies from the same source tree, not a registry or a URL named by the package. This costs some duplication but makes one Git commit sufficient to recover the inputs and keeps an untrusted manifest from choosing a network destination. Public package resolution can follow separately.

Keep `daxwright.lock.json` in Git at the semantic model root, beside `definition/`. Fabric accepts extra JSON files under `definition/` but omits them when exporting the definition, so refreshing it could silently discard ownership and edit history. For standalone TMDL folders not named `definition`, keep the lock inside the supplied folder so sibling models never share it. Package annotations can flag an incomplete inventory, but cannot reconstruct a lost lock.
