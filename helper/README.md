# Hosted fixture recovery

See [fixture setup and commands](../crates/dax-test/README.md) for building
and running the helper. Run `dotnet run --project helper/tests -c Release`
from the repository root for the offline checks. They use synthetic records
and do not need a workspace or sign-in.

An explicit XMLA rejection of a create clears its unbound local intent.
A timeout, lost reply or empty discovery result does **not** establish that
creation failed. If cleanup cannot verify the outcome, the helper reports
both the original failure and recovery instructions. Keep the private
ledger. Use `daxwright cleanup --fixture <run-id>` for temporary models
and `daxwright fixture remove <key> --workspace <url>` for kept models
from the creating account. Never delete by name.

Kept deployments hold a local per-workspace, per-key `.lock` file across
removal and replacement. Leave it in place: the open handle, not the file's
existence, indicates an active operation. After interruption before ID
capture, `--rebuild` can recover the exact recorded generation only after
checking the service and XMLA IDs, workspace, name, key and owner marker.

The lock does not coordinate separate machines. Serialize deployments of
the same key across runners. The helper checks the service listing before
and after publishing the recipe fingerprint, but cannot detect a competing
generation the service has not yet made visible. On a conflict it refuses
success and retains ownership records instead of picking a model to delete.
Use `fixture list` to investigate, then have each creating account explicitly
remove its unwanted generation.
