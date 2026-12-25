# Plugin system

Pulsar has two kinds of plugin, which meet at one identity and one catalog:

- **Project plugins**: every plugin under `plugins/vendor/<dir>` with a
  `pulsar-plugin.toml` (every object kind, animation, physics, input, the editor tools).
  Games link them statically (`plugins/installed`, except editor tools). The editor loads each
  one except `render_bps` from a library of its own (`tools/plugin_builder`, "Plugin libraries"
  below), and links `render_bps` (`plugins/linked`); a project enables some of them in its
  `Pulsar.toml`.
- **Dynamic editor plugins**: native `cdylib`s loaded at startup and never unloaded (the
  permanent library pattern below). A library that exports its plugins' builds
  (`pulsar_plugins::export_library!`) joins the installed set and the catalog like a linked
  plugin ("Plugin libraries" below).

## Project plugins

### Identity and enablement (`pulsar_plugins`)

`pulsar-plugin.toml` beside the plugin's crates:

```toml
id = "pulsar.fog"                 # the one stable identity
name = "Fog"
description = "Global and local fog media ..."
enabled_by_default = true
root = "fog_plugin"               # its root crate: the package in this directory
# editor_only = true              # an editor tool: a game never links it
# client_only = true              # it only draws or plays sound: a game links it, the game's
                                  # dedicated server does not. It defines no component class.
provides = [                      # contracts other plugins may require
    { id = "pulsar.fog.rows", kind = "buffer", members = ["global_fog_media", "local_fog_media"] },
]
requires = [                      # contracts it uses: never another plugin's id
    { id = "pulsar.lights.rows", optional = true },
]
```

A project lists what it enables (`[plugins] "pulsar.fog" = false` in `Pulsar.toml`);
`pulsar_plugins::resolve` turns that and the descriptors into the enabled set ("Contracts"
below) and `activate_project` makes it the process's set. Every registration names its origin
(`pulsar_plugins::origin!()`, the submitting package); registries iterate
`pulsar_plugins::registered::<T>()`, which skips a registration whose origin is a disabled
plugin's root. A disabled plugin is absent: its classes, features, settings and editors are
not registered.

### What a dedicated server leaves out

A game's dedicated server has no renderer. A plugin with component classes keeps them there and
puts what draws them behind the feature `gpu` of its component and root crates, on by default:
`src/runtime.rs` registers what every game needs, `src/rendering.rs` (behind `gpu`) the rest. A
plugin that is all drawing says `client_only = true` instead. A generated game turns both on
through its own feature `client` (`pulsar_project`, `render/game.rs`), which the server's build
leaves off. The gate is `plugins/installed/tests/server_build.rs`: a server with every plugin has
no `helio`, `wgpu`, `naga` or `winit`.

### The root crate

Each plugin has one root crate, the package at its directory, and it is the **one place the
plugin registers what it contributes**, through one function, `pub fn build(p: &mut
pulsar_plugins::PluginBuilder)`: every registration, every component class, and (through
`installed!`) the descriptor. The plugin's other crates hold the code and register nothing:

| Crate | Holds | Depends on |
|---|---|---|
| `api` (`helio-<kind>-api`) | contracts other plugins read: keys, row ABIs, WGSL | Helio core |
| `feature` (`helio-pass-*`) | the Helio feature and passes | core, other kinds' api crates |
| `component` (`<kind>_component`) | SceneDB components, methods, runtime, file formats | engine crates, api, feature |
| `editor` (`<kind>_editor`) | level editor UI, tools, thumbnails | component, editor crates |
| **root** (`<kind>_plugin`) | **the registrations**: `src/lib.rs`, `src/runtime.rs`, `src/editor.rs` | all of the above; editor ones behind `editor` |

Rules:

- The root is a leaf: no crate depends on it but `plugins/installed` (generated) and a
  generated game. Other plugins depend only on a plugin's `api` crate.
- The editor crate and editor-only dependencies are optional, behind the root's `editor`
  feature. A game links the root without it; the editor (`installed_plugins` with
  `editor`) links it with.
- A plugin's component classes use `#[world_component(...)]` at the type; the root
  registers them in its build with `p.components().class::<T>(ClassSpec { .. })`
  ("Component classes" below). (`#[register_world_component]` registers at the type and is
  for the engine's own components; `submit_world_component!` only for a component crate's
  own unit tests.)
- Runtime plugin roots may use `plugin_editor_api` for cook handlers, asset kinds and
  headless script compilation. Its default feature set is runtime-safe and does not link
  GPUI, `ui`, the editor window manager or the language server. Editor hosts explicitly
  enable its `editor` feature; mixed plugin roots forward their own `editor` feature to it.
  Keep editor widgets in editor crates or behind that feature so generated games do not
  inherit the editor framework through a runtime registration API.
- `installed!("pulsar-plugin.toml", build)` carries the descriptor and the build into
  whatever links the root. The first read of any registry runs every linked plugin's build
  once (providers before the plugins requiring their contracts) into one store, which
  `registered::<T>()` reads with the engine's own link-time registrations
  (`inventory::submit!` with `engine_origin!()`). A build only adds; it never reads a
  registry. `p.add(x)` refuses a registration naming another origin than the root.
- Type attachments stay with their type: SceneDB's `GpuMirrorRegistration`,
  `GpuClearRegistration` and `HandleLedgerRegistration`, reflection's method tables and
  property hints, derive output. They name no origin and act only on entities of their
  type, which a disabled plugin's unregistered class never has. An api crate holds none (it
  holds no statics); its attachments move to the root.
- An editor tool (`editor_only = true`) is one crate, its own root; physics and input are
  single crates whose registrations live in `src/registrations.rs`.
- `plugins/installed/tests/installed_set.rs` fails when a plugin registers outside its root,
  when a linked contribution comes from a plugin crate that is not a root, and when a
  plugin's registration is linked at compile time instead of added by its build.

Why one root: one file lists everything a plugin brings; every registration's origin is the
root, so origin-to-plugin is exact; the host gets the plugin's registrations as one batch,
the same batch whether the root is linked or loaded as a library. This is Bevy's
`Plugin::build` shape over Unreal's descriptor-and-modules model: the descriptor says what
the plugin is and whether a project has it, the root says what it contributes.

### A complete example

`plugins/vendor/fog`, trimmed: the component crate defines the class and the functions, the
editor crate the UI, and the root composes the registrations.

```rust
// fog/component/src/component.rs: the classes, defined at their types.
use engine_class_derive::{engine_class, world_component};

#[engine_class]
pub struct GlobalFogComponent { /* properties */ }
#[engine_class]
pub struct LocalFogVolumeComponent { /* properties */ }

// World classes, registered by the plugin's root (not here).
#[world_component]
impl GlobalFogComponent {}
#[world_component]
impl LocalFogVolumeComponent {}

// fog/component/src/lib.rs: what the root registers, as plain public items.
pub fn register_columns(store: &mut SceneGpuStore, device: &Arc<wgpu::Device>) { /* ... */ }
pub fn derivation(device: &wgpu::Device, keys: RowJoinKeys) -> Box<dyn SceneDerivation> { /* ... */ }
pub fn render_features() -> helio_feature_api::FeatureSet {
    helio_feature_api::FeatureSet::new().with(helio_pass_volumetric_fog::FogFeature)
}
```

```toml
# fog/Cargo.toml: the root crate.
[package]
name = "fog_plugin"
autoexamples = false            # `examples/` is the plugin's examples crate

[features]
# The editor's registrations and the crates they need; a game links the root without it.
editor = ["dep:fog_editor", "dep:ui_level_editor"]

[dependencies]
pulsar_plugins = { workspace = true }
inventory = { workspace = true }
fog_component = { workspace = true }
fog_editor = { workspace = true, optional = true }
engine_backend = { path = "../../../crates/core/engine_backend", default-features = false, features = ["render"] }
pulsar_world_registry = { workspace = true }
ui_level_editor = { workspace = true, optional = true }
```

```rust
// fog/src/lib.rs: the root. Its docs list everything the plugin contributes.
//! Fog (`pulsar.fog`): the plugin's root crate, the one place it registers
//! what it contributes, through its `build`.

// The descriptor and the build: linking the root installs the plugin.
pulsar_plugins::installed!("pulsar-plugin.toml", build);

/// Everything the plugin registers (runtime always, editor with `editor`).
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    runtime::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

// Hosts and tests reach the plugin's crates through its root.
pub use fog_component;
#[cfg(feature = "editor")]
pub use fog_editor;

pub mod runtime;
#[cfg(feature = "editor")]
pub mod editor;
```

