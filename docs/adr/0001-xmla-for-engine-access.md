# XMLA for engine access, REST only for finding models

Everything that touches a model goes over XMLA. The Power BI REST API is used only to find workspaces and models. Query speed was about equal in our tests, but XMLA also gives metadata, traces, cancellation and access to local Desktop.

## Consequences

- Engine commands need a Premium, Fabric or Embedded capacity, or local Desktop. Plain Pro workspaces are out of scope for them. `check` still works, because it reads TMDL files.
- Finding the XMLA address of a workspace takes service calls that we did not find in Microsoft's protocol specification. They stay in one module of the driver, covered by a scheduled live test.
