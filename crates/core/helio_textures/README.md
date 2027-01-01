# helio_textures

The engine's textures: decoding, cooking, texture assets and their residency, groups and streaming tiles.

- Owns: texture assets, cooking and residency, texture groups and their settings, streaming tiles, demand and reports.
- Entry points: modules `texture_assets`, `cooked_texture`, `texture_groups`, `texture_tiles`, `texture_detail`, `image_files`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: any object kind's component. `helio_component` must not depend on it, or a texture change rebuilds everything that wants only the basic types.
- See: [`docs/public/docs/engine-dev/memory/memory.md`](../../../docs/public/docs/engine-dev/memory/memory.md), [`docs/public/docs/engine-dev/foundations/crates.md`](../../../docs/public/docs/engine-dev/foundations/crates.md).
