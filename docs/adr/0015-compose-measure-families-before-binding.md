# Compose measure families before binding

Expand a measure family recipe into ordinary measures in the owned model, not into files or a list of allowed missing names. This gives every reader the same definitions and dependencies, including callers written by hand, without having to run a generator before each check.

Select only source measures, then bind all variants together. A generated expression belongs to its recipe and base measure: a diagnostic can point there, but an edit to expanded DAX is not an edit to the template. A deployed model remains authoritative unless the caller explicitly requests an edit preview.

Keep the recipe beside a [PBIP `definition` folder](https://learn.microsoft.com/en-us/power-bi/developer/projects/projects-dataset), not in it. TOM preserved unknown files on an in-place save but did not reproduce them in a fresh folder. Fabric accepted both JSON sidecars on create and update but returned neither in the [semantic model definition](https://learn.microsoft.com/en-us/rest/api/fabric/articles/item-management/definitions/semantic-model-definition). Git, not a model export, preserves this source. A standalone TMDL folder with another name is its own root so adjacent models don't share recipes.
