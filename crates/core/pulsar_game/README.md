# pulsar_game

The game runtime: tick loop, scripting, native script actors, possession, cameras and view targets.

- Owns: `TickLoop` (fixed or variable timestep, owns the event hub), the component lifecycle traits as seen by game code, `NativeActor` for boxed script actors, game session roles and possession, the scripting driver, and the standalone and embedded game windows.
- Entry points: `tick::TickLoop`, `lifecycle::{Actor, WorldActor, NativeActor}`, modules `possession`, `scripting`, `standalone`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: plugins, tools or host crates.
- See: [`docs/public/docs/engine-dev/scene-data/ecs.md`](../../../docs/public/docs/engine-dev/scene-data/ecs.md), [`docs/public/docs/engine-dev/scene-data/component-lifecycle.md`](../../../docs/public/docs/engine-dev/scene-data/component-lifecycle.md).
