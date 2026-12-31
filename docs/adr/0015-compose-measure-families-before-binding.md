# Compose measure families before binding

Expand a measure family recipe into ordinary measures in the owned model, not into files or a list of allowed missing names. This gives every reader the same definitions and dependencies, including callers written by hand, without having to run a generator before each check.

Select only source measures, then bind all variants together. A generated expression belongs to its recipe and base measure: a diagnostic can point there, but an edit to expanded DAX is not an edit to the template. A deployed model remains authoritative unless the caller explicitly requests an edit preview.
