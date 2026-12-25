# scene_inventory

The scene-data closure ledger and architecture checks, run as tests.

- Owns: the ledger (`ledger.toml`, one row per component class, GPU schema, buffer key, render pass crate and lifecycle call site) and the code that recomputes its facts from the linked registries and the source tree.
- Entry points: `cargo test -p scene_inventory`.
- Layer: host. A host may depend on any layer (`architecture/layers.toml`).
- Must not depend on: nothing is forbidden here: this is a host that links every crate registering scene components.
- See: [`.agents/SCENE_DATA.md`](../../../.agents/SCENE_DATA.md).
