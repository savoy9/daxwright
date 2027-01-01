# Port DashCraft's TMDL syntax layer instead of depending on it

`daxwright-tmdl` starts from the lexer, syntax tree, expression and error code of [DashCraft](https://github.com/Jxck-S/dashcraft)'s `pbi-tmdl` crate at commit `3f1c2d4`, used under its MIT license. We own the copy and do not track upstream. In our comparison it read all 37 independent public models that TOM accepts exactly as TOM did, and it was the only reusable parser that could place an expression at its exact bytes.

## Considered options

- **Depend on `pbi-tmdl`.** It is unpublished, about two months old, brings its own model crate, and drops a whole file on some syntax errors. Error recovery has to be part of the tree, so we would have forked it anyway.
- **BIcraft's `tmdl` crate** (MIT or Apache-2.0) is equally correct but records only line numbers.
- **TOM itself** is a proprietary .NET library that stops at the first error and gives no column. We use it as the test oracle.
- **Write a parser from scratch.** That repeats work the port gives us.

We left out DashCraft's diagnostics, which flag files TOM accepts, and its canonical writer, whose output TOM often refused to load.
