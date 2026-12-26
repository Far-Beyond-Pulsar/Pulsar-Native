# pulsar_world_registry

The class-name-keyed registry of reflected components in SceneDB's `World`.

- Owns: factories, boundary decode, clone and erased insert and remove, reflected property and method dispatch, object feeds, change watches, systems, and component lifecycles (`tick_live_components`).
- Entry points: modules `component_lifecycle`, `dispatch`, `object_feed`, `change_watch`, `scene_subsystems`, `systems`; the registration side is `#[register_world_component]` from `engine_class_derive`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: plugins, tools or host crates.
- See: [`docs/public/docs/engine-dev/scene-data/scene-data.md`](../../../docs/public/docs/engine-dev/scene-data/scene-data.md), [`docs/public/docs/engine-dev/scene-data/component-lifecycle.md`](../../../docs/public/docs/engine-dev/scene-data/component-lifecycle.md).
