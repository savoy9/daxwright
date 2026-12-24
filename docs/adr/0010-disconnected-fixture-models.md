# Run small fixtures on a disconnected model

Use TOM in an optional helper to rewrite the complete TMDL definition, not the binding projection. Constant calculated tables work without credentials, a gateway or a Desktop refresh, at the cost of not reproducing ingestion or compression. Use them for correctness, never for performance.

This narrows [0004](0004-reuse-only-permissive-code.md): restore Microsoft's library separately for the helper, never copy or vendor it. It also narrows [0001](0001-xmla-for-engine-access.md): use XMLA create and calculate, but delete the verified fixture by immutable workspace and model IDs through Power BI REST. A catalog name is not a deletion authority.