```rust
// fog/src/runtime.rs: what a game links, grouped by engine seam.
use engine_backend::scene::{ClassSpec, ComponentsBuilder, SceneRowsRegistration};
use engine_backend::subsystems::render::RenderFeatureRegistration;
use fog_component::{GlobalFogComponent, LocalFogVolumeComponent};

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ──
    p.components()
        .class::<GlobalFogComponent>(ClassSpec::default())
        .class::<LocalFogVolumeComponent>(ClassSpec::default());

    // ── Rendering ──
    // The media's source rows and the row join that places a local volume at its owner.
    p.add(SceneRowsRegistration {
        origin: p.origin(),                    // the root: the gate's key (checked by `add`)
        name: "fog.rows",                      // the catalog id, kind-prefixed
        register_columns: fog_component::register_columns,
        derivation: Some(fog_component::derivation),
    });
    // The volumetric medium and its composite.
    p.add(RenderFeatureRegistration {
        origin: p.origin(),
        features: fog_component::render_features,
        configure: |config| config,
    });
}
```

```rust
// fog/src/editor.rs: what the editor adds (the `editor` feature).
use fog_editor::level_editor;
use ui_level_editor::extend::{CreateEntry, EnvironmentListing};

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The environment mixer's global fog. Behaviour (and any label using the editor
    // crate's `rust_i18n::t!`, which resolves to the calling crate) is a named function
    // in the editor crate.
    p.add(CreateEntry {
        origin: p.origin(),
        id: "environment_global_fog",
        menu_label: None,
        environment_label: Some("Global Fog"),
        quick_add: None,
        offered: None,
        order: 410,
        create: level_editor::add_global_fog,
    });
    p.add(EnvironmentListing {
        origin: p.origin(),
        class_name: "GlobalFogComponent",
        label: "Global Fog",
        order: 10,
        create_entry: Some("environment_global_fog"),
    });
}
```

The kind's integration tests (`<kind>/tests/`) are the root's: they test the plugin as a
game links it (`use fog_plugin as _;` links its descriptor and build).

### Contracts

A plugin depends on **contracts**, never on another plugin by id. `provides` lists what it
offers others: `{ id, kind, members, version }`, the id namespaced by the plugin
(`pulsar.lights.rows`). Kinds:

| Kind | Members | Reached through |
|---|---|---|
| `buffer` | Helio scene buffer keys its components publish | the provider's api crate (a Cargo edge) |
| `api` | packages other plugins link (keys, row ABIs, WGSL, data types) | a Cargo edge |
| `class` | component classes others place or require | the class name (no edge) |
| `trait` | gameplay trait ids (`<plugin id>.<Trait>`) | the trait id (no edge) |

`requires` lists what it uses: `{ id, optional, version }`. Resolution
(`pulsar_plugins::resolve`) enables a provider of each required contract the project does
not turn off, and disables a plugin whose requirement cannot be met with a problem naming
consumer, contract and provider (`pulsar_plugins::Problem`: `plugin pulsar.asset_viewer
needs contract pulsar.meshes.api, provided by pulsar.meshes, which the project disables;
pulsar.asset_viewer is disabled`). An optional contract nobody enabled provides is recorded
(`Resolution::absent_optional`): the plugin runs without it, on the frame's stand-ins. A
`version` pins one contract version (no ranges): a mismatch is `Incompatible`. Two enabled
providers of one contract are a `Conflict`; a replacement plugin provides the same ids and
the project disables the original (there is no `replaces =`).

What keeps descriptors honest (`plugins/installed/tests/contracts.rs`): the providers of a
plugin's linked (`buffer`, `api`) requirements are exactly the plugins its crates depend on
(normal Cargo edges); an `api` contract names its provider's packages; every scene buffer a
feature reads (`FeatureRegistrar::consumes`, which every feature calls for each buffer its
passes read) is covered by a provider's `buffer` contract the reader requires, or is a
frame buffer (`helio_frame_api::FRAME_BUFFERS`); a use of another plugin's trait (a role, a
native implementer) is a requirement of its `trait` contract; a class requirement
(`ClassSpec::requires`) is one of its `class` contract.

### Using another plugin

A plugin uses another only through a contract its descriptor requires, and that costs the
frame about what the owner itself would pay, at ten thousand objects as at ten. What to use:

| To | Use | Owner's side |
|---|---|---|
| read or write another's component in a frame | its `component_api!` | a struct in its `api` crate: the properties others may use, with their types |
| ask it something (what is there, how far, how loud) | a trait in its `api` crate, found in the `World` | answers from what it has ready; lists go into the caller's buffer or are asked for rarely |
| offer something of one's own to whoever wants it | a neutral contract crate in `crates/core` (`pulsar_solids`, `pulsar_liquids`) | a registration with a batch interface: regions, cursors over what changed, buffers that are kept |
| hand rows to the GPU | a `buffer` contract | its row ABI in the consumer's api crate |
| place it, load it, edit it, call it from a script | its class by name, through JSON | a `class` contract |

Voxel terrain and physics are the example of the third: the terrain says what is solid
through `pulsar_solids` and the bodies stand on it; neither names the other, and anything
else that is solid or stands on something fits in too.

`component_api!` (`pulsar_world_registry::class_access`) is how a component is used by those
who do not link it:

```rust
// physics_api, the owner's api crate.
pulsar_world_registry::component_api! {
    /// The character controllers of a level, one object at a time.
    pub struct CharacterController for "CharacterControllerComponent" {
        pub desired_velocity: [f32; 3],
        pub grounded: bool,
    }
}

// Another plugin's system.
let Some(controllers) = CharacterController::resolve() else { return }; // physics is absent
for object in walking {
    let Some(at) = controllers.on(world, object) else { continue };
    controllers.desired_velocity.set(world, at, velocity);
}
```

`resolve` looks the names up, once for a frame. After that `get` borrows the live value and
`set` writes it, with nothing allocated: SceneDB's hooks and the class's `property_written`
run as for any write, and a value it already has is not written, so nobody hears of a change
that is none. Only properties of a type others can name are offered. The owner tests that
its api resolves.

What holds it:

- `cargo repo-check plugins` (`just arch`, and CI) fails when a crate links another plugin's
  crate that is in no required `api` contract, when a plugin names a class whose `class`
  contract it does not require, when code a game runs uses components by name
  (`get_component_property`, `call_component_method`, `to_json`), and when an api is declared
  for another plugin's class. `architecture/plugin-access-allowed.txt` holds what may, with
  reasons, and only shrinks.
- `plugins/installed/tests/plugin_api_costs.rs` calls each api for ten thousand objects and
  fails when a call allocates or, in an optimized build, when others pay several times what
  the owner pays. A new `api` contract needs a case there or a reason.

### Component classes

`p.components().class::<T>(ClassSpec { requires, systems, actor, gpu, streams, presentation })`
(`engine_backend::scene::class_spec`):

- **requires**: classes placed with it. Placing it (`pulsar_world_registry::place_component`:
  the editor's Add Component and Create entries, a script's `attach_class`) attaches each
  one the object lacks as its own component instance, nested under it. Loading never
  places. The loader accepts a requirement only of a class whose plugin provides it in a
  `class` contract the requirer's plugin requires (`required_class`; an optional one whose
  plugin is absent is skipped); refusals are `class_problems()`.
