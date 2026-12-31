# Share variants, not base selections

Install library variants in `daxwright.templates.json` beside the [lock](0014-lock-private-function-libraries.md), separate from the model's [recipe](0015-compose-measure-families-before-binding.md). A package can update a template without rewriting local selections, and offline diagnostics can point to the installed variant. The lock owns templates by name, just like functions.

Use the template name as the family identity. This rules out two libraries supplying the same name but lets a model move an equivalent local recipe to a library without changing [lineage](0016-stage-generated-measures-outside-source.md). Supply model-specific columns as table and column names, not DAX fragments.
