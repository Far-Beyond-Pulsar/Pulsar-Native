# helio_component

The shared rendering-side engine pieces that no single object kind owns.

- Owns: the generic asset seams (which component an asset becomes, who loads an asset kind, what a changed file reloads), cameras, movability and its motion gate, skinning helpers, and sublevel displays.
- Entry points: modules `asset_component`, `motion_gate`, `skinning`, `static_move_watch`.
- Textures are `helio_textures`; its modules are re-exported here while users move over.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: any object kind's component, since every kind lives in its own plugin (its crate docs say none lives here); also plugins, tools or host crates.
- See: [`docs/public/docs/engine-dev/memory/memory.md`](../../../docs/public/docs/engine-dev/memory/memory.md), [`docs/public/docs/engine-dev/foundations/crates.md`](../../../docs/public/docs/engine-dev/foundations/crates.md).
