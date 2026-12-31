# helio_textures

The engine's textures: decoding, cooking, texture assets and their residency, groups and streaming tiles.

- Owns: texture assets, cooking and residency, texture groups and their settings, streaming tiles, demand and reports.
- Entry points: modules `texture_assets`, `cooked_texture`, `texture_groups`, `texture_tiles`, `texture_detail`, `image_files`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: `helio_component`, which re-exports it under the old paths until users have moved over; any object kind's component.
- See: [`docs/public/docs/engine-dev/memory/memory.md`](../../../docs/public/docs/engine-dev/memory/memory.md), [`docs/public/docs/engine-dev/foundations/crates.md`](../../../docs/public/docs/engine-dev/foundations/crates.md).
