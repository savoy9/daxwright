# Lock private function libraries beside the model

Use DAX Lib's `manifest.daxlib` and `lib/functions.tmdl` layout, but record private installs in a model-side lock file. Annotations alone can't tell us a function was deleted or retain its original fingerprint, source commit and license. Keep supplied annotations intact rather than claiming a private release came from DAX Lib.

Install whole packages, including helpers. Resolve exact private dependencies from the same source tree, not a registry or a URL named by the package. This costs some duplication but makes one Git commit sufficient to recover the inputs and keeps an untrusted manifest from choosing a network destination. Public package resolution can follow separately.

Keep `daxwright.lock.json` in Git at the semantic model root, beside `definition/`. Fabric accepts extra JSON files under `definition/` but omits them when exporting the definition, so refreshing it could silently discard ownership and edit history. For standalone TMDL folders not named `definition`, keep the lock inside the supplied folder so sibling models never share it. Package annotations can flag an incomplete inventory, but cannot reconstruct a lost lock.

## Public releases

Use the [documented publishing tree](https://docs.daxlib.org/contribute/) in `daxlib/daxlib`, not the site's undocumented HTTP endpoints. Read the whole dependency graph at one Git commit. Git checks object integrity; a supplied commit must come from a trusted preview or lock because GitHub can serve fork commits too. The published `dependencies` array pins IDs and versions even though the 1.0.0 manifest schema omits it. Private manifests use a separate `daxlibDependencies` map so a missing bundled library never triggers a public lookup. Only the caller can opt into fetching.

The [service license](https://docs.daxlib.org/terms/license) is not evidence of a package's license. Keep its own license file, manifest license or README License section, otherwise `unknown`. Lock a SHA-256 of the manifest, function file and license (each prefixed by its eight-byte big-endian byte length) separately from the installed declarations: deployed lineage tags belong to the model, not the release.
