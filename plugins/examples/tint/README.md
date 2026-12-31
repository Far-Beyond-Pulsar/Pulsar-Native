# Screen Tint, the example plugin

The smallest plugin that has one of everything: a component, a contract for other plugins, a render pass and an entry of the editor. It mixes a colour into the picture while an object with a **Screen Tint** component is in the level.

Every check of the engine builds it, runs its tests and gives a copy of it to a project, so it works with the engine it is beside. The engine does not install it.

| File | What it has |
|---|---|
| `pulsar-plugin.toml` | The descriptor: the id, the root crate and the contracts it offers |
| `src/lib.rs` | `build`, the list of everything the plugin registers |
| `src/component.rs` | The component: what a level saves, the inspector shows and a script changes |
| `src/rendering.rs` | How the component's value reaches the frame, and the node of the render graph |
| `src/pass.rs`, `src/tint.wgsl` | The render pass and its shader |
| `src/editor.rs` | The entry of the Create menu |
| `api/` | What another plugin uses to read or change a tint. It depends on nothing else of this plugin |
| `tests/picture.rs` | The plugin as a game links it, up to the colour of a pixel |

## Make your own from it

1. Copy this folder. For a plugin of one project, copy it to `extensions/<name>/` in the project. For a plugin of the engine, follow [Add a Plugin](https://pulsarnative.com/docs/engine-dev/how-to/add-plugin).
2. Change the id in `pulsar-plugin.toml`, the crate names in both `Cargo.toml` files and the names of the contracts.
3. In a project, the copy cannot use what only the engine's own workspace has, so take these out:
   - in `Cargo.toml`: `[lints]`, `[dev-dependencies]`, the feature `editor` and the dependency `ui_level_editor`. Put `gpu` in the place of `editor` in the feature `dll`.
   - `src/editor.rs`, the two places in `src/lib.rs` that name it, and the folder `tests/`.

   A project's plugin cannot add editor tools yet. Allow the plugin in the Extensions window, and use "Build for the editor" there to place its component.
4. Remove what you do not need. A plugin without a render pass needs neither `src/rendering.rs` nor the feature `gpu`.

## Test it

```
cargo test -p tint_example_plugin
```
