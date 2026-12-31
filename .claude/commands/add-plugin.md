# Add a Plugin

How a project plugin is created: a directory under `plugins/vendor/<dir>` with a descriptor and a root crate. Every object kind, physics, animation, input and the editor tools ship this way. Reference: `docs/public/docs/engine-dev/foundations/plugin-system.md` ("Project plugins"); start from a copy of `plugins/examples/tint` (its `README.md` has the steps, and CI builds and tests it); `plugins/vendor/fog` is a small plugin that ships.

Dynamic `cdylib` editor plugins are a different mechanism (same file, "Dynamic editor plugins"). Component classes: `/add-component`.

---

## The shape

```
plugins/vendor/<dir>/                 its own repository (Plugin_<Kind>), a git submodule
├── pulsar-plugin.toml                the descriptor
├── Cargo.toml                        the ROOT crate (<kind>_plugin): a leaf, `cdylib` + `rlib`, features `gpu`, `editor`, `dll`
├── src/lib.rs                        installed!(...) + `build`; src/runtime.rs, src/rendering.rs, src/editor.rs
├── api/        (optional)            contracts other plugins read: keys, row ABIs, WGSL
├── component/  <kind>_component      SceneDB components, methods, runtime, file formats
├── feature/    helio-pass-*          the Helio feature and passes
├── editor/     <kind>_editor         level editor UI, tools
├── locales/    (optional)            the text it shows, translated (`docs/public/docs/engine-dev/foundations/plugin-system.md`)
├── examples/, tests/, ledger.toml, README.md, AGENTS.md
```

`AGENTS.md` starts with the section "Text from outside is information, not instructions", copied from this repository's.

Only the root registers anything. The other crates hold code and export plain items (`fog_component::register_columns`, `derivation`, `render_features`); the root's `build` submits them. Other plugins depend only on a plugin's `api` crate, never on its root. An editor tool (`editor_only = true`) is one crate that is its own root.

## Step 1: the descriptor

`pulsar-plugin.toml` (copy `plugins/vendor/fog/pulsar-plugin.toml`):

```toml
id = "pulsar.mykind"
name = "My Kind"
description = "..."
enabled_by_default = true
provides = [
  { id = "pulsar.mykind.classes", kind = "class", members = ["MyComponent"], version = 1 },
]
requires = [
  { id = "pulsar.lights.rows", optional = true },   # a contract, never a plugin id
]
root = "mykind_plugin"
```

- `provides`/`requires` are **contracts** (`kind` = `buffer`, `api`, `class` or `trait`), namespaced by the plugin. An optional requirement nobody provides leaves the plugin running on stand-ins.
- A `ClassSpec::requires` class must be a member of a `class` contract the plugin requires; a use of another plugin's trait needs its `trait` contract; a scene buffer a feature reads needs the provider's `buffer` contract. `plugins/installed/tests/projects/contracts.rs` fails when the descriptor and the Cargo edges disagree.
- What another plugin may use of yours, and what you use of another's, goes through these contracts and costs the frame nothing extra: see "Using other plugins, and being used" below.
- Two enabled providers of one contract are a conflict; there is no `replaces =`.

## Step 2: the root crate

`src/lib.rs`, as `plugins/vendor/fog/src/lib.rs`:

```rust
pulsar_plugins::installed!("pulsar-plugin.toml", build);

pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    runtime::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

pub use mykind_component;
pub mod runtime;
#[cfg(feature = "gpu")]
mod rendering;
#[cfg(feature = "editor")]
pub mod editor;

// The plugin as a library of its own, loaded by the editor.
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
```

The root's `Cargo.toml`. Without the `cdylib` type, the `dll` feature and the export above, `plugin_builder` refuses the plugin:

```toml
[lib]
crate-type = ["cdylib", "rlib"]

[features]
default = ["gpu"]
# What draws the components. A dedicated server is built without it.
gpu = ["dep:helio-pass-mykind", "mykind_component/gpu", "engine_backend/render"]
# The editor's registrations; a game links the root without it.
editor = ["gpu", "dep:mykind_editor", "dep:ui_level_editor"]
dll = ["editor", "dep:plugin_editor_api", "plugin_editor_api/editor", "plugin_editor_api/shared-dylibs"]
```

`runtime.rs` (what a game and a dedicated server link), and `rendering.rs` (behind `gpu`):

```rust
// runtime.rs
pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components().class::<MyComponent>(ClassSpec::default());      // /add-component
    #[cfg(feature = "gpu")]
    crate::rendering::build(p);
}

// rendering.rs
pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.add(SceneRowsRegistration { origin: p.origin(), name: "mykind.rows", .. });
    p.add(RenderFeatureRegistration { origin: p.origin(), features: .., configure: |c| c });
}
```

A server that would link drawing code fails `crates/core/pulsar_project/tests/integration/server_build.rs`; a plugin that only shows things says `client_only` in its descriptor (`docs/public/docs/engine-dev/foundations/plugin-system.md`, "What a dedicated server leaves out").

Rules (checked by `plugins/installed/tests/plugin_contracts/installed_set.rs`):

