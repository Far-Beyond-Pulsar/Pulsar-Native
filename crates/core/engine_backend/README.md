# engine_backend

The engine's runtime backend: the global backend handle, the shared scene, Helio rendering, and the seams plugins plug into.

- Owns: `EngineBackend`, the `SharedScene` handle and its Helio bridge (`scene`), the Helio renderers (`subsystems/render`), the render runtimes service and other editor-side services (`services`), and the component registry.
- Entry points: `EngineBackend::init` and `global`, `scene::SharedScene`, `scene::helio_bridge`, `subsystems::render::helio_renderer::SceneRenderer`, `services::render_runtimes`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: any plugin (the layer gate). Code here that names a concrete component type is legacy to move into that component's plugin.
- See: [`.agents/SCENE_DATA.md`](../../../.agents/SCENE_DATA.md), [`.agents/RENDER_RUNTIMES.md`](../../../.agents/RENDER_RUNTIMES.md), [`.agents/ENGINE_LIFECYCLE.md`](../../../.agents/ENGINE_LIFECYCLE.md).
