# pulsar_component_lifecycle

The component lifecycle capability registry: the trait a component class implements to receive construct, begin_play, tick and end_play.

- Owns: the `Actor` and `WorldActor` traits, the per-class `ActorTable`, `ActorRegistration` (gated by the class's plugin) and `ActorIndex`.
- Entry points: `Actor`, `WorldActor`, `ActorTable::of::<T>()`, `ActorRegistration`; a class registers it as `ClassSpec { actor: Some(..), .. }`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: `pulsar_reflection` and `pulsar_script_vm`, so no lifecycle function can be reached from Blueprints. Its `crate_edges` test pins this, because `just arch` checks layers, not crate pairs.
- See: [`docs/public/docs/engine-dev/scene-data/component-lifecycle.md`](../../../docs/public/docs/engine-dev/scene-data/component-lifecycle.md).
