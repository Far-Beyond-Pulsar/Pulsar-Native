# Crate layout

All crates live under `crates/` in category directories. The root `Cargo.toml`
defines a flat workspace — every crate is a peer, even though they're organized
in subdirectories.

```
crates/
  core/              Engine platform — everything that makes the engine tick
  editor/            GPUI-based editor panels — the workspace chrome
  subsystems/        Integration crates — physics, rendering, scene graph
  agent-providers/   AI provider backends — one crate per LLM provider
  ui/                Vendored GPUI repos (submodules with path deps)
  third-party/       Vendored smaller deps (graphy, pulsar-config)
  external/          Shared Far-Beyond-Pulsar crates Helio and SceneDB also pin
                     by git (submodules, patched onto by the root manifest):
                     pulsar-reflection, pulsar-profiling (which also holds
                     pulsar_boundary), scenedb
```

## The layers (`architecture/layers.toml`, `just arch`)

Core and editor know no kind, subsystem or tool (Pulsar-Native#1605). Every crate
has a layer by directory: **kernel** (`crates/core`, `crates/editor`,
`crates/subsystems`, and the chat's `agent_chat_core` /
`agent_chat_tools`), **tool** (the optional editor tools: `ui_git_manager`, `ui_live_edit`,
`ui_flamegraph`, `ui_log_viewer`, `ui_fab_search`), **plugin**
(`plugins/vendor`), **host** (the `engine` binary, `plugins/installed`, `plugins/linked` (what the editor links: `render_bps`, and every installed plugin with `--features link-plugins`),
`pulsar_package`, `level_migrate`, `scene_inventory`) and **foundation** (UI,
vendored, external crates, Helio). A kernel crate depends on kernel and foundation
crates only, dev dependencies included; a test that needs plugins is a host's
(`plugins/installed/tests`). Tools register through `ui_common::editor_tools` and
`agent_chat_core::AgentProviderRegistration`, and the editor binary links them.
Helio's checker enforces it, with the shrink-only `architecture/layer-violations.txt`
and `architecture/kind-names.txt` (kernel code naming a plugin's words, each with
its reason).

## core/ — Engine platform

The heart of the engine.

| Crate | Responsibility |
|---|---|
| `asset_export` | Writing native assets as standard files: the `Exporter` and `SurfaceReader` registrations, the export task (see below) |
| `asset_import` | Source-asset import (FBX, OBJ, …): import database, project scan, per-format importers, conversions as editor tasks (see below) |
| `editor_task_queue` | The editor's task system behind the Tasks window: async/blocking/inline tasks, per-task span-scoped logs (`TaskLogLayer`), progress, phases, cancellation, stall diagnosis. Tab creation and Helio init are enforced through it (`.agents/EDITOR_TASKS.md`) |
| `engine` | Binary entry point, startup graph, GPUI `App` creation |
| `engine_backend` | Window and rendering backend; the plugins' engine seams (render features, scene rows, game hooks, level rules) |
| `engine_class_derive` | `#[derive(EngineClass)]` proc macro |
| `engine_fs` | The filesystem library every file goes through: `virtual_fs` (local, remote, P2P providers, with the plugin folders composed over them: `plugins/<display name>/`, the id a legacy alias, provided and changed only by their owner), the project file index and its watcher. `std::fs` is a disallowed method elsewhere (root `clippy.toml`) |
| `pulsar_traits` | Traits and gameplay roles: trait records and database, the one trait index over every implementer source (`TraitImplementerSource`, `NativeTraitImpl`), conformance, the role registry (`RoleRegistration`), the engine's trait files (its `plugins/pulsar/` folder) and roles |
| `engine_state` | Typed resource system — `StateStore`, `ResourceHandle`, `EngineContext` |
| `friends_engine` | Multiplayer friends backend |
| `plugin_editor_api` | Plugin SDK. Runtime cooking/scripting contracts are default and UI-free; editor panels and editor services require its `editor` feature |
| `plugin_manager` | Plugin host — DLL loading, registries, tool bridge |
| `pulsar_library_image` | Reads a Windows library's imports and exports from its bytes; `diagnose` names the libraries, symbols and crates another build of the engine lacks. `plugin_manager` (plugin libraries) and `engine_backend`'s Play-in-Editor host (game libraries) word their load errors from it |
| `pulsar_auth` | Authentication |
| `pulsar_core` | Core types, math, utilities |
| `pulsar_platforms` | The build target platform contract, implemented by platform plugins (`PlatformSupport`): requirement checks, build settings, entry points, packaging (desktop folders: `folder`), device discovery, shipping and running. Owns the entry package a game is built from (`entry`, `pmain.rs`) and running a game on this machine (`ship_here`). Owns the device model and the editor's device list, the Rust target check and bounded tool runs. No UI, and no platform's tools: those are the plugins' (`.agents/GAMEPLAY.md`, "Target platforms and devices") |
| `pulsar_docs` | Doc generation from reflected types |
| `pulsar_events` | Event bus |
| `pulsar_game` | The game runtime: tick loop, scripting, native script actors on the component lifecycle (`lifecycle::NativeActor`, `register_native_actor`), possession (plugins join through `game_hooks::GameSessionRegistration`), cameras and view targets, the network session (`net`), a dedicated server (`server`) and a world on several of them (`zones`, `MULTIPLAYER_GAME.md`, "One world on several servers") |
| `pulsar_world_store` | Where a dedicated server keeps its world: the trait `Store` (keys and values, batches written whole, one writer), a SQLite file and, with the feature `postgres`, a Postgres database. Knows nothing of the engine; what is in the values is `pulsar_game::save`'s (`.agents/SAVE_GAMES.md`, "A server that keeps its world") |
| `pulsar_hot_code` | The replaced functions of a game whose code changed while it runs, and `current(function)`, which every engine call of game code goes through (`.agents/HOT_RELOAD.md`) |
| `pulsar_game_link` | The connection between the editor and a game it started: loopback TCP, a token in the game's environment, one JSON value a line. Hot reload and `engine_backend::services::game_line` (what the editor asks a game) talk over it |
| `pulsar_hot_reload` | What the editor and a running game say to each other for hot reload; feature `game`: the game's end and the patch loader |
| `live_edit_link` | The messages between `tools/live_edit` and the editor it started (the Reload Code button); `.agents/LIVE_EDIT.md` |
| `pulsar_language` | GPUI-free kernel crate: the `Language` registration one plugin makes per language (id, display name, file extensions, `class_markers`, an optional `ScriptLanguage` compiler, an optional `LanguageServerSpec`) and `LanguageRegistry` (`current()` cached against `pulsar_plugins::generation()`: `for_path`, `class_languages`, `is_class_dir`, `compilers`, `with_servers`). A disabled plugin's language, markers and server are absent. The one-language-per-class rule is `pulsar_class::language`; the standard server settings group is derived from each `Language` with a server (`.agents/SCRIPT_LANGUAGES.md`) |
| `pulsar_lsp` | The language-server layer. `LanguageServers` (the service in `EditorServices`) routes a file to its `LanguageServer` (one per server and root: generic client, its own service thread, server requests answered, documents refcounted with incremental sync, readiness by the spec's rule, no timers) through the `LanguageServerSpec` of the `Language` that owns the file (`pulsar_language::LanguageRegistry`; it names no server: each server's plugin brings its spec, rust-analyzer's is `pulsar.rust`; `.agents/SCRIPT_LANGUAGES.md`). `DiagnosticsStore` holds diagnostics by file and source; `edit` applies a `WorkspaceEdit` to open buffers and files. Editors attach to the service and never start a server. The service also runs the live compiler checks (`check_source`: debounced per file, an editor task, one in flight, latest text wins, source `Compiler`), a spec's managed install on the person's action (`install`), and `testing` scripts a server on a pipe for tests |
| `pulsar_macros` | Various derive macros |
| `pulsar_reflection` | Runtime type system — `Reflectable`, `RuntimeTypeInfo`, `EngineClass` |
| `pulsar_reflection_derive` | `#[derive(Reflectable)]` proc macro |
| `pulsar_scene_model` | Scene object components (`StableId`, `Name`, `Transform`, `Visibility`, hierarchy), component-instance entities (`attachments`) and sublevel placements (`sublevels`) |
| `pulsar_component_lifecycle` | The component lifecycle capability registry (L1): the `Actor`/`WorldActor` traits (`construct`, `begin_play`, `tick`, `end_play`), `ActorTable`, `ActorRegistration` (category `component.lifecycle`), `ActorIndex`. Depends on SceneDB, events and the plugin gate only, never reflection or the script VM, so no lifecycle function is reachable from Blueprints (its `crate_edges` test pins it; `just arch` checks layers, not crate pairs) |
| `pulsar_world_registry` | Typed component classes in SceneDB's `World`: registration, boundary decode, object feeds, change watches, component lifecycles |
| `pulsar_solids` | What is solid in a scene, for simulations that rest on it: a plugin registers its solid things (`SolidsRegistration`), a reader joins every `SolidSource` into open height intervals per vertical column and hears which regions changed, from any thread; what walks (NPCs) asks for the footing, which counts what stands on the ground and names what is still loading; what collides (physics) takes a source's surface instead, as blocks of triangles around its bodies, in the source's own frame, so one that moves (a planet) keeps them. What is solid and moves with an object (doors, lifts) is in none of these, and whoever asks for it (sound) gets it as boxes; what is still, upright and thinner than a reader's columns (a pane, a fence) it gets as flat panels (`SolidSource::panels`). Each may name the surface type it is made of (a collider the one of its `.physmat`, a voxel terrain what stands in each column), and who hits a source's blocks asks for it at that place (`SolidSource::surface_at`); a source also says whose it is (`PlacedSource::of`), so a body that lands on it hits that object, and what stands on one that moves goes along with it. What leads elsewhere at once (a portal) registers its `Passage`s (`PassagesRegistration`). A planet says that it is a ball and answers columns out of its middle, all the way round, in its own frame (`round`); other sources say what they have standing on it (`SolidSource::columns_around`). What physics moves without an object (an asteroid field's rocks, what fell off a terrain) is its `loose` module: physics takes in the bodies near what moves and those that fall, and says where they went |
| `pulsar_gravity` | Which way is down, and how strongly things are pulled there: the level's one direction (World Settings), and what pulls toward its own centre as far as it reaches (`Well`), which a plugin registers (`GravityRegistration`). Whatever falls, stands or looks for the way up asks `Gravity::at`/`up` |
| `pulsar_liquids` | Whether a point is in a liquid, how deep, and how it flows there: level surfaces, flat or round a planet, and simulated ones (`LiveLiquid`), which a plugin registers (`LiquidsRegistration`). Whatever floats or swims asks `Liquids::at`. Who moves the bodies (physics) tells a simulated one what stands in it, and it makes room (`LiveLiquid::make_room`) |
| `pulsar_settings` | Settings store (wraps `pulsar-config`) |
| `pulsar_script_module` | The script module format (JSON and binary), `Type`, the verifier and the errors, without the VM. Links no shared library, so build scripts can use it; `pulsar_script_vm` re-exports it |
| `pulsar_script_vm` | Language-neutral script bytecode: `pulsar_script_module`'s format and verifier, linker, VM, natives, shared `exec` semantics, `compiled` code contract, `migrate` planner, and `module_builder` (`ModuleBuilder`/`FunctionBuilder`: typed registers, labels and loops, constants and imports, native calls checked against the registry, variables with stable ids, events, debug info; what a text language's lowering emits through, `.agents/SCRIPT_LANGUAGES.md`) |
| `pulsar_script_runtime` | Runs script classes on entities: lifecycle, events, transactional hot reload with state migration, saved state |
| `pulsar_script_math` | glam math types (Vec2/3/4, DVec3, Quat, Mat4) as script value types with natives |
| `pulsar_script_codegen` | Rust export: generates compiled step functions (and the `pulsar_game::lifecycle::NativeActor` wrapper) from a script module |
| `pulsar_script_conformance` | Runs modules interpreted and as generated Rust and compares everything observable (`just conformance`) |
| `pulsar_download` | The one HTTPS downloader for what the engine installs when asked (language servers, a platform's tools), with the check against a pinned size and SHA-256 |
| `pulsar_std` | Blueprint standard library (kind-neutral domains; a kind's script API is its component methods) |
| `pulsar_vr` | VR rules: poses, hands, panels, the hand dock, pointers, a game's gamepad and seat; glam only unless its `openxr` feature reads the controllers and head (`.agents/VR_EDITOR.md`) |
| `pulsar_vr_overlay` | What VR draws in the scene, and the Helio pass that draws it |
| `pulsar_vr_runtime` | The headset: the GPU made through OpenXR, runtime detection, the session that draws both eyes and reads the controllers |
| `pulsar-multiplayer-core` | Multiplayer protocol and state |
| `pulsar-relay` | Relay server client |
| `scene_inventory` | Scene-data closure ledger (the engine's rows; each plugin's in its `ledger.toml`) and architecture checks (`cargo test -p scene_inventory`); a host |
| `ui_gen_macros` | Proc macros for UI boilerplate |
| `window_manager` | Multi-window management, window definitions |

### Asset export

The file manager offers "Export as <format>..." on an asset whose file type a
registered `asset_export::Exporter` handles. An exporter turns one asset into
the bytes of one self-contained file and lists what the format does not carry;
`submit_export` runs it as an editor task and writes the file in one step. A
destination is replaced only when the save dialog asked. Registered today: `.mesh`
to binary glTF (`pulsar.meshes`) and image files to PNG (`pulsar.materials`). A
surface asset is described for the glTF exporter by the materials' `SurfaceReader`,
so neither plugin links the other. Not done: skeletal meshes and animations.

### Asset import

A project can hold raw source files next to the native assets built from
them. `asset_import` handles them:

- `scan`: importable sources with no record, linked sources whose file changed,
  and records whose source is gone. The file manager runs it as a task when a
  drawer opens and again (debounced) when an importable file changes. Each
  source is offered to the user once per session, whether a scan found it or it
  was dropped in (`OfferedOnce::mark`). Plugins' samples
  (`engine_fs::virtual_fs::is_plugin_examples_path`) are not offered.
- `db`: the import database, `.pulsar/import_db.json`. One record per *linked*
  source: its project-relative path, content hash and size, the native asset
  it produced and the importer id. Sources the user declined are listed as
  ignored.
- `importer`: the per-format conversion, chosen by extension.
- `options`: what a format's importer lets the user set, as plain data
  (`ImportField`: group, label, help, kind, default). `ImportField::check` is
  the one place a value is checked and brought into its stored form; the
  import window and the MCP tools both use it. An importer lists only options
  it acts on.
- `presets`: settings kept per format in `.pulsar/import_presets.json`: named
  ones, those of the last import, and those that new files get without asking.
  `ImportPresets::split_automatic` decides what is imported without asking:
  always linked, never over an existing asset.
- `service`: every conversion runs as an `editor_task_queue` task. `submit`
  takes an `ImportRequest` and tells its caller how each source ended
  (`ImportOutcome`: the files written, failed, or cancelled). In
  `ImportMode::Link` the source stays and gets a record, so later edits are
  detected and reimported with the same options. In
  `ImportMode::ConvertInPlace` the native asset replaces the source, which
  moves to `.pulsar/trash/<timestamp>/`, and no record is kept.

Linked imports store their importer options on the corresponding record in
`.pulsar/import_db.json`. Existing linked records migrate options from the
legacy `.pulsar/import_options.json` on load. Legacy entries for convert-in-place
assets remain available as a fallback because those assets have no link record.

The import window (`ui_file_manager`'s configurator) opens when files are dropped in or from the Assets menu; opening a
project only shows a message. Known limits: presets are not shared in an editing session, the MCP tools know no presets,
and a mesh's Up axis, Import animations and Max texture size are not offered because they have no effect yet (#2662).

The window is `ui_file_manager::configurator`: one per project, for all
formats, with a checkbox per file, the settings of each format, and then the
results. Files that a scan finds are announced in a message
(`utils::import_scan::announce_new_files`), whose button opens the window;
files that are dropped in or picked open it directly.

**Mesh default materials.** A native `.mesh` carries one `MeshMaterialSlot`
per material slot (`helio_component::mesh_cache`). `material_asset` is the
slot's default material, authored in the mesh viewer with
`mesh_cache::set_default_materials`; a reimport keeps it, matching slots by
source material index, then by name. A placed `StaticMeshComponent` slot
inherits the default unless it assigns its own material
(`StaticMeshMaterialSlot::effective_material_asset`). The component resolves
this before anything reaches Helio. Helio's passes only ever see the
effective material, never whether it was a default or an assignment.

**Rigged sources.** A model with skinned mesh nodes imports as one linked asset
set per skin (`asset_import::rig`): a `.skeleton`, a `.skmesh` skinned to it,
and one `.animseq` per animation. Each asset has a fresh id and refers to the
others by id, never path. The formats, ids, math and CPU skinning live in the
`skeletal_assets` crate (inside the `skm_editor` plugin repo; the plugin edits
the same files). `ImportRecord::asset` is the first `.skmesh`, and the optional
`outputs` list records every file (path, kind, id, source skin index, and source
animation name for sequences). A reimport reads those back, so each file keeps
its id: an output that was moved or renamed is found again by its id and
rewritten where it now is, a deleted one is recreated with the same id, and the
material slots and preview meshes chosen since are kept. A static source is
imported exactly as before.

**Animation assets.** The rest of the animation family (`.blendspace`, `.montage`,
`.animgraph`, `.animretarget`, `.ikrig`, `.ikretarget`, `.posedb`) is defined in
the same `skeletal_assets` crate, with typed `pulsar_reflection::AssetRef`
markers; `engine_fs::ProjectFileIndex` records their reference edges
(`asset_deps`) for Used By queries. The runtime (`skeletal_assets::runtime`: graph, Montages,
notify playback tracker, root motion) is headless; `helio_component::SkeletalMeshComponent`
owns the per-entity state, delivers notifies and Montage events, applies root motion and
recompiles graphs when a dependency file changes. See `.agents/ANIMATION.md`.

The animation editors are in `skm_editor/editor`: `src/studio/` (the frame, transport, GPU canvas and 3D stage
all of them share), `src/editors/` (one thin view per asset kind) and `src/anim_editors/` (the headless
`*_model.rs` they edit through). Shared pieces elsewhere:
`ui_common::asset_ref_editor` (typed Skeletal Mesh / Animation Graph pickers, registered through
the reflected property editor registry), `pulsar_reflection::asset_refs` (JSON codecs for the
optional refs), `graphy::authored` (the authored <-> canvas conversion used by the Blueprint and
Animation Graph editors) and `helio_component`'s `SkeletalMeshComponent` properties.
Named bone masks live on the Skeleton asset (`skeletal_assets::bone_mask::NamedBoneMask`, migration in
`skeletal_assets::mask_library`); state machine events, whole-skeleton physics blend and root-motion
authority are `helio_component` / `SkeletalMeshComponent` features (see `.agents/ANIMATION.md`).
The Helio branch for this work is `animation-phase4-clean` (animation commits plus the user's
`helio-graph-asset` zip-tie commit on top of Helio `main`; no water changes).
`helio_asset_compat::extract_rigs` reads the skeletons, weights and animations out
of the loaded scene (`ConvertedScene::rigs`). Meshes shared by nodes using the
same skin reuse geometry; different skins keep separate joint palettes and
inverse binds. Unskinned node instances still produce static `.mesh` outputs.
The glTF decoder combines duplicate joints, retains the strongest four
influences across all `JOINTS_n`/`WEIGHTS_n` pairs, and renormalizes them. A
warning per source mesh counts vertices that lost positive influences.

## editor/ — Editor panels

20 crates, one per editor panel or subsystem. Previously `ui-crates/`. Each
provides a piece of the GPUI-based editor UI shell.

| Crate | Panel / Feature |
|---|---|
| `hot_patch` | Hot reload of a running game, the editor's end without UI: patch or new start (`changes`, from `source_changes`), building a patch (`Program`), following a game (`Session`); `.agents/HOT_RELOAD.md` |
| `source_changes` | Compares two versions of Rust source and says whether a running program can take the edit; for `hot_patch` and `tools/live_edit`. Depends on nothing of the engine |
| `ui_about` | About / credits dialog |
| `ui_common` | Shared widgets, i18n, styling primitives; the generic asset picker and typed asset-reference editor; the editor tools' seams (`editor_tools`) |
| `ui_core` | Editor shell — tab management, plugin wiring, statusbar (the tools' buttons from `ui_common::editor_tools`); layout persistence (`app/layout/`, `app/chrome.rs`, see `LAYOUT.md`) |
| `ui_documentation` | In-editor doc viewer |
| `ui_entry` | Window entry creation and setup |
| `ui_fab_search` | Sketchfab Viewer — discovery and account library (a tool) |
| `ui_file_manager` | File tree and project browser |
| `ui_flamegraph` | The profiler (a tool): recorder, session screen, MCP tools; `.agents/PROFILER.md` |
| `ui_friends` | Friends list |
| `ui_git_manager` | Git integration (a tool: status-bar button, title-bar sync state, Git Settings, hook sync on load) |
| `ui_live_edit` | The Reload Code button for `just live` (a tool: status-bar item) |
| `ui_level_editor` | Level / scene editor |
| `ui_helio_viewport` | Shared Helio frame pacing and publish-driven repaint pump |
| `ui_loading_screen` | Splash + loading progress |
| `ui_log_viewer` | Mission Control (a tool) and the editor's log and memory tracking; also the Tasks window (`components/task_panel.rs`) and `LogDrawer::for_task` |
| `ui_multiplayer` | The Multiplayer window: hosts and joins the project session, directly or through a relay |
| `project_session` | The project-wide editing session: transport, people, levels, the file replica, MCP tools (`.agents/PROJECT_SESSION_PLAN.md` 7.3) |
| `engine_collaboration` | Shared editing of a level: the scene as a `collab` document (`SceneAdapter`, ops, tags, diff); the bridge to the live world is `ui_level_editor::core::collab` (`.agents/MULTIUSER_EDITING_PLAN.md`) |
| `ui_multiuser_status` | Presence indicators |
| `ui_plugin_manager` | Plugin browser |
| `ui_vr` | VR in the editors: any panel as a VR panel, the desktop preview, the editor side of the headset and the toolbar controls (`.agents/VR_EDITOR.md`) |
| `ui_problems` | Errors / warnings panel |
| `ui_settings` | The Project Settings and Editor Settings windows (`SETTINGS.md`) |
| `ui_type_debugger` | Runtime type inspector |
| `ui_types_common` | Data-only types shared between editor and runtime (asset kinds, window requests, drag payloads); it does not depend on GPUI |

### Asset thumbnails

`ui_common::thumbnails` renders and caches file-browser thumbnails, with one
renderer per extension. `ui_common::asset_thumbnails::register_mesh_thumbnail_renderer`
installs Helio's model renderer, plus every `ThumbnailRendererRegistration`
linked into the binary. A crate that knows a format `ui_common` cannot depend
on contributes its renderer at link time:

```rust
pulsar_reflection::inventory::submit! {
    ui_common::asset_thumbnails::ThumbnailRendererRegistration {
        extension: "mesh", // lower-case, no dot
        render: render_thumbnail, // fn(&Path) -> Option<image::RgbaImage>
    }
}
```

`helio_component::mesh_thumbnail` is the reference implementation (`.mesh`).

## subsystems/ — Integration crates

Kernel crates for scene management (there is no subsystem registry: `engine_subsystems` is gone). What a kind
simulates (physics, input, animation) is its plugin's.

| Crate | Responsibility |
|---|---|
| `pulsar_scene` | Scene graph — transforms, prefab instantiation, object hierarchy |

## agent-providers/ — the agent chat's contract and tools

`agent_chat_core` (the provider contract: `ProviderCrate`, `ChatProvider`,
`AgentProviderRegistration`) and `agent_chat_tools` (tool execution) are the
editor's (kernel). The chat panel is built in and names no provider.

The providers are the `pulsar.ai` plugin (`plugins/vendor/ai`): one crate each
under `providers/`, all registered by the root `ai_plugin`. An editor without
the plugin (its library not built, or the plugin disabled) offers no providers.
Providers: anthropic, aws_bedrock, demo_random, docker_model_runner, gemini,
github_copilot, openai, opencode, vertex_ai.

## ui/ — Vendored UI framework

Two git submodules referenced as path deps:

| Submodule | Provides | Path dep for |
|---|---|---|
| `wgpui/` | `gpui-ce` crate | The GPU-accelerated UI framework (fork of Zed) |
| `wgpui-component/` | `ui` + `ui-macros` crates | Rich UI primitives built on GPUI |

Changes to these submodules are committed in their own repositories and
pinned here (see "Submodule pins" below). They are not workspace members
(Cargo nested workspace limitation).

## third-party/ — Vendored deps

| Submodule | Path dep? | Notes |
|---|---|---|
| `graphy/` | Yes | Own Cargo workspace (excluded from the root one): `graphy` (graph IR, the `authored` bridge to the `graphy-blueprint` schema, stable ids, invariants, type resolver, edit commands, diagnostics, analysis/codegen) and `graphy-blueprint` (authored Blueprint asset schema, codecs, legacy readers, library/prefab); plus `graphy-reflection` (the only crate that knows Pulsar: `TypeResolver` and node metadata over `pulsar_reflection`); all headless, consumed as path deps. Phase 3 adds `graphy-render` (headless canvas model), `graphy-render-wgpu` (shared GPU renderer) and `graphy-gpui` (interaction engine, `GraphProfile`, GPUI canvas behind feature `gpui`; its own workspace) - see `.agents/GRAPH_CANVAS.md` |
| `pulsar-config/` | Yes | Configuration management |
| `toolbelt/` | No | Tool registry + macros (has its own workspace) |
| `psgc/` | No | Shader Graph Compiler (has its own workspace) |

## plugins/vendor/ — Plugins

Every plugin that ships with the engine lives at `plugins/vendor/<dir>/` and
describes itself in a `pulsar-plugin.toml` (its id, what it requires, its
root crate). The root crate, the package at the plugin's directory, is the
one place the plugin registers what it contributes, its editor registrations
behind its `editor` feature. The installed set (`plugins/installed`,
generated from those descriptors) links the roots; a project enables or
disables each plugin in its `Pulsar.toml` (`.agents/PLUGIN_SYSTEM.md`).

Each object kind is a plugin that owns its SceneDB components and methods,
its contracts (`api`), the Helio feature that renders it (`feature`), its
editor crate (`editor`, `<kind>_editor`), its root (`<kind>_plugin`) and its
demos (`examples`), and the rows of the scene-data closure ledger for what it
ships (`ledger.toml`, checked by `scene_inventory`); Helio knows no kind
(Helio's `docs/architecture/plugin-migration.md`). Since p18 every plugin but
two editor tools is its own repository, a git submodule at the same path. The
plugins' crates stay members of this workspace (`workspace = true`
dependencies; the root `Cargo.toml` names each one by path, never by a glob),
so they build only inside a
Pulsar-Native checkout. That includes crates a plugin vendors under its own
directory (Nebula's, in `bake/vendor/nebula`): Cargo's `exclude` cannot
override a member path above them, so they are named too. Clone with `--recursive` (or `just submodule-init`):
cargo cannot load the workspace without them.

| Path | Repository | Plugin |
|---|---|---|
| `materials` | [Plugin_Materials](https://github.com/Far-Beyond-Pulsar/Plugin_Materials) | `pulsar.materials`: material assets and instances, the material table, templates, the graph compiler and graph editor |
| `meshes` | [Plugin_Meshes](https://github.com/Far-Beyond-Pulsar/Plugin_Meshes) | `pulsar.meshes`: static, skeletal and virtual-geometry meshes, their drawers, culling, import and LOD |
| `audio` | [Plugin_Audio](https://github.com/Far-Beyond-Pulsar/Plugin_Audio) | `pulsar.audio`: sound source components, the play nodes, the mixer (Quasar's `quasar-audio`) with the project's buses, saved mixes and ducking (`.mixer` files), sound graphs (`.sound` files: which recordings a sound is made of, by chance, surface, speed or any value of the game) and their editor, music that follows the game (`.music` files: sections and layers that change on the beat) and its editor, sound around walls and the reverb of places (Quasar's `quasar-space`), how noises spread for characters that listen (`api`, `audio_api`), the Audio Mixer window, the sound tab and the speaker icons |
| `lights` | [Plugin_Lights](https://github.com/Far-Beyond-Pulsar/Plugin_Lights) | `pulsar.lights`: lights and reflection captures, the light list, shadows, the lighting models |
| `sky` | [Plugin_Sky](https://github.com/Far-Beyond-Pulsar/Plugin_Sky) | `pulsar.sky`: the atmosphere, clouds and the sky's lighting inputs (`.agents/SKY.md`) |
| `gi` | [Plugin_GI](https://github.com/Far-Beyond-Pulsar/Plugin_GI) | `pulsar.gi`: the GI probe clipmap and the frame's radiance cache (the publisher of Helio's `rays::radiance_cache`), traced through the frame's ray streams |
| `bake` | [Plugin_Bake](https://github.com/Far-Beyond-Pulsar/Plugin_Bake) | `pulsar.bake`: baked lighting (indirect lightmaps, reflection probes, PVS) through the frame's contracts; vendors the Nebula baker |
| `fog` | [Plugin_Fog](https://github.com/Far-Beyond-Pulsar/Plugin_Fog) | `pulsar.fog`: global and local fog media, volumetric fog |
| `npcs` | [Plugin_NPCs](https://github.com/Far-Beyond-Pulsar/Plugin_NPCs) | `pulsar.npcs`: navmeshes and paths, behavior trees, tasks and senses |
| `vehicles` | none yet: ordinary files of this repository, not a submodule | `pulsar.vehicles`: tires, suspension, engine and gearbox of cars, trucks and trailers, over physics, meshes, audio and input (interfaces only so far) |
| `fluids` | [Plugin_Fluids](https://github.com/Far-Beyond-Pulsar/Plugin_Fluids) | `pulsar.fluids`: ponds, pumps, buckets and sensors over one fluid world with exact amounts (`fluids_sim`, no engine type), on whatever `pulsar_solids` says is solid, planets included |
| `post` | [Plugin_Post](https://github.com/Far-Beyond-Pulsar/Plugin_Post) | `pulsar.post`: post-process volumes and camera baselines |
| `lens` | [Plugin_Lens](https://github.com/Far-Beyond-Pulsar/Plugin_Lens) | `pulsar.lens`: the camera lens and flare (`.agents/LENS.md`) |
| `water` | [Plugin_Water](https://github.com/Far-Beyond-Pulsar/Plugin_Water) | `pulsar.water`: water volumes, their simulation, caustics |
| `vehicles` | [Plugin_Vehicles](https://github.com/Far-Beyond-Pulsar/Plugin_Vehicles) | `pulsar.vehicles`: vehicles on the physics seams, wheel, engine and hull assets, editors |
| `foliage` | [Plugin_Foliage](https://github.com/Far-Beyond-Pulsar/Plugin_Foliage) | `pulsar.foliage`: foliage and the level's wind |
| `voxel` | [Plugin_Voxel](https://github.com/Far-Beyond-Pulsar/Plugin_Voxel) | `pulsar.voxel`: destructible voxel worlds (`.agents/VOXEL.md`) |
| `decals` | [Plugin_Decals](https://github.com/Far-Beyond-Pulsar/Plugin_Decals) | `pulsar.decals`: projected decals |
| `particles` | [Plugin_Particles](https://github.com/Far-Beyond-Pulsar/Plugin_Particles) | `pulsar.particles`: GPU particles (Corona): effect files (`.particles`), their editor and the emitter component that plays them |
| `view_icons` | [Plugin_ViewIcons](https://github.com/Far-Beyond-Pulsar/Plugin_ViewIcons) | `pulsar.view_icons`: the editor viewport's icons, drawn for any plugin that registers an image |
| `sprites` | [Plugin_Sprites](https://github.com/Far-Beyond-Pulsar/Plugin_Sprites) | `pulsar.sprites`: 2D sprites over the scene; `api` (`sprites_api`) is the picture a sprite shows, for plugins that play one |
| `portals` | [Plugin_Portals](https://github.com/Far-Beyond-Pulsar/Plugin_Portals) | `pulsar.portals`: portals, their pairing, projection and draws |
| `splines` | [Plugin_Splines](https://github.com/Far-Beyond-Pulsar/Plugin_Splines) | `pulsar.splines`: authored curves and their editor lines |
| `physics_plugin` | [Plugin_Physics](https://github.com/Far-Beyond-Pulsar/Plugin_Physics) | `pulsar.physics`: physics components and the Rapier simulation, the first model's components (`legacy`), what others use of it (`api`, `physics_api`: the simulated scene, collider shapes, driving bodies and character controllers) and the `.physasset` schema |
| `physics2d_plugin` | [Plugin_Physics2D](https://github.com/Far-Beyond-Pulsar/Plugin_Physics2D) | `pulsar.physics2d`: 2D rigid body and collider components and their Rapier 2D simulation; no render pass (`.agents/2D.md`) |
| `plant_species_plugin` | `Plugin_PlantSpecies` (`plugins/vendor/plant_species`) | `pulsar.plant_species`: editor only; the species panel over the plant generator, saving Clade plant sources (`.agents/CLADE_PLAN.md`, M1.C) |
| `light2d_plugin` | [Plugin_Light2D](https://github.com/Far-Beyond-Pulsar/Plugin_Light2D) | `pulsar.light2d`: 2D light and occluder components, their rows, and the radiance cascades pass (`feature/radiance-cascades-2d`, moved from sprites) |
| `skm_editor` | [Plugin_SKM](https://github.com/Far-Beyond-Pulsar/Plugin_SKM) | Animation: skeletal assets, the animator (`animation_component`) and its editors (`.agents/ANIMATION.md`) |
| `input_plugin` | [Plugin_Input](https://github.com/Far-Beyond-Pulsar/Plugin_Input) | Input actions and mappings, their editors and runtime |
| `mocap` | [Plugin_Mocap](https://github.com/Far-Beyond-Pulsar/Plugin_Mocap) | `pulsar.mocap`: motion capture: camera and sensor sources, body tracking, multi-camera calibration, the fused scene and the `.mocap` take editor (`.agents/MOCAP.md`) |
| `sprite_editor` | in-tree (not a submodule yet) | `pulsar.sprite_editor`: the `.sprite` file type, the pixel and sprite editor and the `SpriteAnimatorComponent` (`.agents/SPRITE_EDITOR.md`) |
| `ui_editor` | [Plugin_UI](https://github.com/Far-Beyond-Pulsar/Plugin_UI) | Widget assets and the WYSIWYG widget editor |
| `blueprint_editor` | [Plugin_Blueprints](https://github.com/Far-Beyond-Pulsar/Plugin_Blueprints) | Blueprint visual scripting, plus its `compiler/` crate |
| `code_editor` | [Plugin_CodeEditor](https://github.com/Far-Beyond-Pulsar/Plugin_CodeEditor) | Script/code editor, a host for Mockaco (`WgpuiEditorView`); `text_editor/lsp.rs` answers Mockaco's requests through the language server of the open file (`LanguageServers::server_for`) |
| `table_editor` | [Plugin_DBTable](https://github.com/Far-Beyond-Pulsar/Plugin_DBTable) | Database table editor |
| `matter_editor` | [Plugin_Matter](https://github.com/Far-Beyond-Pulsar/Plugin_Matter) | Texture painting in the Pulsar Image Format (`.pif`) |
| `asset_viewer` | [Plugin_AssetViewer](https://github.com/Far-Beyond-Pulsar/Plugin_AssetViewer) | Viewers for model files, meshes and images |
| `character` | [Plugin_Character](https://github.com/Far-Beyond-Pulsar/Plugin_Character) | `pulsar.character`: a character as one component (a facade) over a skeletal mesh, its animator, a character controller and the player's input, with its movement system; `api` (`character_api`) is how others make one walk |
| `gameplay` | [Plugin_Gameplay](https://github.com/Far-Beyond-Pulsar/Plugin_Gameplay) | `pulsar.gameplay`: the four gameplay roles as scene defaults, and a mounted read-only default player character class (`PlayerCharacter.class`, selectable in World Settings) with the IA_/IMC_ input assets its Blueprint handles; requires the input and character class contracts |
| `default_pipelines` | [Plugin_DefaultPipelines](https://github.com/Far-Beyond-Pulsar/Plugin_DefaultPipelines) | `pulsar.default_pipelines`: the render pipelines the engine ships, as `.rendergraph` assets in its folder, made for the enabled plugins (`.agents/RENDER_GRAPH.md`) |
| `render_bps` | [Plugin_RenderGraph](https://github.com/Far-Beyond-Pulsar/Plugin_RenderGraph) | Render graph editor (`.rendergraph`) on the Graphy canvas, no Blueprint code (`.agents/RENDER_GRAPH.md`) |
| `trait_editor` | [Plugin_TraitEditor](https://github.com/Far-Beyond-Pulsar/Plugin_TraitEditor) | `pulsar.trait_editor`: the trait definition editor (`.trait.json`, `.agents/TRAITS.md`) |
| `platform_android` | [Plugin_Android](https://github.com/Far-Beyond-Pulsar/Plugin_Android) | `pulsar.platform_android`, `editor_only`: Android as a target. Its `api` crate (`platform_android_api`) has the SDK, NDK, JDK and `cargo-apk` checks, the NDK build settings, the `android_main` entry point, APK packaging, the `project.android` settings, `adb` devices and installing |
| `platform_quest` | [Plugin_Quest](https://github.com/Far-Beyond-Pulsar/Plugin_Quest) | `pulsar.platform_quest`, `editor_only`: Meta Quest headsets, on `platform_android_api` |
| `platform_macos` | [Plugin_MacOS](https://github.com/Far-Beyond-Pulsar/Plugin_MacOS) | `pulsar.platform_macos`, `editor_only`: macOS as a target, with the `project.macos` signing and notarisation settings; its `api` crate (`platform_macos_api`) has the Mac and Xcode checks and makes and signs `.app` bundles |
| `platform_ios` | [Plugin_IOS](https://github.com/Far-Beyond-Pulsar/Plugin_IOS) | `pulsar.platform_ios`, `editor_only`: iPhones, iPads and simulators, packaging and installing an `.app`, the `project.ios` signing settings, on `platform_macos_api` |
| `platform_windows` | [Plugin_Windows](https://github.com/Far-Beyond-Pulsar/Plugin_Windows) | `pulsar.platform_windows`, `editor_only`: Visual Studio C++ tools, Windows SDK and MinGW checks; a package carrying the C++ runtime, the `project.windows` console and signing settings |
| `platform_linux` | [Plugin_Linux](https://github.com/Far-Beyond-Pulsar/Plugin_Linux) | `pulsar.platform_linux`, `editor_only`: compiler and linker checks, the link flags a game needs |
| `platform_web` | [Plugin_Web](https://github.com/Far-Beyond-Pulsar/Plugin_Web) | `pulsar.platform_web`, `editor_only`: the web (WebAssembly) target; reports that web games cannot be built yet |
| `publisher_steam` | [Plugin_Steam](https://github.com/Far-Beyond-Pulsar/Plugin_Steam) | `pulsar.publisher_steam`, `editor_only`: publishes packaged builds to Steam through SteamCMD, with the app, depot and branch settings in Project Settings > Plugins > Steam |
| `typescript` | [Plugin_TypeScript](https://github.com/Far-Beyond-Pulsar/Plugin_TypeScript) | `pulsar.typescript`: TypeScript as a scripting language (`class.ts` compiles to script modules) and its language server. One `Language`: the compiler, typescript-language-server's spec (`locate.rs`: setting, project `node_modules`, `PATH`, then the approved managed install; launched through Node's entry point, not the `.cmd` shim; `install.rs`: pinned versions and digests, offered in the footer, never silent; `server.rs`: roots, tsconfig and `Pulsar/types/pulsar.d.ts` written before start, readiness on `Initializing JS/TS language features`), the live compiler check (`ScriptLanguage::check_source`, source `Pulsar`) and the plugin setting `compiler_diagnostics`. `typescript/compiler` is the package `pulsar_script_ts` (TypeScript subset compiled to script modules: oxc parser, type checking against the native registry, lowering through `pulsar_script_vm::module_builder`, golden-tested byte for byte, `.d.ts` generation, field identity; moved from `crates/core`, D12) |
| `rust` | [Plugin_Rust](https://github.com/Far-Beyond-Pulsar/Plugin_Rust) | `pulsar.rust`, root crate `rust_plugin`, enabled by default, `editor_only`: the Rust `Language` (`.rs`, `Cargo.toml`/`rust-project.json`) and rust-analyzer's `LanguageServerSpec` (discovery and install, initialization options, `serverStatus` readiness, progress wording, quick fixes, the Go to Parent Module / Open Cargo.toml / Expand Macro / Reload Workspace commands); its server group's settings moved here from `engine.pulsar_lsp` (`SettingsMove`). Not a script language: no compiler, no class markers |

`plugins/installed` (the generated installed set) is in-tree too; its tests are the
editor's and the game's tests with every plugin. The editor-tool plugins (the
asset viewer, the render graph, trait and Blueprint editors, the code, matter and
table editors, TypeScript) stay plugins of their own (Pulsar-Native#1605); the
optional editor tools in `crates/` (git, flamegraph, Mission Control, Sketchfab Viewer,
the chat's providers) are tools the editor binary links (above, "The layers").

A change to a plugin is committed in its repository and pinned here, like any
submodule (below). Its repository's CI checks it inside a Pulsar-Native
checkout (rustfmt, clippy, nextest's `ci` profile); Pulsar's CI does not
format-check submodules (`scripts/fmt-check.sh`) but still lints and tests
them as workspace members. The rules for the kinds come from Helio's
`helio-architecture` skill (`AGENTS.md`). The one-owner check
(`crates/core/one_owner`), the installed set, `absent_plugins` and the
`scene_inventory` ledger read the checked-out plugins at these paths.

## Submodule pins

Every submodule (Helio, the `third-party/` and `ui/` repos, Pulsar-Reflection,
the plugins) must pin a commit on its upstream default branch; CI's "submodule
pins are on upstream main" job (`just check-submodule-pins`) fails otherwise.
A change that spans a dependency and Pulsar-Native merges in this order:

1. merge the dependency PR into the dependency's default branch;
2. re-pin the submodule here to that default-branch commit;
3. merge the Pulsar-Native PR.

Pinning a dependency's feature branch is fine while a PR is in review, but not
on main. Pins still waiting on an upstream PR are listed, with that PR, in
`.github/submodule-pin-exceptions.txt`; the check flags a line as stale once
its pin lands upstream, and the line should then be deleted.

**Mesh bounds.** Native PMSH (v5 and later) stores a validated local-space AABB computed
from the final converted vertex payload. The geometry content id still hashes
only vertex/index bytes. v6 lays vertices and indices out as the GPU takes them, so the file is mapped instead of
copied (`.agents/MEMORY.md`, rule 7); v1-v5 remain readable. v1-v4 derive the same AABB during
decode; the component's GPU culling sphere is derived from the AABB. The level
editor uses resident CPU geometry and a content-id keyed BVH for triangle-true
viewport picking, with the bounds serving only as broad phase.