- **systems**: per-frame work, `System::new(label, run).after(&[..]).before(&[..])`,
  ordered around the engine's component lifecycles (`systems::COMPONENTS`) every frame by
  `tick_live_components`. They run while the class is registered. A label no registered
  system has orders nothing (an optional plugin's); a cycle is reported.
- **actor**: its lifecycle (`construct`, `begin_play`, `tick`, `end_play`), `Some(ActorTable::of::<T>())`
  or `of_world::<T>()`; a registry of its own, never reflected methods ("Component lifecycle
  registrations" below, `.agents/ECS.md`).
- **gpu**: the class's source rows and their join (a `SceneRowsRegistration`).
- **streams**: `Some(reach)` lets a streaming level take an object that carries it out of
  the world while it is far away; `reach` is how far the component matters around its
  object (`None`: not known, the object stays). Leave it out for a class with state or
  behaviour that must go on unseen (`.agents/LEVEL_STREAMING_PLAN.md`).
- **presentation**: `Facade` shows one card in the inspector and one entry in the
  component tree over the class and its nested members (each member's properties a section
  of the card); the members stay real components of their own plugins. The script surface
  is the facade's properties and methods. `Internal` is for a class the plugin makes itself
  on objects of its own: the editor does not offer it (`pulsar.fluids`' saved state).

A disabled plugin's classes load as `UnresolvedComponent`s with their data kept and save
back unchanged. The proof is `plugins/vendor/character` (`pulsar.character`, a facade over
a skeletal mesh, an animator, a character controller and the player's input, whose system
`pulsar.character.move` drives the controller after input and before physics) and
`plugins/installed/tests/character.rs`.

### Where a plugin meets the kernel

Core and editor know no kind, subsystem or tool (`just arch`, `.agents/CRATES.md`, "The
layers"), so everything a plugin adds goes through a registration its root submits. Besides
the render, scene and editor ones above, the kernel's seams for what used to be named in it:

| Seam | Owner | For |
|---|---|---|
| `ControlRotationRegistration` | `engine_backend::scene::game_hooks` | who owns a pawn's control rotation: the input action that turns it (`look_action`) and how far a value of that action turns the view and between which pitch limits (`turn` -> `ViewTurn`), from the same state the tick's own look path reads: the character plugin (`add_look`, `look_degrees_per_unit`, class contract 3). The frame's late look composes it with `LookSourceRegistration` (`game_hooks::pending_view_turn`) |
| `LookSourceRegistration` | `engine_backend::scene::game_hooks` | what value a pawn's input action takes for pointer motion alone, when that is told ahead of the tick that evaluates it (linear modifiers, no trigger, no other device): the input plugin (`InputSystem::pointer_value`) |
| `GameQuestionRegistration` | `engine_backend::services::game_line` | what a running game answers about its world to the editor that started it (Build & Run): `answer` gets the world between two ticks, paused or not. A panel lists the `games()` and calls `ask`; only the editor's run gives a game a line |
| `GameSessionRegistration` | `engine_backend::scene::game_hooks` | a plugin's part in a game session (`begin` before classes link, `end`) and in the local player's possession (`possess` returns the instance it attached; the driver detaches it): the input plugin's mapping |
| `SceneRowsRegistration { derivation: None }` | `engine_backend::scene` | source rows another kind's join reads (physics' water hitboxes) |
| `FileProvider` | `engine_fs` | the plugin provides files into every project at `plugins/<display name>/` (the engine's at `plugins/Pulsar/`; the plugin id still resolves as a legacy alias), from any source, and changes them at runtime through the `PluginFolder` capability it is given; nothing else writes there (`.agents/FILESYSTEM.md`, "Plugin folders") |
| `AssetChangeKind` | `engine_fs::watchers` | which files changed on disk are an asset update of which kind (the animation plugin's files, the materials' images) |
| `RoleRegistration` | `pulsar_traits::roles` | a gameplay role: its trait, its World Settings key, its spawn order (`.agents/TRAITS.md`, "Roles") |
| `TraitImplementerSource` | `pulsar_traits::sources` | a kind of trait implementer: which files it reads and what they declare, or the implementers it lists (Blueprints) |
| `ScriptFunctionsRegistration` | `pulsar_world_registry` | functions for scripts and Blueprints that belong to no component (physics' `physics::raycast`), as `NativeFn`s under the plugin's namespace; a disabled plugin's are absent. A component's own are its `#[component_methods]` |
| `NativeTraitImpl` (`pulsar_traits::implements!`) | `pulsar_traits::sources` | a component class implements a trait through its registered methods |
| `WorldSettingField` | `ui_level_editor::extend` | a setting the plugin keeps in each level's `world_settings`, edited by kind in World Settings (the input mapping, gravity) |
| `RecordMigrationRegistration::retired_fields` | `pulsar_class::records` | fields a plugin's classes retired, removed from saved data |
| `EditorToolRegistration`, `TitleBarItemRegistration`, `AccountMenuItemRegistration`, `ProjectOpenedRegistration` | `ui_common::editor_tools` | an optional editor tool's status-bar button and Tools menu entry, title-bar item, account-menu entry and loading-screen step (the engine's tools use them with `engine_origin!()`) |
| `Language` | `pulsar_language` | a language, once: its id and display name, file extensions, the marker files of its classes (`class_markers`: what makes a directory a class of this language), an optional `ScriptLanguage` compiler and an optional `LanguageServerSpec`. The host routes through `LanguageRegistry` (files, classes, compilers, servers) and names no language; the one-language-per-class rule is `pulsar_class::language`; the standard server settings group is derived from the registration. A disabled plugin's language, markers and server are absent. Replaces `LinkedScriptLanguage`, `EditorPluginScripting` and a no-editor provider. How to write a language plugin, the `ScriptLanguage` contract and `ModuleBuilder`: `.agents/SCRIPT_LANGUAGES.md`, skill `/add-language` |
| `AgentProviderRegistration` | `agent_chat_core` | a chat provider |
| `PlatformSupport` | `pulsar_platforms` | a build target platform: which targets it handles, what a build of them needs (a requirement may offer an `Install`, which the build window runs only when the user clicks it), the settings Cargo needs, the package Cargo builds in place of the project's, with the platform's entry point (`prepare`, through `pulsar_platforms::entry`), packaging a finished build into what a device installs (`package`; an APK, an `.app`, a desktop folder), device discovery, and installing, starting and watching what was built (`ship`, `RunningGame`): the `platform_*` plugins (`.agents/GAMEPLAY.md`, "Target platforms and devices") |
| `Publisher` | `pulsar_platforms` | a store or host a build can be uploaded to, picked from the button at the right end of the editor's title bar: its id (also the owner of its project settings), the platforms it takes, what is still missing (`requirements`; the entry stays greyed until nothing is), where it would upload (`destination`, shown in the confirmation) and the upload itself (`publish`). Publishing runs the selected build configuration, which must build and pack content, then hands the packages to the publisher on an editor task with its own log. Configuration is in Project Settings > Plugins. The `publisher_*` plugins |
| `engine_state::NewProjectContent` | the host | what a new project starts with (the editor binary's default level and its assets) |

A plugin owns the closure-ledger rows of what it ships (`plugins/vendor/<dir>/ledger.toml`);
`cargo test -p scene_inventory` checks every installed plugin's ledger with the engine's.

### Render graph nodes

A plugin's passes reach render graph assets through its `RenderFeatureRegistration`:
each pass is a node its feature registers (`.agents/RENDER_GRAPH.md`, "Plugin nodes"),
so a `.rendergraph` can contain it, its pins are the ports the feature declares,
and a disabled plugin's nodes are absent (a graph naming one reports `missing node
`<kind>` (plugin <id> disabled)`). The node registry follows `pulsar_plugins::generation()`.

### Starter content

A plugin that offers downloadable content (a pack of assets) registers a
`ui_level_editor::extend::StarterContent` from its root's `editor.rs`, not a
Create entry (Create adds one object to the level). It declares its pinned
files (`files`: a URL and SHA-256 each, one archive or the images themselves; `max_bytes` for all), the licence shown to the author
(`license`, `license_url`), the project-relative `destination`, and `install`:
a function from the verified downloads to files written under the destination
(through `engine_fs::virtual_fs`). The shell owns the rest: download on a
worker thread with progress and cancel, the checksum, the phase
(`Downloading`/`Verifying`/`Installing`/`Done`/`Failed`/`Cancelled`) the Tools >
Starter Content menu and the end notification read, and failure reporting. It is
listed in the catalog as `editor.starter_content`. The shell knows no pack: the
first consumer is the sky's CC0 panoramas (`.agents/SKY.md`). Tests:
`extend/starter_content.rs` (checksum, cancel, limit, failure, success against a
loopback server) and `plugins/vendor/sky/tests/starter_content.rs`.

### What a plugin contributes: the catalog

Every registration type summarizes itself (`pulsar_plugins::Contribution`: a category such
as `render.features` or `editor.create_entry`, a stable id, a label, its origin) and is
declared with `pulsar_plugins::registration!(T)`, which also lists it as a
`ContributionSource`. So the catalog reads every registration type linked into the binary
without depending on any of their crates, and the summaries come from the registrations
themselves.

`plugin_manager::CatalogSnapshot::snapshot()` (with the loaded plugin libraries:
`PluginManager::catalog()`) joins:

- each installed plugin's descriptor, whether the project enables it, its root crate, and
  its contributions (a render feature registration carries each feature, the nodes it
  registered, `CatalogPlugin::feature_nodes`, and the scene buffers it reads,
  `render.reads`); each requirement with the plugin meeting it or the named activation
  problem; who requires it; each read linked to its provider (`ContractLink`);
- `engine`: the engine's own registrations (`engine:<package>` origins), labelled as the
  engine's; `unknown`: any other origin, each a problem;
- `problems`: unknown origins, duplicate ids, reads of a buffer nobody provides or the
  reader does not require, undeclared trait uses and definitions;
- `activation`: the project's resolution (its problems and absent optional contracts).

The Extensions viewer (`ui_plugin_manager`) reads only this snapshot, through its GPUI-free
model (`ui_plugin_manager::model::Extensions`): its list, counts, filters, dependencies and
enabled states cannot disagree.

`pulsar_plugins::contributions()` lists every linked registration;
`active_contributions()` lists those the registries hand out now (with a plugin disabled,
none of its). A new registration type implements `Contribution` beside its definition and
uses `registration!`; `Registration` is never implemented by hand.

The registration matrix, the raw `inventory` paths and the plugin-to-plugin edges are in
`PLUGIN_API_REFACTOR_PLAN.md` (the audit, sections 0-3; its review, section 9; phase 1 as
built, section 11), which is also the roadmap.

## Component lifecycle registrations

A class's lifecycle is a registration of its own, never reflected methods:
`ClassSpec::actor` makes `Components::class` add an `ActorRegistration`
(category `component.lifecycle`, origin the plugin root), gated with the class
(`class_enabled`: a disabled plugin's table is not handed out or driven) and
carried across plugin libraries by the world runtime (`ABI_VERSION` 9, the
fingerprint covers `ActorRegistration` and `ActorTable`). A class that uses
`#[register_component_runtime]` gets its table from the macro instead
(`EngineActor`, link-time, still gated by the class name; the raw `inventory`
tick registration no longer exists). The audit
`pulsar_world_registry::find_lifecycle_problems` (run over every installed
class in `plugins/installed/tests/lifecycle.rs`) fails when a reflected
method or script native is named `construct`, `begin_play`, `tick` or
`end_play`.

## Plugin libraries

A plugin built as a library exports its root's `build`, the same function a static build
links: the crate built as `cdylib` (a plugin's root, or a bundle crate linking several roots)
calls `pulsar_plugins::export_library!()` once, and the library exports, as plain data
(`pulsar_plugins::library::FfiLibrary`), every linked root's descriptor and the
registrations its build added in the library's copy. The plugin loader imports it after
attaching the library's world crates (`plugin_manager::attach::import_plugins`): each
descriptor joins the installed set, each registration the store, taken as the host's type
of its category when both copies agree on the type's **layout fingerprint**
(`library::fingerprint`: type name, size, alignment, category and the type's contract
`VERSION`). A registration of another layout, or of a category the host does not have, is
refused by name. Proof: `plugin_manager/tests/world_component_plugins.rs`
(`a_library_registers_through_its_root_build`, built together and separately).

Known limits: libraries are never unloaded; host and library must come from the same
compiler (the rustc hash check); the fingerprint sees size, alignment and name, so a change
keeping all three (fields of one size reordered) must bump the type's `VERSION`; a library
links its own copy of every crate, and only the world crates and Helio share their process-wide
state with the host (their runtimes, `helio_core::runtime`: see below).

### Shared libraries: one copy of each framework per process

The editor and every plugin library link the frameworks as **shared Rust dylibs** instead of
embedding a copy each (`-C prefer-dynamic`, `.cargo/config.toml`; `std` is shared too, so
`std-<hash>.dll` ships beside the executable). Each library lives in, and builds and releases
from, the repository that owns what it contains, in dependency order:

| Library | Repository (path) | Contains |
|---|---|---|
| `wgpui_dylib` | WGPUI (`crates/ui/wgpui/dylib`) | `gpui-ce`, wgpu, zlib |
| `ui_dylib` | WGPUI-Component (`crates/ui/wgpui-component/crates/ui_dylib`) | `ui`, tree-sitter |
| `profiling_api` | Pulsar-Profiling (`crates/external/pulsar-profiling/crates/profiling_api`) | the profiler's public API (dependents name it `profiling`), SQLite |
| `reflection_dylib` | Pulsar-Reflection (`crates/external/pulsar-reflection/crates/reflection_dylib`) | `pulsar_reflection`; with `gpui`, on top of `ui_dylib` |
| `scenedb_api` | SceneDB (`crates/scenedb_api`; the `shared-dylib` branch until pushed) | `pulsar_scenedb` |
| `helio_dylib` | Helio (`crates/renderer/helio/crates/helio_dylib`) | Helio's kernel crates |

**A game links no UI framework.** `reflection_dylib` always sits on `profiling_api` (both hold
serde, once_cell and others, which must come from one library). The two UI libraries enter below `reflection_dylib` only
through its `gpui` feature (GPUI property editors, `pulsar_reflection/prims-gpui`), which
editor-side crates turn on: `ui_common`, `plugin_editor_api/shared-dylibs`, `helio_dylib` (it
links `wgpui_dylib` itself) and `sdk_roots`. Never turn it on in `[workspace.dependencies]` or in
a crate a game links: features only add up, and games inherit the workspace's. `scenedb_api` names
no wgpu library: in the editor its `wgpu` is `wgpui_dylib`'s, reached through reflection; in a game
it is linked into `scenedb_api`, so its manifest lists the same wgpu features. A build with no
editor crate in it therefore makes UI-less shared libraries under the same file names: in one
target directory, switching between such a build and the editor rebuilds `reflection_dylib` and
everything above it, and two toolchains sharing the directory break each other (E0514; a project
outside this repository does not pick up `rust-toolchain.toml`). A
graph that puts wgpu in two libraries fails to compile ("only shows up once"). Check a game with
`cargo tree --target <triple> -e normal,build -i gpui-ce`: it must match nothing.

`profiling_api` is a **native module**: it holds only the public types, signatures and function
tables. The bodies and the profiler's state are in `profiling_impl` (`crates/profiling_impl`), a
cdylib that nothing depends on. The first call loads it from beside the executable, or one folder
up (`crates/external/pulsar-profiling/crates/pulsar_boundary`), so every program that links `profiling_api` needs it
there. Build it in the same cargo invocation as the programs that load it (`plugin_builder`,
`IMPLEMENTATION_LIBRARIES`); `cargo test` does not build it. A change to a body rebuilds only
`profiling_impl`; after a change to a shared type, rebuild both.

A library depends on the ones below it (git dependencies; this workspace patches them to the local
checkouts) and links them in code (`use x as _;`), so a crate is in exactly one library. Rules:
a library pins the feature set every consumer builds with (features are additive: a consumer that
needs one more builds a different crate); the editor and the plugin libraries are built in one
cargo invocation (`tools/plugin_builder`); a native C library inside a library has its API exported
with `/EXPORT` directives (`build.rs`, `native_exports/*.txt`), because callers outside the library
cannot otherwise link it (`unresolved external symbol`); a crate that links a shared library must
not be a `cdylib` unless it is a plugin root built with `--features dll`. `plugin_editor_api`'s
`shared-dylibs` feature links them for a plugin library. A library's list of exported native
symbols is generated from the native crate's bindings: remove a name the linker reports as
undefined (a compile-time feature that is off), and regenerate when the crate's version changes.

### One library per plugin: the `dll` feature and `tools/plugin_builder`

The editor loads every first-party plugin but `render_bps` from a library of its own, so a
plugin's memory (and its leaks) is its library's. The library is the plugin's **root crate**
built with its `dll` feature, so each plugin's own repository builds and releases it:

```toml
[lib]
crate-type = ["cdylib", "rlib"]
[features]
dll = ["editor", "dep:plugin_editor_api", "plugin_editor_api/editor"]
```

```rust
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();   // or export_plugin_build!() beside the root's own export_plugin!
```

`cargo build -p <root> --release --features dll` writes the library. Without `dll` (a game, the
installed set) the root exports no symbol, so many roots link into one binary. The macro exports
the root's descriptor and registrations (`pulsar_plugins::export_library!`), an empty editor
plugin named after the descriptor (the loader requires an entry point), and the attach entry
points below.

`cargo run -p plugin_builder` (flags `--release`, `--only <id>,..`, `--out <dir>`, `--no-host`,
`--check`) builds the editor and every plugin root with `--features <root>/dll` in one cargo
invocation (one feature resolution, which the loader's layout checks need), copies each library
to `<install>/plugins/editor/<root>.<ext>`, registers it in `plugin_integrity.json` and
`plugins.lock.json` (`pulsar_install_layout`, records `local:<plugin id>`) and re-checks each
against the manifest. `<install>` is `--out`, else `PULSAR_INSTALL_DIR` (which the engine
honors first), else the folder of the editor executable. `plugins/linked` is what the editor
links (`render_bps`); `plugins/installed` still links every plugin for games and tests.

**State a library shares with the host.** A library links its own copy of every crate, so each
`static` exists once per copy. What must be one per process is attached to the host's before
the library runs any code (the loader calls each `_plugin_attach_*` entry point first):

- the **parking lot** (`parking_lot_core`, vendored in `crates/third-party/parking_lot_core`
  and patched): a thread parked in a library's table was never woken by the host's unlock of a
  lock they share (the settings database, the world registries), which hung the editor when
  the Extensions window opened. The parked-thread table and thread count are the host's
  (`_plugin_attach_parking_lot`; a library of other sources is refused, `ParkingLotRefused`);
- **Helio** (`helio_core::runtime::Shared`: shader hot-reload registry and watcher, driver
  pipeline caches, compile and upload counters) and the host's task host, so the library's
  threads and jobs are tasks, not raw threads (`_plugin_attach_helio`, `HelioRuntimeRefused`;
  `helio-core/tests/runtime_statics.rs` fails on a Helio `static` not in
  `runtime_statics_allowed.txt`);
- the settings database (`engine_state::settings::global_config()` resolves to the host's
  manager once bound), the world crates, the profiler and the event bus (as before);
- WGPUI's id sequences (images, surfaces, invalid entities) in its shared runtime: a
  per-copy counter handed the host and a library the same image id, and the renderer showed
  one the other's picture.

- `engine_state`'s `EngineContext` (`_plugin_attach_engine_state`). A service with state for the
  whole editor keeps it there: `EngineContext::shared::<T>()` is the one `T` of the process, where a
  `static` would be empty in every library (`scene_directory`, the open levels a panel can look
  into; `game_line`, the running games).

Known per-copy state not yet shared: `engine_state`'s `PLAYBACK_HOST` and plugin-settings
`STATE`, and the settings file write lock. Audit a library's reads of
`engine_state` before relying on them.


### Linked mode: the editor with every plugin in its executable

`cargo build --release -p pulsar_engine --features link-plugins` (`just build-linked`) and
`cargo run --release -p pulsar_engine --features link-plugins -- --project-path <project>`
(`just run-linked --project-path <project>`, from the repository root) build an editor that
**links every installed plugin** instead of loading `plugins/editor/*.dll`: the same set the
plugin builder turns into libraries (`plugins/installed` with its `editor` feature, generated
from the descriptors) plus `render_bps`. It is opt-in; the default build is the DLL setup above.

- **How.** `pulsar_engine`'s `link-plugins` is `linked_plugins/all`; `plugins/linked` (the host
  that always links `render_bps`) then also depends on `installed_plugins` with `editor`. Core and
  editor crates depend on no plugin (`just arch`): only this application crate does, through
  `linked_plugins`. Each root registers through its `build` (`pulsar_plugins::installed!`) exactly
  as a game links it, and the editor providers of the roots that have an `export_plugin!` register
  through their `builtin` feature (workspace dependency features, `Cargo.toml`), which also drops the
  loader symbols so many roots can share one binary.
- **One copy.** The framework libraries (`wgpui`, `ui`, `profiling`, `reflection`, SceneDB, Helio)
  stay shared dylibs beside the executable, so a linked plugin and the editor use the same copy of each;
  and since every plugin is in the executable there is one copy of each plugin's own statics too (no
  `attach_*` hand-over is needed for a linked plugin, and none runs for it).
- **The loader.** `plugin_manager` knows what the executable links (`linked_plugins()`, the
  `installed!` registrations in the binary) and does not load a library of a linked plugin, so a
  `plugins/editor` left by `just plugins` is harmless: before loading, a library is matched to a
  linked plugin by the install's lock (`plugins.lock.json`, `local:<plugin id>`) or by its name
  (`<root crate>.<ext>`) and never reaches the OS loader; after loading, a library whose exported
  descriptors name a linked plugin has those plugins dropped from the import (keyed by descriptor
  id, whatever the file is called), and a library with nothing left is not installed
  (`PluginManagerError::AlreadyLinked`). A plugin that exists only as a library (hub-installed,
  third party) matches neither and loads as always. The default editor links `render_bps` only, so
  nothing else changes for it. The log says it: `plugins linked into the executable: ...`, `not
  loading <file>: its plugin <id> is linked into the executable`, `<n> plugin librar(ies) to load ...,
  <m> skipped because their plugins are linked`; `LibraryOutcome::Linked` in the load report; the
  `plugins_list` MCP tool shows `plugins_linked`, a `linked` flag per plugin and the skipped libraries;
  the loading screen's Plugins step reads `<n> plugin librar(ies), <m> linked`.
- **Same libraries either way.** Plugin libraries built for the DLL editor load in a linked editor
  (the shared libraries have the same file names and hashes) and the reverse, because both builds
  resolve the shared crates through `tools/workspace_hack`, which pins them for the union of the
  plugin builder's build and the linked build (`hack_gen` includes `pulsar_engine/link-plugins`).
  Add a plugin and regenerate (`cargo run -p hack_gen`).
- **Running it.** `just run-linked --project-path <project>` (`cargo run` puts Rust's `std` and the shared
  libraries on PATH). A direct launch of `target/release/pulsar_engine.exe` needs beside it `std-<hash>.dll`
  (`just build-linked` copies it from the toolchain, as `plugin_builder` does), the six `*_dylib` libraries and
  `DirectML.dll` (cargo puts those there), and the repository root as the working directory (or
  `PULSAR_INSTALL_DIR`). Without `std-<hash>.dll` Windows reports it as not found (exit `0xC0000135`).
  Verified on Windows: the editor starts, the loading screen reads `0 plugin librar(ies), 35 linked`, the
  project opens, the level editor lists its scene and component classes, the viewport renders, and Build & Run
  packs (the linked languages and record migrations), builds and runs the game.
- **Tests.** `cargo test -p linked_plugins --features all` (the linked set equals the installed set),
  `cargo test -p plugin_manager --test linked_libraries --lib linked` (linked wins, the library of the
  same id is skipped, an unknown library still loads).
- **Costs.** One binary and no plugin DLLs to build or keep in step with the editor, but a plugin is no
  longer separately attributable in memory (see "One library per plugin"), and the editor relinks
  whenever any plugin changes. The nightly keeps testing the libraries.

## A project's own plugins (`extensions/`)

A project adds to the engine without changing it: a plugin folder in the project,
`<project>/extensions/<folder>/`, with `pulsar-plugin.toml` and the root crate's
`Cargo.toml` beside it, written like an engine plugin ("The root crate" above).
`pulsar_project::local_plugins` owns discovery and consent. The folder is not
`plugins/`, which in every project is the virtual folder of plugin-provided files.

- **Consent.** A plugin is native code: building it runs its build script and the
  game runs it with the user's rights. `TrustStore` (app data,
  `project_plugin_trust.json`, by canonical project folder, nothing inside the
  project counts) says which projects the user allowed. Until then the generated
  game does not name the plugins, so Cargo never reads them. Allowed once per
  project folder: later changes to the plugins are not asked about again.
  Allow or stop in the Extensions window; `pulsar package` refuses to build
  without it, or takes `--allow-project-plugins`.
- **Game.** `sync` adds each usable, enabled one to the game crate as a path
  dependency (`use root as _;`), so Play, Build & Run and packaging link it, in
  the project's own target directory. `Pulsar.toml` `[plugins]` turns one off,
  and `requires` pulls in engine providers. Take engine crates with
  `{ workspace = true }`.
- **Broken.** A bad descriptor or manifest, an engine plugin's id or crate name,
  an engine dependency the SDK does not give games, a `[workspace]` or inherited
  package field: the plugin is left out with a problem (build log, Problems panel,
  Extensions window) and the project opens and builds without it. A compile error
  in one fails the game build, as one in `src/` does.
- **Editor.** See below. Without it (an installed editor, or a plugin not set
  up as a library) their components cannot be placed, and `src/` code gets no
  `crate::plugins` re-export of them in either case.

### Loading them into the editor

`pulsar_project::local_plugins::editor` and `ui_core::app::project_plugins`.

- **Opening a project never builds.** After the editor's plugins are installed
  (and after Allow or Refresh in the Extensions window) an editor task loads
  each enabled plugin whose library was already built from the same key: its
  folder's files, the engine version, the toolchain and the profile
  (`library_key`; the key is in a file beside the library). Any other shows
  "needs building" in the Extensions window and the Problems panel.
- **Building** runs only from "Build for the editor" in the Extensions window,
  because it edits the checkout's `Cargo.toml` and `Cargo.lock` for its
  duration. An unchanged plugin is not built again. It is refused while either
  file has uncommitted changes or a Cargo build holds a lock of the target
  directory (another target directory is not seen).
- **A killed build.** The builder keeps copies of both files in a journal in the
  app data (`engine_fs::edit_journal`); the next editor start or build restores
  them. A manifest changed by someone else since is left alone and reported.
- **Permission.** The game's, unchanged (`TrustStore`): without it nothing is
  built or loaded. Checked again after the build.
- **Source checkout only.** A library's symbols carry hashes that depend on the
  Cargo workspace it was built in, so it must be built in the workspace the
  running editor's shared libraries came from: the checkout the editor was
  compiled from (found by the path it was compiled at), with its toolchain, and
  the editor's target directory and profile (from the executable's path). An
  **installed editor cannot do this**: it ships no engine workspace
  (`Cargo.toml`, `Cargo.lock`, the crates at their paths), and the exported SDK
  is a different workspace with different hashes. It says so and loads nothing,
  as does a static-bundle editor (no shared libraries to link).
- **Build.** `cargo run -p plugin_builder -- [--release] --plugin-dir <folder>
  --out <app data>/project_plugins/<project>/<root crate>`: the folder is copied to
  `plugins/.project/`, listed in the root `Cargo.toml`'s members and built with
  the plugin builder's selection without the editor; the lines, the copy and
  `Cargo.lock` are undone afterwards. A plugin that would change the features of a package the
  shared libraries use is refused before anything is built (it would rebuild
  them under the running editor). The plugin's folder must hold all its crates.
- **Set up as a library**, like an engine plugin ("One library per plugin"):
  `[lib] crate-type = ["cdylib", "rlib"]`, a `dll` feature (`dll =
  ["dep:plugin_editor_api", "plugin_editor_api/editor",
  "plugin_editor_api/shared-dylibs"]`, `plugin_editor_api = { workspace = true,
  optional = true }`) and `#[cfg(feature = "dll")]
  plugin_editor_api::export_library_plugin!();` in its `src/lib.rs`.
- **Loading** is the plugin loader's (integrity manifest, engine and compiler
  version), and stricter: the library is refused whole if it exports another
  plugin or a registration this engine reads differently
  (`PluginManager::install_project_plugin`). A loaded one is never unloaded;
  `pulsar_plugins::restrict_to_project` turns it off in every other project of
  the same process. Restart the editor to load changed plugin code.
- **Levels.** A component of a plugin not loaded (yet) loads unresolved and is
  saved unchanged. A level opened before the plugin loaded is opened again to
  make those components live.
- **Shown** in the Tasks window (Cargo's output in the task's log), the Problems
  panel and the Extensions window.
- **Not there:** editor tools. `editor_only` plugins are still refused, and an
  `editor` feature needing editor crates the SDK does not give games fails the
  game build ("Broken" above).

## A vendor's files (`[[external]]`)

A plugin that needs files it may not carry (a vendor's SDK under the vendor's own license)
lists them in its descriptor, and the repository never holds them:

```toml
[[external]]
id = "sdk"
name = "Example SDK"
vendor = "Example Corporation"
version = "1.2.3"
url = "https://example.com/sdk/1.2.3"      # the vendor's own address, https, of this version
license = { path = "LICENSE.txt", size = 1200, sha256 = "..." }
files = [
    { path = "include/example.h", size = 900, sha256 = "..." },
    { path = "bin/example.dll", size = 5000, sha256 = "...", os = "windows", ship = true },
]
notices = "NOTICES.txt"                    # optional, in the plugin's folder
```

- **Order.** The Extensions window shows the plugin's "Files from its vendor"; its button opens
  the license, read from the vendor, with a notice that Pulsar is not affiliated with them. Only
  after the box and the button are the files downloaded (`pulsar_project::external`,
  `ui_plugin_manager::license_window`). Another license text or version is asked about again.
- **Pinned.** A file whose size or SHA-256 differs is not kept.
- **Where.** `<app data>/external/<plugin>/<id>/<version>/` (`pulsar_install_layout::external_dir`),
  never in a project. A build script of the plugin finds them there.
- **Until then** the plugin is left out of the game with a problem that says so, and the project
  builds without it.
- **In a shipped game.** A file with `ship = true` is copied beside the program of a packaged game,
  with the license as `Licenses/<plugin>-<id>.txt` and, when the external names `notices` (a text
  in the plugin's folder: what the vendor has a program say that is shipped with its files), that
  too (`pulsar_project::external::beside_game`, placed by `pulsar_platforms::folder::assemble`). A
  dedicated server gets none.

## Credits (`[[credits]]`)

`[[credits]]` (`name`, optional `text`, optional `logo`: a PNG, JPEG, WebP or SVG in the plugin's
folder) is shown in the About window and on the project's loading screen while the plugin is in
the project (`pulsar_project::credits`, drawn by `ui_common::credits`). An engine plugin, and one
that a game is to credit itself, also compiles the image in from its root `build`
(`pulsar_plugins::CreditLogo`). A project plugin's is read from its folder, so the loading screen
has it before any library of the project's is loaded.

## Translations

A plugin ships its own text. The crate that draws it (the root, or its editor crate) has:

- `locales/<locale>.yml`: flat `Key: text` lines, `%{name}` placeholders, keys dotted PascalCase
  under the plugin's own group (`Mocap.Recorder.Start`);
- `rust-i18n.workspace = true` in its `Cargo.toml`;
- `rust_i18n::i18n!("locales", fallback = "en");` in its `lib.rs`;
- `rust_i18n::t!("Key")` where the text is drawn. `t!` gives a `Cow<str>`; call it while drawing,
  so a change of language applies without a restart.

The files are compiled into the crate, so nothing is read from disk or installed beside a library.
A locale with a region falls back to its language (`fr-CA` to `fr`), and a key a locale does not
have falls back to English; a plugin need not ship every language of the editor.

The current locale is the Interface Language setting, which `ui_common::appearance` hands to
`ui::set_locale`. It is one static of `rust-i18n`. A linked plugin is in the executable with it; a
plugin library sees it because both take `rust-i18n` from the shared libraries, so `dll` includes
`plugin_editor_api/shared-dylibs`.

Not translated: identifiers (panel names saved in layouts, asset kinds, settings keys, component
and pin names), file contents, log lines, and text that code or a test compares.

Static English text that is registered as data and also used as a key (setting labels and descriptions, property
category headings, file type, editor and plugin names, AI provider field text) is translated where it is shown: the plugin's root `build` calls
`pulsar_plugins::translations!(p)`, its `locales` keys the translations by the English text, and lookups go through
`pulsar_plugins::{translated_by, translated}` (`pulsar_plugins/src/translation.rs`; see `SETTINGS.md`,
"Translating static text"). The plugin manager lists it as "Translations". Added 2026-12-25, not yet verified by a
build or run.

`cargo test -p installed_plugins --test plugin_locales` checks that every key a plugin uses exists
in `en.yml`, that other locales add no keys and keep the placeholders, and that every `dll` links
the shared libraries. It also checks that every `locales` folder has every key in each language (`de`, `es`, `fr`,
`ja`, `pt-BR`, `zh-CN`) and that plain English settings text has a translation; known gaps are listed in the test
(`INCOMPLETE`, `UNTRANSLATED_SETTINGS`) and only shrink. These two checks were added 2026-12-25 and are not yet
verified by a run.

## Dynamic editor plugins

Plugins built as native Rust `cdylib` DLLs are loaded at startup and **never unloaded**.
The DLL plugin system spans two primary crates.

### Architecture

```
plugin_editor_api (SDK)         plugin_manager (host)
┌──────────────────────┐        ┌─────────────────────────┐
│  EditorPlugin trait  │        │  PermanentLibrary       │
│  EditorHandle trait  │        │  FileTypeRegistry       │
│  export_plugin! macro│        │  EditorRegistry         │
│  PluginMetadata      │        │  BuiltinEditorRegistry  │
│  FileTypeDefinition  │        │  PluginToolBridge       │
│  PluginError         │        │  global() accessor      │
│  StatusbarButtonDef  │        └─────────────────────────┘
└──────────────────────┘
         │                           │
         └─────── DLL boundary ──────┘
```

### Where the libraries live (the install contract)

The Hub installs engines and the plugins and themes they load; both sides name
paths through `pulsar_install_layout` (`crates/core/pulsar_install_layout`), so
a plugin the Hub installs is where the engine looks for it.

```
<app data>/themes/              one themes directory, shared by every install
<install root>/plugins/editor/  this install's libraries (per install)
    <plugin>.dll|so|dylib
    plugin_integrity.json       { file name: sha-256 hex }; the engine loads no library it does not list
    plugins.lock.json           what the Hub installed here: name, repo, version, file, registry
```

Plugins are per install because a library only loads into the engine build it
was compiled against; themes are shared. The install root is
`PULSAR_INSTALL_DIR`, else the executable's directory (a development build
that has `plugins/editor` only in the working directory falls back to it).
`InstallLayout::register_plugin` hashes a library into the manifest and the
lock together; the engine rejects a library the manifest does not list, so
never copy one in without it.

### The permanent library pattern

The engine wraps `libloading::Library` in `ManuallyDrop` so `dlclose` /
`FreeLibrary` is never called. This is the central safety guarantee:

```rust
pub struct PermanentLibrary {
    library: ManuallyDrop<Library>,   // NEVER dropped
    path: PathBuf,
    sha256: [u8; 32],
}
```

Because the library is never unloaded:
- `Arc<T>` can cross the DLL boundary safely (drop glue stays resident)
- Trait object vtables remain valid
- Function pointers remain valid
- No weak-reference bureaucracy needed

The cost: plugins occupy virtual memory until process exit (~2-10 MB each).

### The plugin contract

Every plugin DLL exports two FFI symbols (generated by `export_plugin!`):

```rust
#[no_mangle]
pub unsafe extern "C" fn _plugin_create(
    theme_ptr: *const c_void,
) -> &'static mut dyn EditorPluginFull {
    // Leaks Box<dyn EditorPluginFull> — intentional, never freed
    Box::leak(Box::new(__PluginExport(MyPlugin::default())))
}

#[no_mangle]
pub extern "C" fn _plugin_version() -> VersionInfo {
    VersionInfo::current()
}
```

`VersionInfo` carries the engine version (major.minor.patch) and a FNV-1a hash
of the rustc semver. The engine checks this before loading — mismatched rustc
versions are rejected because type layouts may differ across compiler versions.

### Key traits

**`EditorPlugin`** — the base trait every plugin implements:
```rust
pub trait EditorPlugin: Send + Sync {
    fn metadata(&self) -> PluginMetadata;
    fn file_types(&self) -> Vec<FileTypeDefinition>;
    fn editors(&self) -> Vec<EditorMetadata>;
    fn on_load(&mut self) {}          // One-time init after DLL load
    fn version_info(&self) -> VersionInfo { VersionInfo::current() }
}
```

**`EditorPluginEditor`** — provides editor factories by registering with
`EditorFactoryRegistry` at startup:
```rust
pub trait EditorPluginEditor: EditorPlugin {
    fn register_editors(&'static self, registry: &mut EditorFactoryRegistry);
}
```

**`EditorHandle`** — the per-editor lifecycle, wrapped in a GPUI `Element`:
```rust
pub trait EditorHandle: Send + Sync + 'static {
    fn init(&mut self, editor_id: &EditorId, file_path: &Path,
            window: &mut Window, cx: &mut App) -> Result<(), PluginError>;
    fn render_frame(&self, ctx: &mut EditorFrameCtx) -> AnyElement;
    fn teardown(&mut self, window: &mut Window, cx: &mut App) {}
}
```

Extension traits (all have default implementations):
- **`EditorPluginStatusbar`** — `statusbar_buttons()`, `accepted_drop_kinds()`
- **`EditorPluginAi`** — `ai_tools()`, `execute_ai_tool()`, `capabilities_for_file()`
- **`EditorPluginComponents`** — custom `EngineClass` definitions and factories

**`EditorPluginFull`** is the combined super-trait that the DLL exports:
```rust
pub trait EditorPluginFull: EditorPlugin + EditorPluginEditor
    + EditorPluginStatusbar + EditorPluginAi
    + EditorPluginComponents {}
```

### Plugin components and the World

A plugin's `EditorPluginComponents::component_factories` hands the host a
`Box<dyn EngineClass>` factory, enough for the property panel. A typed World
component also needs its `#[register_world_component]` registration in the
host's registry. A plugin statically links its own copy of the world crates
(`pulsar_reflection`, `pulsar_scenedb`, `pulsar_scene_model`,
`pulsar_world_registry`), so on its own that registration lands in
registries the host never reads.

The world crates share their process-wide state the way WGPUI shares gpui
across plugins (`crates/ui/wgpui/src/shared_runtime.rs`), Pulsar-Native#1083:

- Each crate has a `runtime` module: a `#[repr(C)]` table of function
  pointers into the copy that owns the state (component ids, counters,
  registries), and `attach`, which points this copy at another copy's
  table and hands it this copy's `inventory` registrations.
- `pulsar_world_registry::runtime::WorldRuntimes` gathers the four tables.
  `export_plugin!` exports `_plugin_attach_world_runtime`; the plugin
  manager calls it with the editor's tables before `_plugin_create`.
  Reflection attaches first, then SceneDB, the scene model and the registry.
- Each table carries an ABI fingerprint (version and layouts). A plugin
  built from other world-crate sources or features refuses the editor's
  tables, and the loader rejects it (`WorldRuntimeRefused`). A plugin built
  before #1083 exports no entry point; it loads, and its classes stay local
  (the loader warns).
- Component ids follow type name and layout, not `TypeId`, so a plugin
  built in another cargo invocation shares them.
- A plugin uses typed access only on its own component types. It reaches
  engine types by class name through the registries, because a `TypeId`
  differs between builds. This is how WGPUI hands plugins the theme.
- New process-wide state in a world crate goes through its runtime. The
  `world_state` tests in SceneDB and Pulsar-Reflection, and
  `scene_inventory`'s `world_crate_state_goes_through_the_runtime`, fail on
  an unlisted `static`, `thread_local!` or `inventory::collect!`.

**With the shared dylibs**, a library's `pulsar_reflection` and `pulsar_scenedb` are the host's own, so
`attach` has nothing to hand over: the library's `inventory` registrations join the host's lists as the OS
loads it. Registries built before that are told by `pulsar_world_registry::runtime::refresh_shared_libraries`
(the loader calls it after loading and before a plugin runs), which takes each entry under a key the host does
not hold (`pulsar_reflection::runtime::refresh`, `pulsar_scenedb::runtime::refresh`). **Not covered:** the GPU
dispatch, clear and release tables and the handle ledger (`.agents/native/scene_reflection.md`, section 5).
`tools/load_tester` checks the covered ones with the registries built before any library loads.

The UI framework is unchanged. Tests:
`crates/core/plugin_manager/tests/world_component_plugins.rs` (fixture
plugins: built with the host, built in another cargo invocation, and built
with other engine features, which the operating system refuses to load) and
`plugin_loading.rs`.

### Plugin loading

1. `PluginManager::new()` — creates empty registries
2. `register_all_builtin_editors()` — register in-process editors first
3. `load_plugins_from_dir("plugins/vendor/")` — walk directory for `.so`/`.dylib`/`.dll`
4. For each candidate:
   a. Open the file, read it, hash what was read (SHA-256)
   b. Check the hash against `plugin_integrity.json`. A file that fails never reaches the OS
      loader, which would run its initializers. On Windows, a plugin that needs a renamed copy
      (`imports::compat_copy`) has it made from the checked bytes, and the copy is compared with
      them before it is loaded. Then `libloading::Library::new()`, wrapped in `ManuallyDrop`,
      with the handle of (a) still open: on Windows it shares reading only, so the file cannot
      be written, replaced or moved between the check and the load. Linux loads
      `/proc/self/fd/N` (a replaced file is not loaded; an in-place write is still possible);
      macOS loads the path, so a replacement in that window is not caught. A library's own
      imports are not checked, and the manifest is not a signature: whoever can write it can
      list any file (`tests/integrity_before_load.rs`)
   c. Call `_plugin_version()` → `VersionInfo::is_compatible()` check
   d. Call `_plugin_attach_world_runtime(world_runtimes)`; a refusal rejects the plugin
   e. Call `_plugin_attach_event_bus(bus)`
   f. Call `_plugin_create(theme_ptr)` → get `&'static mut dyn EditorPluginFull`
   g. Call `on_load()`, register file types, editors, statusbar buttons
5. `initialize_global(manager)` — store in `OnceCell`

### Built-in vs DLL plugins

Built-in editors implement `BuiltinEditorProvider` and are registered at
startup. They follow the same trait pattern as DLL plugins but live in-process.
The `BuiltinEditorRegistry` collects them, and `PluginManager` unifies both
sources behind the same API.

DLL plugin registrations overwrite built-in entries for the same file type,
allowing DLL plugins to replace built-in behavior.

### File type resolution

Given a file path, the engine:

1. Extract extension → `FileTypeRegistry::get_file_type_for_extension()`
2. FileTypeId → `EditorRegistry::get_editor_for_file_type()`
3. EditorId → `PluginManager` → find owning plugin
4. `plugin.create_editor(editor_id, path, window, cx)` → `Arc<dyn PanelView>`

Support for `FolderBased` file types (e.g., `MyClass.class/` directories with
a marker file) is handled by `FileTypeDefinition.structure`.

### Panel restorers

A saved layout names a panel by file or by a restore key `{ kind, data }`
(`PanelState::with_restore`). A restorer, `kind -> fn(data, window, cx) ->
Option<Arc<dyn PanelView>>`, rebuilds the latter. A plugin registers its
restorers next to its editor factories, in `register_editors`:
`registry.register_restorer("my.panel", |data, window, cx| ...)`. There is no new
FFI symbol and no `EditorPluginFull` vtable change: the registry is host-owned
(a plugin links its own copy of `plugin_editor_api`, so a global there would be
private to the plugin), the host collects the entries after `register_editors`
and merges them into the one `plugin_manager::panel_restorers()`. Built-in code
calls `panel_restorers().register(..)` directly. Layout restore resolves a tab
as: live singleton by `panel_name`, restorer by kind, file editor; a tab whose
kind or file type has no registration is kept *dormant* and written back so it
returns when the plugin does (`ui_core/src/app/layout/dormant.rs`). See
`plugin_editor_api::panel_restore`.

### Statusbar buttons

Plugins return `Vec<StatusbarButtonDefinition>` from `EditorPluginStatusbar`.
Buttons have a position (`Left`/`Right`), icon, tooltip, priority, and action
(`OpenEditor`, `ToggleDrawer`, `Custom` callback). The toolbar is drawn by
`ui_core::render::render_statusbar()`.

### AI tool bridge

`PluginToolBridge` collects AI-accessible tools from all loaded plugins and
built-in providers. Tools are registered per file type and can be executed by
the agent chat system via `execute_ai_tool()`. The bridge also provides a
filesystem sandbox (`FsContext::read_only(project_root)`) that restricts
tool file access to within the project directory.

### Writing a plugin

```rust
use plugin_editor_api::prelude::*;

#[derive(Default)]
struct MyPlugin;

impl EditorPlugin for MyPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata::new("com.example.my-plugin", "My Plugin", "0.1.0", "me")
    }
    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![FileTypeDefinition::standalone("myext", ".myext", "My File", IconName::File)]
    }
    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata::new("my-editor", "My Editor", vec!["myext"])]
    }
}

impl EditorPluginEditor for MyPlugin {
    fn register_editors(&'static self, registry: &mut EditorFactoryRegistry) {
        registry.register::<MyEditorHandle>("my-editor", "myext");
    }
}

export_plugin!(MyPlugin);
```

The plugin is compiled as:
```toml
[lib]
crate-type = ["cdylib", "rlib"]
```

### Crate map for plugin developers

A plugin's `Cargo.toml` needs:
```toml
[dependencies]
plugin_editor_api = { git = "https://github.com/Far-Beyond-Pulsar/Pulsar-Native", features = ["editor"] }
gpui-ce = { git = "https://github.com/Far-Beyond-Pulsar/WGPUI" }
ui = { git = "https://github.com/Far-Beyond-Pulsar/WGPUI-Component" }
```

All must be compiled against the same rustc version as the engine binary.

### Import companions

A plugin can offer extra work for an import without the engine knowing what
it is. `plugin_editor_api::import_companion` defines `ImportCompanion`:
`offer(&ImportProbe)` (shown as a checkbox in the import window, only
when the plugin has something to say about the sources) and
`run(&ImportCompanionContext)` (after the native asset exists). The data both
ways is neutral: the host passes `SourceSurface`s (a mesh slot, its name and
the image files found for it, by role, each `SourceImage` with the UV set and
the UV transform its source slot reads it through: `SourceUvTransform`, glTF's
`KHR_texture_transform` convention, identity for an image found beside the
model); the plugin returns `CompanionOutput`s (files written, optionally
"default for slot N"). The meshes fill the transform from the converted
material (`helio_asset_compat::MaterialImage`); the materials' companion
samples a transformed image through a `texture_transform` graph node holding
it (one node per distinct transform), so the `.material` tiles as the source
does and the tiling is editable in the graph. A material graph reads UV set 0
only (`MaterialInput::tex_coords`): an image on another set is read from set 0
with a warning.

A plugin adds an `asset_import::ImportCompanionRegistration` in its root's
build, so it reaches the host the same way linked and from a plugin library.
The materials plugin adds `materials_graph_editor::MATERIAL_IMPORT_COMPANION`,
which writes one `.material` graph per surface with images. Accepted companion ids are stored in
`ImportRecord::companions`, so a re-import runs them again. Rules: a companion
never overwrites a file that exists, and its outputs only fill mesh slots that
have no default material.

### Dependencies between plugins

A plugin says what it requires in its descriptor (`pulsar-plugin.toml`), as
contracts, and the host resolves them over every installed plugin, linked or
from a library, whatever the order the libraries load in. A library has no
manifest or dependency list of its own.

Every `extern "C"` entry point a plugin exports catches a panic at the boundary
(`catch_unwind`; unwinding out of `extern "C"` aborts the process): `_plugin_create`
(`Option<&'static mut dyn EditorPluginFull>`) reports it as a failed load, `_plugin_attach_event_bus` as `ATTACH_PANICKED`,
`_plugin_attach_world_runtime` and `_plugin_attach_profiler` as a refusal, and
`_plugin_init_globals` logs it. `_plugin_version` builds a constant and needs none.

### Plugin icon

A plugin shows an image beside its name in the Extensions window by adding a
`pulsar_plugins::PluginIcon { origin, format, bytes }` from its root `build`
(`bytes: include_bytes!("../icon.png")`; PNG, JPEG, WebP or SVG, square, shown
at 44 and 64 px). Without one it gets a generic glyph.

### Plugin settings

A plugin (or an engine crate standing in for one) lets people configure it by
adding a `pulsar_settings::plugin::PluginSettings { origin, id, schema }` from its
root `build` (`p.add(..)`; `id` is `""` for the plugin's main group, otherwise a
key such as `"rust-analyzer"`; `schema` is a `fn() -> NamespaceSchema`). While the
plugin is enabled the host registers each group in the settings database
(`pulsar-config`) under namespace `plugin`, owner `[plugin id]` (`[plugin id,
group id]` for a second group); disabling the plugin withdraws it
(`ConfigManager::unregister`), and `engine_state::set_project_path` re-syncs. A
plugin reads and observes its values through `PluginSettingsHandle`
(`pulsar_settings::plugin::handle(origin, id)`: `get_*`, `on_change`); the database
is the host's, a plugin never creates a second `ConfigManager`.

Plugins are project relative, so their settings are project settings
(`engine_state::plugin_settings`): the project's overrides live in
`<project>/.pulsar/plugin/<owner>.toml`, a sparse file holding only what was
overridden, and the effective value is the override, else the default;
`read_project_layer` reads it headlessly. The Project Settings window's Plugins
folder has one page per plugin with settings, sections from the schema's `page`,
searchable, with a reset (setting a value back to its default removes the
override). A plugin adds project settings the same way (`ProjectSettingsRegistration`,
or a renderer group with `SettingsGroupRegistration`); it can never add an editor
setting. See `SETTINGS.md`.
`pulsar_language::server_settings_schema` is the standard group every
language server gets (`enabled`, `path`, `args`, `initialization_options`,
`trace`, `start`, `idle_stop_minutes`); it is registered under the plugin that
owns the `Language` (`pulsar.rust/rust-analyzer`). A plugin adds its own
group beside it with `PluginSettings` (`pulsar.typescript` has `compiler_diagnostics`,
read through `pulsar_settings::plugin::handle(origin, "")`), and a language's
server may offer a managed install (`LanguageServerSpec::installer`) that the
footer runs only when the person chooses it.

A plugin that takes over a group an engine crate (or an earlier plugin) used to
register adds a `pulsar_settings::plugin::SettingsMove { origin, id, from }` from
its `build`: `engine_state::plugin_settings::activate` renames the project's saved
file from the old owner path to the new one when the old exists and the
new does not, so no value is lost (`pulsar.rust` does it for
`engine.pulsar_lsp/rust-analyzer`).

## SceneDB ABI 10 and DLL plugins (2026-12-02)

SceneDB's `runtime::ABI_VERSION` is 10 (virtual texture ids, a physical texture table and a change
journal: `.agents/TEXTURE_STREAMING.md`). A dynamic plugin library built
against ABI 9 is refused at load (`scenedb_impl/src/runtime.rs`), not run: rebuild every DLL plugin with
`cargo run -p plugin_builder` (the editor and the plugins must carry the same SceneDB). A material row's
texture field is a handle (an id and a generation), not a table position: a plugin that wrote
`helio_component::texture_assets::resident_slot*` results into its rows keeps working unchanged, and one
that read a slot as an index into the bound table must read through `scene_texture_*` (the materials api's
WGSL) instead. Linked mode (`--features link-plugins`) has no DLL to refuse.

**ABI 11 (2026-12-02, tiled residency, `.agents/TEXTURE_STREAMING.md`, "Tiles"):** `TextureStore::register_tiled` and the derived cache's `read_cached_ranges` are new boundary functions; a library built against 10 is refused the same way, rebuild with `cargo run -p plugin_builder`. Nothing a plugin wrote changes meaning.
