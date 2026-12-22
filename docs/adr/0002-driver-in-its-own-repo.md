# The XMLA driver lives in its own repo

The Rust XMLA driver is `xmla-rs`, separate from daxwright. It returns typed rows, metadata rowsets and trace events and gives them no meaning, which keeps it useful to other Rust projects and keeps protocol changes away from DAX logic. A crate in this workspace would have been simpler to change, but would have let the two concerns mix.

## Consequences

- Daxwright pins release tags of `xmla-rs`. A change that spans both lands there first, gets a tag, and then the pin moves. Local work uses a Cargo path override.
- Daxwright reaches the engine through its own small interface, so recorded responses or a .NET helper can stand in for the driver.