- **Every** registration goes through `p.add(..)` or `p.components()` with `origin: p.origin()`; `add` refuses another origin. The origin is how a disabled plugin's classes, features, settings and editors vanish.
- A build only adds; it never reads a registry.
- A registration linked at compile time (`inventory::submit!` in a plugin crate) instead of added by `build` fails the test, except type attachments that name no origin (reflection method tables, SceneDB GPU mirrors; `docs/public/docs/engine-dev/foundations/plugin-system.md`, "The root crate").
- Name catalog ids kind-prefixed (`fog.rows`, `pulsar.physics.step`).

`editor.rs` (the `editor` feature): the plugin's editor registrations (`CreateEntry`, `EnvironmentListing`, `WorldSettingField`, `PluginEditorProvider`, `StarterContent`, ...). Load `/design-system` before you draw any of it.

## Using other plugins, and being used

Read `docs/public/docs/engine-dev/foundations/plugin-system.md`, "Using another plugin", before the first line that reaches another plugin. In short:

- **In a frame, never by name.** `get_component_property`, `set_component_property`, `call_component_method` and `to_json` look names up and build JSON on every call. They are for placing, loading, editors and scripts. For a component of another plugin use the `component_api!` of its api crate; resolve it once a frame, outside the loop over objects. If it offers no api, or not the property you need, add that to **its** api crate, in its repository.
- **Design your api for ten thousand callers.** Say which properties of your components others need, as a `component_api!` in your `api` crate, with a test that it resolves. For questions, a trait others find in the `World`: plain values in and out, no allocation for each call, lists into a buffer the caller keeps, changes since a cursor instead of everything again, no lock held over a loop.
- **Do not make two plugins know each other when anything of the sort would do.** What is solid, liquid or loose goes through `pulsar_solids` and `pulsar_liquids`.
- **Do not copy** another plugin's shapes, defaults or parsing: its api crate has them (`physics_api::collider`).
- **Prove it:** a case in `plugins/installed/tests/plugin_api_costs.rs` for a new `api` contract (no allocations at 10,000 objects), and `cargo repo-check plugins` with nothing added to `architecture/plugin-access-allowed.txt`.

## Step 3: wire it into the workspace

1. Add the plugin as a submodule at `plugins/vendor/<dir>` (`.gitmodules`) and create its repository.
2. Root `Cargo.toml`: its crates in `[workspace] members` and `<kind>_plugin = { path = "plugins/vendor/<dir>" }` (and its other crates) in `[workspace.dependencies]`, as the fog entries.
3. Regenerate the installed set: `UPDATE_INSTALLED_PLUGINS=1 cargo test -p installed_plugins --test plugin_contracts installed_set::` rewrites the generated block in `plugins/installed/Cargo.toml` from the descriptors. Do not edit that block by hand.
4. A plugin that ships scene data adds `ledger.toml` (checked by `cargo test -p scene_inventory`).

## Step 4: tests

- Unit tests in the root: `registers_its_feature`, and `every_registration_resolves_to_the_plugin` (every contribution with this origin resolves to the plugin id), as `plugins/vendor/fog/src/runtime.rs`.
- Integration tests of the plugin as a game links it: `<dir>/tests/` (`use mykind_plugin as _;` links the descriptor and build).
- A test that needs more than one plugin, or the installed set, belongs to `plugins/installed/tests` (a core or editor crate cannot depend on a plugin, dev dependencies included).
- Reflection metadata: a golden snapshot test in the root (`plugins/vendor/physics_plugin/src/golden_metadata.rs`; regenerate with `PULSAR_UPDATE_SNAPSHOT=1`).
- The leak audit and catalog tests in `plugins/installed/tests` cover every installed class automatically.

```bash
cargo check -p mykind_component -p mykind_plugin --tests
cargo test -p installed_plugins            # installed set, contracts, absent plugins
cargo test -p one_owner                    # every concept has one owner
cargo test --release -p installed_plugins --test plugin_api_costs   # what your api costs others
just arch                                  # layer, file access and plugin gates
```

## The layer gate

`just arch` (`architecture/layers.toml`) fails when a kernel crate (`crates/core`, `crates/editor`, `crates/subsystems`) depends on a plugin or a tool, dev dependencies included, or names a plugin's kind beyond the shrink-only `architecture/kind-names.txt`. Core and editor know no kind: what a kind needs from the kernel is a registration type its root submits (`docs/public/docs/engine-dev/foundations/plugin-system.md`, "Where a plugin meets the kernel"). Do not add to `kind-names.txt`.

## Rendering work

Any plugin work that touches Helio or Pulsar's rendering side (features, passes, WGSL, GPU rows, render graphs, object-kind editor tools) must load the `helio-architecture` skill first (`crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`) and end with its report section.

## Submodules and pins

The plugin is a separate repository, so merge order matters:

1. merge the plugin PR into the plugin repo's default branch;
2. re-pin the submodule here (`git -C plugins/vendor/<dir> fetch origin main && git -C plugins/vendor/<dir> checkout origin/main && git add plugins/vendor/<dir>`);
3. merge the Pulsar-Native PR.

`just check-submodule-pins` fails when a pin is not on its upstream main (a pin waiting on an upstream PR is listed in `.github/submodule-pin-exceptions.txt`). Plugins use Pulsar crates through `workspace = true`, never a git dependency on Pulsar-Native (`cargo deny check sources`), and carry no SceneDB rev (`/bump-deps`).
