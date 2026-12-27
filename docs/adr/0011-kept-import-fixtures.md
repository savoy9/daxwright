# Keep scaled fixtures as source-free Import models

Small [temporary fixtures](0010-disconnected-fixture-models.md) test answers, but calculated tables skip parts of ingestion. For repeated measurements, generate Power Query from a closed recipe instead of accepting source expressions or staging CSV files. Row-index arithmetic reproduced the same counts, sum and sample on two ten-million-row refreshes without a gateway.

Separate freshness from ownership. A model annotation lets another machine compare the recipe without a local cache. Only the creating account's separate kept-model ledger plus the service identity and owner marker authorize removal, including during a rebuild. Temporary cleanup never opens that ledger.

The recipe key stays stable but the catalog name changes on rebuild. Reusing a name immediately after confirmed deletion sometimes routed XMLA to the previous ID. Callers must take the new name from the deployment.
