# pulsar_class

Class assets and placed class instances: a class is a directory under `<project>/src/classes/<Name>/` and this crate gives it identity and turns a placed class into scene state.

- Owns: class GUIDs and the registry from GUID to class directory, the `prefab.json` read model with stable component slot ids, the `ClassInstance` world component, override diffs, instantiation into the scene, the one-language-per-class rule, and the level migration from the older script bindings. It is GPUI-free and shared by the editor, the game runtime and tools.
- Entry points: modules `id` (`ClassId`), `registry`, `prefab`, `language`, `overrides`, `migrate`.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: GPUI; plugins, tools or host crates.
- See: [`docs/public/docs/engine-dev/gameplay/script-languages.md`](../../../docs/public/docs/engine-dev/gameplay/script-languages.md), [`docs/public/docs/engine-dev/scene-data/component-lifecycle.md`](../../../docs/public/docs/engine-dev/scene-data/component-lifecycle.md).
