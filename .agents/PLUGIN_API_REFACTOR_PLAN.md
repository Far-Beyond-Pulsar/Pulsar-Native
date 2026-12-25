Status: in progress (as of 2026-11-20) - phases 1-5 built (p19-p22); binary plugin bundling waits on a Helio runtime attach

# Plugin API refactor: audit and plan

> **Historical note.** `ComponentTickRegistration` (named in the audit tables below) no
> longer exists: class lifecycles are `ActorTable`s registered through `ClassSpec::actor`
> (`COMPONENT_LIFECYCLE_PLAN.md`, P1 and P6).

Tracking issue: Far-Beyond-Pulsar/Pulsar-Native#1608 (design source: Tristan's
2026-11-07 plan plus the coordinator's review; decisions recorded in the issue).
This file is the one plan. When it lands it **replaces**
`.agents/PLUGIN_API_V2.md` and `.agents/PLUGIN_API_V2_REMAINING.md` (see
"Documents to delete" at the end; they are not deleted by the audit change).

Status: Phase 0 (audit) is this document's sections 1 to 5. Sections 6 and 7 are
the plan. Phases 1 and 1b are built (p19): section 9 reviews the audit against the
code, section 10 records the Q1-Q4 decisions, section 11 is what was built. A3, the
kernel (#1605, p20), is section 12. Traits, VFS and roles (T1-T4, p21) are section 13. Phases 2-5 and T5 (p22) are section 14. Every row below is based on code read on `main` at 4327973b2 (SceneDB
at the pinned rev `017252c`, read from the local cargo checkout). Anything not
read is marked **UNVERIFIED**.

Legend for "gate": **G** = reader goes through `pulsar_plugins::registered` (the
registration has an `origin` and implements `pulsar_plugins::Registration`);
**G\*** = gated by another mechanism (named in the row); **none** = raw
`inventory::iter`, so a disabled plugin's submission still counts.

## 0. Surprises (read these first)

1. **Every descriptor has `requires = []`** (all 26 `plugins/vendor/*/pulsar-plugin.toml`),
   yet the plugins' crates depend on each other (section 3). Disabling
   `pulsar.meshes` while `pulsar.lights` stays enabled is allowed by `resolve`,
   although `lights_component` and the meshes feature crates depend on each
   other's api crates. The descriptor `requires` is today documentation nobody
   checks against Cargo.
2. **Many plugin submissions are not gated.** `AssetComponentRegistration`,
   `ThumbnailRendererRegistration`, `LinkedScriptLanguage` (Blueprint plugin),
   every reflection and SceneDB registration (`EngineClassRegistration`,
   `ComponentMethodRegistration`, `UiPropertyEditorHint`,
   `GpuMirrorRegistration`, `HandleLedgerRegistration`, ...) have no `origin`.
   Only `WorldComponentRegistration` (and, by class name, its ticks, events and
   unfinished reports) and the asset loaders are gated among the derive-made
   ones.
3. **The derive and attribute macros submit most plugin registrations**, not
   hand-written `inventory::submit!`. `#[register_world_component]`,
   `#[derive(SceneStore)]`, `engine_class`, `component_methods` emit
   `EngineClassRegistration`, `WorldComponentRegistration`, `GpuMirror/Clear`,
   `HandleLedger`, `ComponentTick/Event` in the plugin's crate. "Delete the
   scattered `inventory::submit!` sites" therefore only removes the
   hand-written ones (about 170 textual sites in plugins, section 1); the macro
   output needs a design decision (open question Q1).
4. **Unknown origins count as enabled.** `pulsar_plugins::origin_enabled`
   returns `true` when the origin package is in no descriptor
   (`crates/core/pulsar_plugins/src/lib.rs:468`), and `plugin_of` returns `None`.
   A typo, a helper crate, or `plugins/trait_editor` / `crates/editor/plugin_typescript`
   (no descriptors) is silently "the engine's". The only guard is the textual
   test `a_plugin_registers_only_from_its_modules`
   (`plugins/installed/tests/installed_set.rs:205`), which checks files under
   `plugins/vendor` that mention `origin!()`.
5. **`FeatureRegistrar::consumes` is used by exactly one feature (`post`).**
   `ContractUse` (`helio-feature-api/src/feature.rs`) is collected by
   `FeatureSet::register_into`, but only `post/feature/src/feature.rs:21-22` and
   Helio's own test call `consumes`, and nothing in `crates/core` or
   `crates/editor` reads the returned list. Phase 3 "link Helio buffer contracts to
   their provider plugin" has no data to link today.
6. **An api crate carries statics and `inventory::submit!`.**
   `plugins/vendor/materials/api` (`helio-mats`) submits `HandleLedgerRegistration`,
   `GpuMirrorRegistration`, `GpuClearRegistration` (`src/instance.rs:295,364,371`)
   and holds `static ACTIVE_GRAPHS: OnceLock<RwLock<..>>`
   (`src/radiant/graph_registry.rs:60`). `lights/api/src/settings.rs:18` has
   `pub static SHADOWS: Group`. The planned "no statics in api crates" test
   fails on today's tree, so it starts with an allow list that only shrinks.
7. **Core still names plugin crates.** Cargo edges from core to plugin crates:
   `engine`, `level_migrate`, `pulsar_package`, `scene_inventory` -> `installed_plugins`;
   `pulsar_game` -> `input_plugin`; `pulsar_package` -> `blueprint_editor_plugin`;
   `scene_inventory` -> `physics_plugin`, `input_plugin`; `ui_common` and
   `pulsar_physics` -> `skeletal_assets` (a Plugin_SKM crate). This is #1605's
   scope, but the catalog layering (section 4) must not make it worse.
8. **Four plugin repos are outside the workspace** (`exclude` in the root
   `Cargo.toml`: `blueprint_editor`, `code_editor`, `matter_editor`,
   `table_editor`) but are linked through path dependencies from
   `plugins/installed`. The issue's migration of an editor-only plugin
   ("suggest `table_editor`, which also brings it into the workspace") means
   removing it from `exclude` and adding `workspace = true` dependencies.
9. **`decals` is a poor "object kind with editor" proof.** Its editor crate
   (`plugins/vendor/decals/editor/src/lib.rs`) is identity only and submits
   nothing; all 7 direct submissions are in `decals_component`. Prefer `post`
   (component + feature + editor with `CreateEntry` and `EnvironmentListing`)
   as the Phase 1 object-kind pilot; `decals` becomes the second migration.
10. **Four plugin submodules are pinned to a non-`main` ref** per
    `git submodule status`: `input_plugin`, `matter_editor`, `physics_plugin`,
    `ui_editor` (all at `origin/rewrite/p17-cleanup`). `just check-submodule-pins`
    will reject them on main unless listed in `.github/submodule-pin-exceptions.txt`
    (not read: **UNVERIFIED**). Phase 1 pilots must not touch them first.
11. **`std::fs` is more widespread than the issue says.** My count
    (`grep -rn "std::fs::"` over `crates/` and `plugins/` excluding `ui`, `renderer`,
    `external`, `third-party`) is 1333 lines in 275 files, against the issue's
    663 lines in 148. The scoping differs (mine includes tests and counts every
    textual match); the A5 worker must define the count it shrinks.
    Pulsar has no root `clippy.toml` (Helio has one).
12. **`pulsar_plugins` is already close to dependency-light** (deps: `inventory`,
    `serde`, `toml`, `tracing`). Keep it that way: the catalog cannot live there
    because every registry it must read sits above it (section 4).

## 1. Registration matrix

"Submitters" are the crates that submit, from `grep -rn "submit!"` over `crates/`
and `plugins/` (textual sites; macros add more). "Readers" are the files that
iterate. "Summary?" asks whether a stable id, label, category and origin are
available now without reading plugin-private data: **yes** (a field exists),
**derive** (computable from fields), **no** (needs a new field).

### 1.1 Plugin identity

| Type | Owner | Submitters | Readers | Gate | Summary? |
|---|---|---|---|---|---|
| `InstalledPlugin { descriptor }` | `pulsar_plugins` (lib.rs:148) | `installed!` macro, one per plugin's first runtime (or editor) module | `pulsar_plugins::installed()` (raw iter, lib.rs:215) | n/a (it is the gate's source) | yes (descriptor id, name, description) |

### 1.2 Plugin-gated registrations (implement `Registration`, read via `registered`)

Submitting plugins from the textual counts; `lights` etc. are plugin dirs under
`plugins/vendor`. The origin is the submitting crate's `CARGO_PKG_NAME`.

| Type | Owner crate | Submitters (count) | Readers | Summary? |
|---|---|---|---|---|
| `RenderFeatureRegistration { features, configure }` | `engine_backend` (`.../helio_renderer/render_features.rs:10`) | decals, fog, foliage, gi, lens, lights, materials, meshes, particles, portals, post, sky, sprites, voxel, water (15, one each) | `render_features.rs:32,40` (`plugin_features`, `configure`) | derive (feature ids from `FeatureSet::ids`, no label or category) |
| `ViewOverscanRegistration` | `engine_backend` (same file:49) | lens | `render_features.rs:68` | no |
| `EditorLinesRegistration { name }` | `engine_backend` (same file:83) | splines | `render_features.rs:101` | yes (`name`) |
| `SceneRowsRegistration { register_columns, derivation }` | `engine_backend/src/scene/helio_bridge.rs:185` | decals, fog, foliage, lens, particles, post, sky, sprites, water (9) | `helio_bridge.rs:201,272` | no (no name) |
| `ObjectJoinRegistration { name }` | `helio_bridge.rs:83` | lights, meshes | `helio_bridge.rs:119,253` | yes (`name`) |
| `SpaceProducerRegistration { name }` | `helio_bridge.rs:460` | portals | `helio_bridge.rs:507` | yes (`name`) |
| `ContentGeometryRegistration` | `engine_backend/.../interaction.rs:786` | lights, meshes (plus one engine-owned) | `interaction.rs:775,820,1025` | no |
| `ViewIconRegistration` | `interaction.rs:974` | lights | `interaction.rs:985` | no |
| `RenderHostPartRegistration` | `engine_backend/.../host_parts.rs:74` | meshes | `host_parts.rs:85` | no |
| `AnimatedContentRegistration` | `engine_backend/.../animated_content.rs:30` | foliage x2, meshes x2, particles, water | `animated_content.rs:64,97` | no |
| `LevelSingletonRegistration { class_name }` | `engine_backend/src/scene/level_rules.rs:53` | foliage, sky | `level_rules.rs:62` | yes (`class_name`) |
| `AssetEventSource` (replaced `ComponentEventsRegistration`) | `engine_backend/src/scene/asset_event_sources.rs` | skm_editor (animation graph kind), input_plugin (input mapping kind) | `asset_event_sources.rs` (`registered::<AssetEventSource>`, gated by origin) | yes (by kind; see COMPONENT_EVENT_SOURCES_PLAN.md) |
| `TickPhaseRegistration` | `engine_backend/src/scene/game_hooks.rs:35` | skm_editor | `game_hooks.rs:45` | no |
| `ContentReportRegistration` | `game_hooks.rs:59` | meshes | `game_hooks.rs:69` | no |
| `ImporterRegistration` | `asset_import/src/importer.rs:97` | meshes (plus engine-owned in `asset_import`, `ui_file_manager`) | `importer.rs:106` | derive (importer id) |
| `ProjectSettingsRegistration` | `pulsar_settings/src/project/mod.rs:16` | meshes | `project/mod.rs:28` | no |
| `SettingsGroupRegistration` | `pulsar_settings/src/project/rendering.rs:26` | foliage, gi, lights, portals, voxel (5) | `rendering.rs:40` | derive (group key) |
| `RecordMigrationRegistration` | `pulsar_class/src/records.rs:58` | meshes x2, skm_editor | `records.rs:98,122,141,225` | no |
| `ScenePayloadRegistration` | `pulsar_world_registry/src/scene_payloads.rs:16` | voxel | `scene_payloads.rs:58,69` | no |
| `SceneSubsystemRegistration { name }` | `pulsar_world_registry/src/scene_subsystems.rs:13` | meshes, voxel | `scene_subsystems.rs:32` | yes (`name`) |
| `AssetLoaderRegistration { kind }` | `helio_component/src/asset_component.rs:46` | materials | `asset_component.rs:93`; installed with a per-load `origin_enabled` check (:60-66) | yes (`kind`) |
| `AssetReloadRegistration` | `asset_component.rs:112` | helio_component (engine), materials x2, meshes | `asset_component.rs:123` | no |
| `GroundMaterialNames` | `helio_component/src/components/ground_materials.rs:26` | voxel | `ground_materials.rs:36,41` | no |
| `MovabilityRegistration` | `helio_component/src/components/movability.rs:68` | helio_component, lights, meshes | `movability.rs:90` | no |
| `SkinnedMeshAccess` / `SkeletalPoseAccess` | `helio_component/src/skinning.rs:49,91` | meshes / skm_editor | `skinning.rs:59,101` (`.next()`: first wins) | no |
| `TextureBindingRegistration` | `helio_component/src/texture_assets.rs:265` | decals, sprites | `texture_assets.rs:288` | no |
| `PluginEditorProvider { create }` | `plugin_manager/src/builtin.rs:137` | asset_viewer, blueprint_editor, code_editor, input_plugin, materials, matter_editor, physics_plugin, render_bps, skm_editor, table_editor, ui_editor (11) | `builtin.rs:172` (`BuiltinEditorRegistry::register_linked`) | yes (`provider_id()` on the created provider) |
| Level-editor extension points (13 types via `extension_point!`): `ObjectIconRegistration`, `ToolModeRegistration`, `CreateEntry`, `EnvironmentPreset`, `EnvironmentListing`, `LevelComponentSection`, `SaveHook`, `EditorData`, `Interaction`, `SelectionFollowUp`, `PropertyFollowUp`, `CameraFraming`, `AiToolNamespace`; plus `DebugOverlay` (`extend/viewport.rs:53`) | `ui_level_editor/src/extend/mod.rs:465` | `CreateEntry` x21 (3 engine-owned in `ui_level_editor`, the rest in fog, foliage, lights x7, meshes x4, post, sky, sprites, water), `EnvironmentListing` x6, `EnvironmentPreset` x3 (lights), `ToolModeRegistration` x4 (foliage, splines, voxel x2), `ObjectIconRegistration` (lights, meshes), `LevelComponentSection` (foliage, sky), `SaveHook`/`Interaction`/`PropertyFollowUp`/`CameraFraming` (voxel), `SelectionFollowUp`/`AiToolNamespace` (splines), `EditorData` (foliage), `DebugOverlay` (portals) | `extend/mod.rs` (`sorted`, `create_entry`, `environment_preset`, ...), `extend/viewport.rs:57` | `CreateEntry`: yes (`id`, labels); the rest: partial (`order`) |

### 1.3 Gated by another mechanism (G\*)

| Type | Owner | Submitters | Readers | How gated |
|---|---|---|---|---|
| `WorldComponentRegistration { class_name, origin, ... }` | `pulsar_world_registry/src/registration.rs:30` | macro `#[register_world_component]` / `engine_class` in every component crate; engine-owned in `engine_backend`, `pulsar_game`, `pulsar_script_object_model` | `pulsar_world_registry/src/runtime.rs` (`OWN`) (OWN list, `Gated`, `origin_enabled(r.origin)`) | origin filter inside the runtime table. Summary: yes (`class_name`, category from `EngineClassRegistration`) |
| `ComponentTickRegistration`, `ComponentEventRegistration`, `UnfinishedComponentRegistration` | `pulsar_world_registry/src/component_events.rs` (`ComponentTickRegistration` has since been removed), `unfinished.rs:14` | macros; input_plugin, physics_plugin | `runtime.rs` (`OWN`), gated by `class_enabled(class_name)` (all registrations of the class must be enabled) | by class name through the world registration's origin. Summary: derive (class name) |

### 1.4 Reflection and SceneDB registrations (macro-submitted; no origin; ungated)

These are registered per type by derives. They cannot name the submitting plugin
today. Readers are the shared registries (reflection, SceneDB), which are also
copy-attached across DLLs (`runtime.rs` modules, `PLUGIN_SYSTEM.md`).

| Type | Owner | Submitters (textual) | Readers | Summary? |
|---|---|---|---|---|
| `EngineClassRegistration { name, category }` | `pulsar_reflection/src/registry.rs:26` | macro, every `EngineClass` | `registry.rs`, `runtime.rs:105` | yes (name, category) but no origin |
| `ComponentMethodRegistration { class_name }` | `registry.rs:37` | decals, lens, splines + macro, `pulsar_game`, `pulsar_world_registry`, `pulsar_script_object_model` | `engine_class_derive/src/derive_engine_class.rs:463` (raw iter inside generated code) | derive |
| `RuntimeTypeRegistration` | `pulsar_reflection/src/runtime_registry.rs:25` | 14 (reflection x6, `pulsar_script_object_model` x5, `pulsar_world_registry`, `ui_level_editor`, voxel) | `runtime_registry.rs` | derive |
| `TypeMethodRegistration`, `DynMethodRegistration`, `ConversionRegistration`, `EnumVariantDocs`, `ScenePropsApplierRegistration`, `TypeRendererRegistration` | `pulsar_reflection` (`methods.rs:276`, `dyn_registry.rs:65`, `conversions.rs:28`, `lib.rs:303,353`, `type_renderer.rs:101`) | reflection and derives | `runtime.rs` `Registrations` (attach list) | no |
| `UiPropertyEditorHint` | `pulsar_reflection/src/lib.rs:291` | `ui_common` x3, `helio_component`, voxel x2 | `helio_component/src/components/reflected_list.rs:25` (raw), `ui_common` | no |
| `GpuMirrorRegistration`, `GpuClearRegistration`, `VarLenReleaseRegistration`, `HandleLedgerRegistration`, `WorldMethodRegistration` | **SceneDB** (git dep, rev `017252c`: `gpu/world_mirror.rs:706,868,891`, `handle_ledger.rs:193`, `component_methods.rs:65`) | 19 each of Mirror/Clear (derive and hand-written in decals, fog, foliage, lens, lights, materials, meshes x2, particles, post, sky, sprites, water, `pulsar_scene_model` x4, `pulsar_physics`); `HandleLedger` x4 (decals, materials, skm_editor, sprites) | SceneDB `world_mirror.rs:727-771`, `handle_ledger.rs:200` | no (key is a component id) |

### 1.5 Ungated plugin submissions into engine-defined types (must be gated)

| Type | Owner | Plugin submitters | Reader | Why it matters |
|---|---|---|---|---|
| `AssetComponentRegistration` | `helio_component/src/asset_component.rs:20` | meshes | `asset_component.rs:24` (raw) | disabled meshes still maps asset kinds to components |
| `ThumbnailRendererRegistration { extension }` | `ui_common/src/asset_thumbnails.rs:14` | meshes x2 (`meshes/editor/src/thumbnails.rs`) | `asset_thumbnails.rs:20` (raw) | disabled meshes still renders `.mesh` thumbnails |
| `LinkedScriptLanguage { create }` | `plugin_editor_api/src/scripting.rs:155` | blueprint_editor, plus engine-owned `plugin_editor_api` and `plugin_typescript` | `scripting.rs:162` (raw), used by `pulsar_package` and the language registry | disabled Blueprints still compile |
| `PhysicsBehavior`, `EventSpec` | `physics_plugin/src/behavior.rs:84`, `physics_events.rs:45` | physics_plugin only (6 behaviors) | `behavior.rs:90`, `physics_events.rs:121` (raw, `LazyLock`) | plugin-internal extension points; fine until another plugin extends physics, then they need the gate |

### 1.6 Engine-owned or non-plugin registrations

| Type | Owner | Submitters | Readers | Note |
|---|---|---|---|---|
| `LinkedEditorProvider` | `plugin_manager/src/builtin.rs:125` | `plugin_typescript`, `plugins/trait_editor` (and docs in `plugin_manager`) | `builtin.rs:169` (raw) | two "plugins" with no descriptor; they must get one or stay engine-owned, explicitly |
| `SpaceDefiner`, `MotionGate` | `pulsar_scene_model/src/frames.rs:72`, `motion.rs:24` | `engine_backend` x2, `pulsar_scene_model` x3 / `helio_component`, `pulsar_world_registry` | `frames.rs:100,127,140`, `runtime.rs:54,118` | engine-owned; listed in `scene_inventory::WORLD_STATE_SITES` |
| `NativeRegistration`, `NativeProvider`, `GenericProvider`, `ComponentRegistration`, `ComponentProvider`, `ValueTypeRegistration`, `ValueOpsRegistration`, `EventValueCodecRegistration` | `pulsar_script_vm/src/native.rs:425-441`, `types.rs:556-1120` | `pulsar_game` x6, `pulsar_macros` x2 (the `#[blueprint]` macro, so every `pulsar_std` node), `pulsar_script_math`, `pulsar_world_registry`, `pulsar_std` | `native.rs:692-704`, `types.rs:878-926` | engine-owned until #1605(f) moves Blueprint nodes into plugins |
| `WindowRegistrant` | `window_manager/src/registry.rs:13` | `ui_gen_macros` | `window_manager/src/lib.rs:37` | engine-owned |
| `InventoryEntry` (AI tools) | `toolbelt/crates/tool_registry` | `tool_registry_macros`; consumers `ui_level_editor/src/ai/tools`, `blueprint_editor/src/ai_tools.rs`, code_editor, `agent_chat_tools` | `inventory_support.rs:100,111` | plugin AI tools are partly through this ungated list and partly `AiToolNamespace` (gated) |
| `MacroActionBuilder` | `wgpui/src/action.rs:285` | gpui macros | wgpui | UI framework; out of scope |

### 1.7 Registries that are not `inventory`

| Registry | Owner | Fed by | Note |
|---|---|---|---|
| `NodeRegistry` / `FeatureSet` / `FeatureRegistrar` | `helio-feature-api` (`registry.rs:464`, `feature.rs:34,125`) | `RenderFeatureRegistration::features()` through `plugin_features()` (flattens to one `FeatureSet`) | `NodeRegistry` stores `NodeDescriptor`s keyed by `kind`; **no feature id on a node** (`FeatureRegistrar::node` calls `registry.register(descriptor)`). `Feature::id()` is the stable feature id. |
| `BufferContract<R>` | `helio-core/src/scene_input.rs:24` | consts in plugin api and feature crates | key + row type only; no version field. Keys found in plugins: decals `decals`; fog `global_fog_media, local_fog_media, volumetric_fog_settings`; foliage `foliage_interactors, foliage_layers, foliage_types, foliage_wind`; lens `camera_lenses, lens_elements`; lights `billboard_instances`; materials `materials`; meshes `render_groups, static_objects`; particles `corona_emitters`; portals `portal_projection_counts, portal_views, portals`; post `camera_postprocess, post_process_volumes`; sky `atmospheres`; sprites `sprite_instances`; water `water_hitboxes, water_volumes` (grep of `BufferContract::new`; may miss derive-generated keys, **UNVERIFIED**). |
| `plugin_editor_api::registrar` (`Plugin`, `PluginBuilder`, `export_plugin_v2!`) | `plugin_editor_api/src/registrar.rs` | no vendored plugin; only `plugin_manager/tests/fixtures/dependency_plugins/*` | sections: files, editors, components, statusbar, subsystems. This is the "v2 builder" the issue says nothing uses. |
| `EditorPlugin*` traits, `export_plugin!`, `PermanentLibrary` | `plugin_editor_api`, `plugin_manager` | DLL plugins and the fixtures | `PluginManager::plugin_details()` (`plugin_manager/src/lib.rs:1007`) aggregates only these |
| `BuiltinEditorRegistry`, `EditorRegistry`, `FileTypeRegistry`, panel restorers (`panel_restorers()`), `asset_import::register_companion`, `thumbnails::register_thumbnail_renderer` | `plugin_manager`, `asset_import`, `engine_fs` | runtime calls | host-owned registries; ungated except through the providers that feed them |

**Summarizability conclusion.** Of about 60 registration types, none has
all four of stable id, label, category and origin without change. Types with a usable id
field: `CreateEntry`, `LevelSingletonRegistration`, `SceneSubsystemRegistration`,
`ObjectJoinRegistration`, `SpaceProducerRegistration`, `EditorLinesRegistration`,
`AssetLoaderRegistration`, `WorldComponentRegistration`, and (through `Feature::id`)
`RenderFeatureRegistration`. The `Contribution` trait (Phase 1b) therefore adds
`summary()` as a required method, and each owner decides its id; types with no
natural id get one added field (`id: &'static str`), which is a breaking change at
the submit sites that Phase 1 rewrites anyway.

## 2. Classification of raw `inventory::iter` paths

Every `inventory::iter` call in `crates/` and `plugins/` (excluding `crates/ui`,
tests, and the `pulsar_plugins::registered` wrapper itself at lib.rs:204).

| Site | Type | Class | Action |
|---|---|---|---|
| `pulsar_plugins/src/lib.rs:215` | `InstalledPlugin` | engine-owned | keep (becomes the catalog's descriptor source) |
| `pulsar_world_registry/src/runtime.rs` | WorldComponent, Tick, Event, Unfinished | engine-owned **runtime attachment** (collects each copy's list for the DLL runtime table; the gate is applied downstream in `OWN`) | keep; summary through the table, never through raw iter |
| `pulsar_scene_model/src/runtime.rs:54,118` | `MotionGate` | engine-owned, runtime attachment | keep |
| `pulsar_scene_model/src/frames.rs:100,127,140` | `SpaceDefiner` | engine-owned | keep ("statically linked plugins only") |
| `pulsar_reflection/src/runtime.rs:106` (`collected`) | 10 reflection types | runtime attachment | keep |
| SceneDB `world_mirror.rs:727-771`, `handle_ledger.rs:200`, `component_methods.rs:139` | Gpu*, HandleLedger, WorldMethod | runtime attachment (SceneDB, external repo) | keep; origin would need a SceneDB change (Q1) |
| `pulsar_script_vm/src/native.rs:692-704`, `types.rs:878-926` | natives, components, value types | engine-owned | keep until #1605(f); then gate through plugin build |
| `window_manager/src/lib.rs:37` | `WindowRegistrant` | engine-owned | keep |
| `toolbelt .../inventory_support.rs:100,111`, test `macro_tests.rs:82` | `InventoryEntry` | engine-owned reader of plugin AI tools | **must be gated** for plugin entries (needs an origin on the entry, a toolbelt change, **UNVERIFIED** how `#[tool]` expands) |
| `plugin_manager/src/builtin.rs:169` | `LinkedEditorProvider` | engine-owned (typescript, trait editor) | keep, but give both a descriptor or label them engine |
| `plugin_editor_api/src/scripting.rs:162` | `LinkedScriptLanguage` | **plugin registration that must be gated** (blueprint_editor) | add `origin`, read through `registered` |
| `helio_component/src/asset_component.rs:24` | `AssetComponentRegistration` | **plugin registration that must be gated** (meshes) | add `origin`, read through `registered` |
| `helio_component/src/asset_component.rs:60` | `AssetLoaderRegistration` | plugin registration, gate applied per load (:63) | keep, or move to `registered` at install time and re-check |
| `ui_common/src/asset_thumbnails.rs:20` | `ThumbnailRendererRegistration` | **plugin registration that must be gated** (meshes) | add `origin`; note: registered once into `engine_fs::thumbnails`, so re-gating on project switch needs the generation counter |
| `helio_component/src/components/reflected_list.rs:25` | `UiPropertyEditorHint` | engine-owned lookup (reflection) | keep |
| `engine_class_derive/src/derive_engine_class.rs:463` | `ComponentMethodRegistration` | macro-generated, class-scoped | keep |
| `physics_plugin/src/behavior.rs:90`, `physics_events.rs:121` | `PhysicsBehavior`, `EventSpec` | plugin-internal extension point | keep until a second plugin registers; then gate |
| `scene_inventory/src/linked.rs:61` | Gpu*, VarLen | test-only | keep |
| `plugins/vendor/foliage/component/src/lib.rs:382`, `lights/component/src/lib.rs:189,194`, `portals/component/src/lib.rs:107`, `sky/component/src/lib.rs:262`, `splines/component/src/lib.rs:181`, `lens/component/src/component.rs:3881`, `voxel/component/tests/voxel_component_schema.rs:104` | Level singleton, ObjectJoin, SpaceProducer, EditorLines, UiPropertyEditorHint | **test-only** (all inside `#[cfg(test)]`; checked at the cited lines: assertions that the plugin registered itself) | keep; these tests also pin the `origin`-less-registration contract and move to catalog assertions in Phase 1/1b |
| `pulsar_reflection/tests`, `engine_backend/tests/script_ref_survival.rs`, `pulsar_world_registry/tests/*`, `pulsar_script_object_model/src/test_support.rs` | various | test-only | keep |

Raw sites that matter for Phase 1b: the four "must be gated" rows and `InventoryEntry`.

## 3. Plugin-to-plugin dependencies and contracts

Method: parsed every `Cargo.toml` under `plugins/vendor/<plugin>/` (excluding
examples, web/android demos, snapshot, fixtures), mapped package names to their
plugin directory, and listed edges between plugins in `[dependencies]` (N),
`[dev-dependencies]` (D). Descriptor `requires` for all of them: `[]`. Crate names
are package names (`helio-light-api` is in `lights`, `helio-mats` in `materials`,
`helio-mesh-api` in `meshes`).
"Contract" is what the crate edge appears to consume; I read the crate names,
not each use site, so the column is **crate-level evidence** and the buffer-key
level is **UNVERIFIED** (only `post` declares `consumes`; see surprise 5).

### 3.1 Normal-dependency edges (plugin level, a DAG)

| Consumer plugin | Provider plugin | Via (consumer crate => provider crate) | Contract consumed (from crate role) |
|---|---|---|---|
| asset_viewer | materials | `asset_viewer_plugin` => `helio-mats`, `materials_component` | material component types |
| asset_viewer | meshes | `asset_viewer_plugin` => `meshes_component` | mesh component types |
| decals | materials | `helio-pass-decal` => `helio-mats` | material table buffer |
| gi | lights | `helio-pass-gi` => `helio-light-api` | light rows |
| gi | materials | `helio-pass-gi` => `helio-mats` | material table |
| gi | meshes | `helio-pass-gi` => `helio-mesh-api` | static object rows |
| fog | lights | `helio-pass-volumetric-fog` => `helio-light-api` | light rows |
| lens | lights | `helio-pass-flare` => `helio-light-api` | light rows |
| lights | materials | `helio-pass-deferred-light` => `helio-mats` | material table |
| meshes | foliage | `helio-pass-mesh-rays` => `helio-foliage-api` | foliage ground (meshes marked `foliage_ground` answer placement's ground queries by ray query) |
| meshes | lights | `helio-asset-compat`, `helio-mesh-host`, forward-lit, gbuffer, object-batch, shadow, shadow-dirty, transparent, vg-shade => `helio-light-api` | light rows |
| meshes | materials | asset-compat, mesh-host, passes, `meshes_component` => `helio-mats` | material table, material instance |
| meshes | skm_editor | `meshes_component` => `skeletal_assets` | skeleton and skinning asset formats |
| particles | meshes | `helio-pass-corona` => `helio-mesh-api` | mesh rows |
| physics_plugin | skm_editor | `physics_plugin` => `skeletal_assets` | skeleton asset format |
| portals | materials, meshes | `helio-pass-portal-instances` => `helio-mats`, `helio-mesh-api`, `helio-pass-gbuffer`; `helio-pass-portal-cull` => `helio-mesh-api` | material table, mesh rows, gbuffer pass |
| sky | lights | `helio-pass-sky` => `helio-light-api` | light rows |
| sprites | materials | `helio-pass-sprite-batch` => `helio-mats` | material table |
| voxel | foliage, gi, lights, materials, water | `helio-pass-voxel-planet` => `helio-foliage-api`, `helio-gi-api`, `helio-light-api`, `helio-mats`, `helio-water-api` | foliage ground, GI probe interface, lights, materials, water |
| water | foliage, lights, materials, meshes | `helio-pass-water-sim` => `helio-foliage-api`, `helio-light-api`, `helio-pass-deferred-light`, `helio-mats`, `helio-pass-gbuffer`, `-indirect-dispatch`, `-object-batch`, `-occlusion-cull`; `water_component` => `helio-foliage-api` | foliage ground, lights, materials, mesh/culling passes |

Reading from the graph: `materials`, `lights` (-> materials), `meshes` (-> lights,
materials, skm) and `skm_editor` form the lower layers; `voxel` and `water` are
the highest. `water` and `voxel` depend on another plugin's **pass crates**
(`helio-pass-deferred-light`, `-gbuffer`, `-object-batch`) and not only on api
crates, which contradicts the issue's rule "other plugins depend only on a
plugin's `api` crate" (the pass crates are `feature` role crates). The root-crate
leaf rule should be written as: other plugins depend only on a plugin's `api`
crate; today `water -> lights/meshes` and `voxel -> fog/foliage/post/sky` break it
(section 3.2).

### 3.2 Dev-dependency edges and cycles

`[dev-dependencies]` add the reverse direction and make Cargo-level cycles:
`lights_component` => `meshes_component` (D), `materials_component` =>
`meshes_component` (D), `sprites_component` => `meshes_component` (D),
`foliage_component` => `helio-pass-sky` (D), `water_component` => `foliage_component`,
`lights_component`, `meshes_component` (D), `voxel_component` => `fog_component`,
`foliage_component`, `lights_component`, `post_component`, `sky_component` (D),
and the pass crates' dev edges (`helio-pass-gi` => `helio-mesh-host`, etc.).
Normal edges alone form a DAG; the dev edges are test-only. A root crate that
re-exports its api and component crates will turn some of these dev edges into
normal edges if a root imports another plugin's root; the rule "roots are leaves"
prevents that, so the plugin tests that use another plugin's component move to a
workspace-level test crate (`plugins/installed/tests` already does this).

### 3.3 Edges not captured by crates

- **Registry edges.** `voxel_component` uses `engine_backend` registration types
  (`RenderFeatureRegistration` etc.), as do all component crates; these are
  plugin-to-engine edges and stay (they are what `build` sections replace).
- **Class-name edges.** Components call each other by class name through the
  registries (e.g. `CreateEntry.id` is "so a plugin can use another's entry
  without linking it", `ui_level_editor/src/extend/mod.rs:115`). These are
  runtime contracts with no Cargo edge. **UNVERIFIED** how many exist; Phase 3
  should enumerate them with a grep for `create_entry(` and class-name string
  constants. As built: `cargo repo-check plugins` finds them, and
  `architecture/plugin-access-allowed.txt` lists those with no contract yet.
- **Settings groups** (`SettingsGroupRegistration`) are read across plugins by
  key (`pulsar_settings::project::rendering::groups()`); **UNVERIFIED** per key.

### 3.4 Declared vs actual

`requires` is empty everywhere, so `resolve`'s requirement pull-in and drop
logic (`pulsar_plugins/src/lib.rs:308`) never fires for real plugins; its tests
(`pulsar_plugins/src/tests.rs`, 148 lines) use synthetic descriptors. Phase 3's
`provides` and `requires` therefore must be **seeded from this table**, and a CI
test must compare descriptor `requires` against the Cargo plugin graph (normal
edges) so they cannot drift again.

## 4. Crate and layer map; where the catalog lives

### 4.1 Dependencies that decide it (read from the Cargo manifests)

```
pulsar_plugins   (leaf: inventory, serde, toml, tracing)
   ^
   | used by: engine_backend, helio_component, pulsar_world_registry, pulsar_settings,
   |          pulsar_class, asset_import, engine_state, plugin_manager,
   |          ui_level_editor, every plugin component/editor crate
plugin_editor_api (SDK; gpui)    <- plugin_manager, ui_level_editor, ui_plugin_manager,
                                    ui_core, asset_import, pulsar_package, engine
plugin_manager (host; gpui, plugin_editor_api, pulsar_plugins, pulsar_world_registry)
engine_backend -> helio_component, pulsar_world_registry, pulsar_settings, pulsar_class,
                  engine_fs, pulsar_plugins        (does NOT depend on plugin_manager)
ui_level_editor -> engine_backend, plugin_manager, plugin_editor_api, ...
ui_plugin_manager -> engine_backend, plugin_manager, plugin_editor_api
ui_core -> ui_level_editor, ui_plugin_manager, plugin_manager, asset_import, ...
engine (binary) -> ui_core, installed_plugins, plugin_manager, engine_backend
```

### 4.2 Why not in `plugin_manager`

The catalog must read registries owned by `engine_backend` (features, scene rows,
level rules), `helio_component`, `pulsar_world_registry`, `pulsar_settings`,
`pulsar_class`, `asset_import` and, for the editor, **`ui_level_editor`**
(13 extension points). `ui_level_editor` depends on `plugin_manager`, so the
catalog in `plugin_manager` is a dependency cycle for the editor half, and for
the runtime half it would make the DLL loader depend on the renderer crate
(`plugin_manager` today depends on neither `engine_backend` nor Helio).

### 4.3 Recommendation

1. **`pulsar_plugins` (stays a leaf, grows by data only).** Add:
   - `trait Contribution: Registration { fn summary(&self) -> Summary }`,
     `struct Summary { id: Cow<'static, str>, label: Cow<'static, str>, category: &'static str }`
     (the contribution kind: `"feature"`, `"create_entry"`, ...), and `origin()`.
     No registry types.
   - `enum OriginKind { Plugin(&'static PluginDescriptor), Engine, Unknown }` and
     `classify(origin)`, replacing the silent `true` in `origin_enabled` for the
     catalog (the gate's behaviour for `Unknown` stays "counts", but the catalog
     reports it with provenance; a strict-mode test fails on `Unknown`).
   - `provides` / `requires` contract ids and optionality in `PluginDescriptor`
     (Phase 3), with pure resolution and named errors. Still serde/toml only.
   - the root-crate descriptor fields (Phase 1).
2. **Owner crates export their own summaries.** Each registry owner adds a
   function `fn contributions() -> Vec<Entry>` next to its registry (`engine_backend`,
   `helio_component`, `pulsar_world_registry`, `pulsar_settings`, `pulsar_class`,
   `asset_import`, `plugin_manager` for editor providers and DLL plugins,
   `ui_level_editor::extend` for extension points, `helio-feature-api` for the
   feature-to-node map). Typed capability registries stay with their owners; the
   owners depend on `pulsar_plugins` only.
3. **New host crate `plugin_catalog`** (suggest `crates/core/plugin_catalog`, a
   workspace member beside `installed_plugins`' pattern): depends on
   `pulsar_plugins`, the runtime owners above, and with an `editor` feature on
   `plugin_manager` and `ui_level_editor`. It joins descriptors, enabled state
   (`Resolution`), modules, and the owners' `Entry`s into one `CatalogSnapshot`
   with provenance for unknown origins. A game build links it without `editor`
   (named activation errors need only `pulsar_plugins`; the diagnostics view
   needs the snapshot). `ui_plugin_manager` consumes the snapshot (Extensions
   viewer); `engine` and tests build it. The catalog depends on no plugin crate.
4. **`plugin_manager`** keeps DLL loading, `PluginDetails`, editor providers and
   dependency load order; it contributes DLL plugins to the catalog through the
   same entry type. `plugin_features()` stays in `engine_backend` for graph
   building (as the issue says).

Alternative considered: put the catalog in `ui_plugin_manager`. It already
depends on `engine_backend` and `plugin_manager` (but not `ui_level_editor`), so
it would add that edge; rejected because the runtime/game half needs the catalog
without gpui and tests need it headless.

### 4.4 Plugin root crate vs `plugin_editor_api::PluginBuilder`

`plugin_editor_api` pulls in gpui (`Cargo.toml` deps via `ui`), so a
runtime-only root crate cannot import it. Recommended split, to settle in Phase 1:

- `pulsar_plugins::PluginBuilder` (dependency-light): holds the plugin id,
  descriptor, and a typed store (`TypeId -> Vec<Box<dyn Any + Send + Sync>>`) of
  contributions, each tagged with the plugin id (origin = plugin id, not package).
  Owners add **extension traits** on it (`engine_backend` adds `render()`,
  `scene()`, ...; `pulsar_settings` adds `settings()`; `ui_level_editor` adds
  `level_editor()` under `editor`). Typed registries stay with their owners; the
  builder only stores; the catalog counts.
- The existing `plugin_editor_api::PluginBuilder` becomes the **DLL-facing**
  editor builder (`files`, `editors`, `components`, `statusbar`, `subsystems`),
  fed from the same root `build_editor` behind the `editor` feature. Either rename
  it or make it an extension on the dependency-light builder (decision Q2).

## 5. Open questions (need a decision before Phase 1)

- **Q1 (macro-submitted registrations).** Options: (a) keep derive output as
  link-time `inventory` but have it carry `origin!()` (needs `engine_class_derive`,
  `pulsar_reflection` and SceneDB (external repo) changes) and let `build` assert
  that the listed types are registered; (b) derive emits a `register(&mut Builder)`
  fn that `build` calls (no link-time discovery; the registries in SceneDB and
  reflection get fed by builder calls, which breaks the DLL attach path unless
  rebuilt). The audit recommends (a) for Phase 1 and (b) after Phase 4. The issue's
  goal "no `use installed_plugins as _`" is only met for hand-written registrations
  under (a); the derive-made ones still need the crate linked (it is, via the
  root).
- **Q2.** One `PluginBuilder` or two (section 4.4)?
- **Q3.** Is `origin` still a per-registration field after the root crate exists?
  The builder can stamp it, so the field disappears from submit sites and
  `registered::<T>()` becomes `catalog::contributions::<T>()`. Recommend yes,
  removed in Phase 1 for migrated plugins; the gate keeps accepting the field for
  unmigrated ones until Phase 1 completes for all 26.
- **Q4.** Plugins without descriptors that submit registrations:
  `plugins/trait_editor`, `crates/editor/plugin_typescript`. Give them
  descriptors (they are editor tools like `table_editor`) or declare them engine.

## 6. The plan

Principles carried from the issue: one stable plugin identity (descriptor id);
summaries derived from real registrations; typed registries stay with their
owners; static and dynamic meet at the catalog; validate before publishing;
`.trait.json` roles stay distinct from the plugin contract. Process rules are the
backlog rules in `.agents/BACKLOG_DISPATCH_PLAN.md` (branch `backlog/<id>`, draft
PR, plugin repos first, update docs, shrink-only lists).

Workers are named as in the dispatch plan. Each phase lists write scope,
tasks, acceptance and what it deletes.

### Phase 0 (this document, A0)

Done when this file merges. It is the audit the later phases cite.

### Phase 1: root crates and ownership (A1)

Write scope: `pulsar_plugins`, `plugin_editor_api`, `plugin_manager`
(builder wiring), `plugins/installed`, two plugin repos (their own PRs first),
`.agents/PLUGIN_SYSTEM.md`.

1. **Root crate shape.** One crate per plugin named by the descriptor
   (`modules.root = "<crate>"`; runtime `modules` stay for game linking). Contents:
   `pub fn build(&mut PluginBuilder)` (runtime phase) and, behind feature
   `editor`, `pub fn build_editor(&mut EditorBuilder)`. The root imports the
   plugin's `api`, `component`, `feature`, `editor` crates; the editor crate is an
   optional dependency of the root (`editor = ["dep:<plugin>_editor"]`). Roots are
   leaves: no other crate depends on a root; other plugins import only `api`.
2. **Builder.** Implement `pulsar_plugins::PluginBuilder` (typed store, plugin
   id stamped) and the owner extension traits for the registrations the two pilots
   need (section 4.4). The first cut ships sections for: render features, scene
   rows, settings groups, level-editor entries (`editor`), editor providers
   (`editor`). Other types keep their `inventory` path and the gate until their
   plugin migrates.
3. **Descriptor.** Add `root` module to `[modules]` (parse, validate, keep
   `deny_unknown_fields`); `installing_module` becomes the root. Update the
   `installed_plugins` generator
   (`UPDATE_INSTALLED_PLUGINS=1 cargo test -p installed_plugins --test plugin_contracts installed_set::`)
   so `installed_plugins` depends on each **root** and a new generated
   `build_all(&mut Host)` calls each enabled root's `build` in dependency order.
   `engine` drops `use installed_plugins as _` only after all 26 are migrated
   (until then both paths exist; it is the end of Phase 1, not the start).
4. **Pilots.** Editor-only: `table_editor` (also brought into the workspace:
   remove it from root `Cargo.toml` `exclude`, switch its manifest to
   `workspace = true` dependencies; PR in Plugin_DBTable first). Object kind:
   `post` (component, feature, editor with `CreateEntry` and
   `EnvironmentListing`, 6 direct submissions) instead of `decals` (section 0.9);
   `decals` follows as the third migration to prove a no-editor-registration kind.
   Each pilot's `build` lists every registration; the scattered `inventory::submit!`
   sites are deleted in the same change (hand-written ones; derive output per Q1).
5. **Docs.** `.agents/PLUGIN_SYSTEM.md` gets a "Plugin root crate" section with
   one fully commented example (the `post` root), and `.agents/CRATES.md`
   "plugins/vendor" gets the root column.

Acceptance: `cargo test -p pulsar_plugins -p installed_plugins` (the generator
check, `a_plugin_registers_only_from_its_modules` updated to roots, `absent_plugins`
for post and table_editor: disabled plugin has no features, entries or editor);
`cargo check -p post_plugin` style per touched crate; a runtime-only check that
`cargo tree -p <pilot root> --no-default-features` has no `gpui`.

### Phase 1b: the catalog (A2)

Write scope: `pulsar_plugins`, `helio-feature-api` (Helio PR first), the owner
crates listed in 4.3, new `plugin_catalog`.

1. **Feature-to-node map.** `FeatureRegistrar::node` records the feature id on
   every node it adds; `NodeRegistry` exposes `nodes_of(feature)` and
   `feature_of(kind)`. Same for `prepare`/`finish`/`scene_derivation` counts.
2. **`Contribution` trait** (section 4.3) implemented for every registration type
   in the 1.2 table, adding the missing `id` fields; `summary()` is derived from
   the fields, never a second list. Types in 1.4 get summaries through the
   catalog's origin join only after Q1 (a) lands; until then they are counted as
   "unattributed reflection registrations" with a number, not hidden.
3. **Gate the four ungated rows** of section 2 (`AssetComponentRegistration`,
   `ThumbnailRendererRegistration`, `LinkedScriptLanguage`, plugin `InventoryEntry`)
   with `origin` and `registered`.
4. **`plugin_catalog` crate** with `CatalogSnapshot`: descriptors, enabled state,
   modules, contributions by owner plugin, engine-owned contributions labelled
   as the engine's, and unknown origins reported with provenance
   (`classify` -> `OriginKind::Unknown { package }`), not guessed from names.
   `plugin_features()` stays for graph building; the UI reads the snapshot.
5. **Strict mode test:** with every plugin linked, no registration has
   `OriginKind::Unknown` unless listed in a shrink-only allow list
   (`plugin_catalog/allowed_unknown_origins.txt`: `plugin_typescript`, `trait_editor`
   at first, per Q4).

Acceptance: renderer fixture from the issue: one plugin with several features and
nodes, the catalog reports the feature-to-node map and the graph builds with the
same node ids; disabled-plugin fixture: every registration from its modules
filtered, project data diagnosable. Commands: `cargo test -p plugin_catalog -p
helio-feature-api -p pulsar_plugins`; the rendering rule applies
(`helio-architecture` skill, four-part report) because `helio-feature-api` and
renderer registration change.

### Phase 2: Extensions viewer on the catalog (A8, first half)

Write scope: `ui_plugin_manager`. Extensions reads `CatalogSnapshot`: features
with their nodes and passes, settings, editors, importers and the rest under the
owning plugin. Delete the Renderer tab (`RegistryView::Renderer`,
`load_renderer_features`, `screen.rs:19,68,304,348`) and `render_renderer_workspace`.
Engine-owned contributions are labelled. Counts, filters, dependencies and enabled
state come from one snapshot. Acceptance: a headless snapshot test (the crate
already builds a headless suite in `plugin_manager` dev-deps; **UNVERIFIED** for
`ui_plugin_manager`) and a manual check recorded in the PR.

### Phase 3: provided and required contracts (A8, second half)

Write scope: `pulsar_plugins` (descriptors, resolution), the 26 descriptors (each
in its plugin repo PR), `plugin_catalog`, `helio-feature-api`, feature crates.

1. Descriptor fields: `provides = [{ id, kind }]`, `requires = [{ id, optional }]`
   with contract ids such as `pulsar.lights.light_rows`, `pulsar.materials.table`
   (names follow section 3.1; the buffer keys in 1.7 are the first provided
   contracts). **No version ranges** until Phase 4 (review change 1).
2. Activation resolves required contracts against enabled providers; failure
   names consumer, contract and provider
   (`plugin pulsar.meshes needs contract pulsar.lights.light_rows, provided by
   pulsar.lights, which the project disables`). An absent optional contract is
   recorded as such, not an error.
3. Fix surprise 5: every feature calls `consumes` (or the registrar derives it
   from the pass `scene_buffers`), and the catalog links each `ContractUse` to the
   provider plugin through `provides`.
4. Seed `requires` from section 3.1 (normal edges); add the CI test that descriptor
   `requires` equals the Cargo plugin graph (normal edges), so they cannot drift.
5. Fixtures from the issue: missing, disabled, and (stub) incompatible provider
   each produce a named activation error.

### Phase 4: binary plugins (A10)

Write scope: `plugin_editor_api`, `plugin_manager`, `pulsar_package`, CI.
From #1547: contract versions and automatic layout fingerprints (size, alignment,
field hash) checked at load; DLL plugins expose the same root `build` over the FFI
(the existing `_plugin_manifest` export carries the descriptor; `_plugin_create`
returns the builder result); dual build (cdylib and static through the same
`build`; `physics_plugin` has a `builtin` feature); bundling first-party plugins
into a few DLLs; `replaces =` manifest decision (logged); CI running
`plugin_dependencies` and `world_component_plugins`; and the **no-statics test for
api crates and `helio-feature-api`** with the allow list from surprise 6
(`materials/api`, `lights/api`), shrink-only. Known limits (no unload, matching
rustc) stay documented.

### Phase 5: component class API (A9)

Write scope: `plugin_editor_api`, `pulsar_scene_model` attachments,
`pulsar_world_registry`, `ui_level_editor` inspector, `pulsar.character` plugin
(new repo). From #1534: `p.components().class::<T>(ClassSpec { requires, systems,
gpu, presentation })`; `requires` auto-attach as component-instance entities
(`pulsar_scene_model::attachments`) with the loader checking the required class
comes from a plugin in `requires`; `Facade` presentation; system registration with
ordering labels replacing per-crate `ComponentTickRegistration` wiring;
`UnresolvedComponent` round-trips through the catalog. Proof: `pulsar.character`
(skeletal, physics, optional input) places in a level, plays, and loads with data
preserved when removed. Note the V2 Phase 2 items already done elsewhere
(per-plugin ledger rows is #1605(e), physics move is #1605(a)); do not redo them.

### Traits, VFS and role work (decided in the issue)

Mapped onto the dispatch waves; each is independent of Phases 1 to 3 except where
noted.

| Step | Wave | Scope | Depends on |
|---|---|---|---|
| **T1: read-only VFS mounts** (A4) | 3 (quiet window) | `engine_fs::virtual_fs`: mounts composed with the active provider (`virtual_fs/mod.rs`, `providers/*`); write to a mount fails with a named error; `plugins/<plugin id>/` mount per enabled plugin; the file drawer shows it read-only (`ui_file_manager`); built-in traits served from a read-only `pulsar` mount, deleting `builtin_traits::ensure`/`sync_one`/`by_path`-driven re-sync and the drift warnings (`engine_fs/src/builtin_traits.rs`, call sites `blueprint_trait_index.rs:143,261,568,661`, `trait_db.rs:131`); an on-disk `plugins/` folder in a project is reported as a problem | Phase 1b (mount list comes from enabled plugins) |
| **T2: all file IO through `engine_fs`** (A5) | 3, zero other writers | complete missing ops; migrate `std::fs` call sites (count first, section 0.11); add a root `clippy.toml` with `disallowed-methods` for `std::fs` and a shrink-only allow list (the VFS local provider, build scripts, tests); split mechanically by crate group, no two groups share a crate | T1 |
| **T3: role registry** (A6) | 4 | replace `engine_fs::world_roles::ROLES` (4 entries, `world_roles.rs:54`), `WorldSettingsData` role fields (`ui_level_editor/src/core/world_settings_data.rs`), `EngineRole` match arms (`pulsar_game/src/roles.rs`, `scripting/driver.rs`); World Settings picker via level-editor extension points; role lifecycle events (spawned, possession changed, game begin/end) on the Gamma hub | Phase 1b (registry entries are catalog contributions) |
| **T4: implementer sources** (A7) | 4 | `TraitImplementerSource` registration (kind id, scan from VFS paths, binder to callables), origin-gated like the others; Blueprints first (registered by the Blueprint plugin), native components second (from reflection); `BlueprintTraitIndex` becomes one trait index and `TraitImplementer::kind` is the source id; native trait bindings onto `ComponentMethodRegistration`/`MethodMetadata`, checked by `engine_fs::trait_conformance`; one dispatcher (`RuntimeTraits`, today `call_trait_hook` at `pulsar_game/src/scripting/driver.rs:2224`) for Blueprint and native implementers; plugin trait ids namespaced `<plugin id>.<Trait>` with `contractVersion`, the catalog rejecting a trait outside its namespace | T3, Phase 1 |
| **T5: catalog entries and proof** (A8) | 4 | trait definitions, roles, implementer sources and implementers as catalog contributions; cross-plugin trait use declared as `requires` (Phase 3); fixture plugin defines a trait and a role, implements natively; a Blueprint implements it; both dispatch in a game; disabling the plugin leaves "Missing trait" diagnostics | T1, T3, T4, Phase 3 |

Plugin trait definitions are registered from the root `build` and served from the
plugin's `plugins/<id>/` mount (so T1 precedes the trait registration), and the
fixture plugin is the proof for the statics, contract, renderer, disabled-plugin
and trait+role fixtures listed under "Proof" in the issue.

### Order, conflicts and cost

- A0 (this) -> A1 -> A2 -> A3 (#1605, kernel items) -> [quiet] T1 -> T2 -> T3 ->
  T4 -> Phase 2/3/T5 (A8) -> Phase 5 (A9) -> Phase 4 (A10). Phases 1/1b write
  `pulsar_plugins`, `plugin_manager`, `engine_backend` registration files and the
  plugin repos that A3's items also touch; run serially as the dispatch plan says.
- Plugin repo changes go in the plugin repo first (dependency-first merges, pin
  update, `.github/submodule-pin-exceptions.txt`). Do not start with
  `input_plugin`, `matter_editor`, `physics_plugin`, `ui_editor` (section 0.10).
- Per-phase checks name touched crates only; no workspace builds until the
  Phase 1 end-state removal of `use installed_plugins as _`
  (`cargo check --workspace` once, by the coordinator).
- Rendering-adjacent work (Phase 1b `helio-feature-api`, plugin feature crates)
  loads `helio-architecture` and ends with Design, AAA comparison, Deleted,
  Verified.

## 7. Documents to delete

Not deleted by this change; the merge that lands this plan deletes them and
updates links.

| File | What survives | Where |
|---|---|---|
| `.agents/PLUGIN_API_V2.md` | the "sharing types between plugins" analysis (component ids follow type name and layout, not `TypeId`; fallback by-name access) and the dual-build rationale | Phase 4 here; the move-out estimates and pass-crate tiers are superseded by the plugin repo split (p18) and #1605 and are dropped. The "registrar" design (`p.files()`, `p.render()`, ...) is superseded by the root-crate `build` (Phase 1). The Phase 0/1 "as built" notes (manifests, load order, `catch_unwind`) remain true and are recorded in `PLUGIN_SYSTEM.md` ("Manifests and plugin dependencies"). |
| `.agents/PLUGIN_API_V2_REMAINING.md` | open items map to Phases 1 to 5 and the dispatch plan; "Plugin Manager window details page" is done; "stop `ui_core`/`scene_inventory` naming plugin crates" is #1605(b) | Phase 5/#1605 |

References to update when deleting: `.agents/PLUGIN_SYSTEM.md` (last paragraph
cites `PLUGIN_API_V2.md`), `AGENTS.md` quick index (no row today; add one for this
plan), the `#1532` family of issues (closed into #1608).

## 8. Unverified or not read

- Whether the 26 `plugins/vendor` descriptors and the `plugins/trait_editor` /
  `plugin_typescript` crates are the complete plugin set (no descriptor under
  `plugins/vendor/*` was missing: all 26 directories have one).
- Buffer-key-level contracts across each plugin edge (section 3.1 is crate
  evidence). Class-name and settings-key edges (3.3) are not enumerated.
- Which registrations the derive macros emit exactly, beyond the textual
  `submit!` sites and the names in `engine_class_derive/src/lib.rs` (read only at
  the cited lines). The textual count (about 170 hand-written sites in plugins) is
  a grep, not a parse; macro expansion adds more.
- SceneDB (external git dep) was read at the local checkout of the pinned rev
  only for its `collect!`/`iter` sites.
- `.github/submodule-pin-exceptions.txt`, CI workflows, and whether
  `ui_plugin_manager` has a headless test harness.
- The `std::fs` count methodology (section 0.11).
- How `toolbelt`'s `#[tool]` macro expands and whether it can carry an origin.
- DLL-plugin behaviour (origin gating "statically linked plugins only" per
  `scene_inventory::WORLD_STATE_SITES`); the Phase 4 design for DLLs is not
  audited beyond `PLUGIN_SYSTEM.md`.
- No `cargo` command was run (per the brief); no claim here is a build result.

## 9. Phase 0 review (p19, 2026-11-09)

The audit above was checked against the code when phase 1 was built on it. What it got
wrong or left open, fixed here rather than in place so the original reading stays visible:

- **Section 4.2 (the catalog cannot live in `plugin_manager`).** True only if the catalog
  reads each registry. Phase 1 inverts it: every registration type lists itself as a
  `pulsar_plugins::ContributionSource` (`registration!`), so the catalog reads one
  `inventory` list of sources and names no registry type. `plugin_manager::catalog`
  therefore depends on `pulsar_plugins` alone, with no cycle through `ui_level_editor` and no
  renderer dependency, and no new host crate is needed. `plugin_manager` keeps the dynamic
  loader, so phase 4 joins DLL plugins in the same place. A game needs no snapshot (named
  activation errors are `pulsar_plugins::resolve`'s); if one ever does, the snapshot's join
  moves into `pulsar_plugins` unchanged, since it needs no dependency.
- **Section 4.3 (`Contribution: Registration`, owners export `contributions()` functions).**
  Built the other way round: `Registration: Contribution`, and `registration!(T)` is the
  only way to declare a registration type, so no type can be registered without being a
  catalog source. No owner writes a list function.
- **Surprise 3 and Q1 (macro output).** The only macro output that is a plugin contribution
  with a gate is `WorldComponentRegistration`. It now comes from the root (below). The rest
  (reflection `EngineClassRegistration`, method tables, SceneDB GPU-mirror, clear and ledger
  hooks) are type attachments: metadata of one type, inert while that type's class is not
  registered. They stay link-time `inventory` with no origin; giving them one needs SceneDB
  and reflection (external repos) to change and buys no gating.
- **Surprise 10.** The four pins were not off `main`: each was an ancestor of its repo's
  main (`submodule-pins.sh check` passes); main had moved on by merge commits.
- **Section 1.2.** `RenderFeatureRegistration` has 15 plugin submitters (as listed);
  `ContentGeometryRegistration`'s lights submitter is a test (`lights/component/tests/
  icon_picking.rs`), not production.
- **Section 6, phase 1 shape.** Built differently, by decision (#1608 review points 3 and 6):
  no `PluginBuilder`, no `build_all(&mut Host)`, and `[modules]` removed rather than kept
  beside `root` (two paths otherwise). All 26 plugins plus the two below moved at once; the
  pilots' order (post, table_editor first) did not apply.
- **Section 7.** Done in p19: both `PLUGIN_API_V2*.md` are deleted and their references
  (`PLUGIN_SYSTEM.md`, the `AGENTS.md` index) point here.

### Changes made to the backlog branches this phase builds on

- `Plugin_Voxel` `backlog/p2-voxel-foliage-tests` (`e751386`) branched before the B0
  call-site change, so its `feature/tests/presets.rs` still named `Preset::Hlfs`, which
  B0's Helio no longer has. The p19 voxel branch puts B0's `119f04d` ("Update
  presets.rs", authorship kept) on top of it.
- `AssetChangedRegistration` (wave 0's animation dependency reload hook) was a raw
  `Registration` impl; it is now a `Contribution` (`game.asset_changed`, a `name` id) like
  every other registration type, and the animation root submits it.
- B0 (Helio#393 item 3) moved the HLFS pipelines out of `Preset::ALL`; the engine's
  pass-list test (`pulsar_game/tests/plugin_pass_lists.rs`) now also dumps every
  registered lighting model's pipelines (`Preset::Model`), so HLFS stays in the snapshot.

## 10. Decisions on Q1-Q4 (p19)

How others do it, and why this shape: Bevy's `Plugin::build(&mut App)` puts every
registration of a plugin in one function, but registers reflection types explicitly
(`app.register_type::<T>()`) and runs in one binary. Unreal splits a plugin into modules
by role (`Runtime`, `Editor`) named in its `.uplugin`; each module's `StartupModule`
registers its own things, and the descriptor, not code, decides what a packaged game
links. IntelliJ lists extensions per extension point, each with its plugin descriptor.
Ours takes Unreal's descriptor and enablement, Bevy's one place per plugin (the root
crate, its `editor` feature in place of an editor module), and IntelliJ's per-point
listing for the catalog. It scales with registration types (one source each) and plugins
(one root each); the catalog snapshot is built on demand (opening the Extensions viewer,
a test), never per frame.

- **Q1: option (a), sharpened.** Link-time `inventory` stays (no builder before binary
  plugins, review point 3). Of the macro output, the gated contribution
  (`WorldComponentRegistration`) is no longer submitted at the type: `#[world_component]`
  defines the class (an associated `PULSAR_WORLD_COMPONENT`) and the root submits it with
  `pulsar_world_registry::submit_world_component!`, so its origin is the root and the root
  lists it. `installed_set::every_world_component_a_plugin_defines_is_registered_by_its_root`
  is the assertion that the root registers every class its crates define.
  `#[register_world_component]` (submit at the type) is for engine types and emits an
  engine origin; a test fails on it in `plugins/vendor`. Type attachments stay as they are
  (section 9).
- **Q2: no builder in phase 1.** The root crate is a module of `inventory::submit!` blocks
  (`src/lib.rs` docs listing everything, `src/runtime.rs`, `src/editor.rs` behind
  `editor`). Phase 4 turns the same module into one `build(&mut PluginBuilder)`: a
  dependency-light builder in `pulsar_plugins` with owner extension traits, the editor
  sections behind the root's `editor` feature, the DLL-facing `plugin_editor_api` builder
  reduced to an adapter over it. One builder, decided now so phase 4 adds no second path.
- **Q3: `origin` stays a per-registration field** until that builder stamps it (phase 4).
  The root is the only submitter, so every origin is a root; `installed_set` fails on an
  origin from a plugin crate that is not its root, and the catalog reports any other.
- **Q4: both get descriptors, and unknown origins are an error.**
  `plugins/vendor/trait_editor` (`pulsar.trait_editor`) and `plugins/vendor/typescript`
  (`pulsar.typescript`, moved from `crates/editor/plugin_typescript`) are editor-tool
  plugins in the installed set; the engine stopped linking them by name (and its
  `typescript` feature went: a project enables TypeScript like Blueprints). The engine's own
  registrations name `pulsar_plugins::engine_origin!()` (`engine:<package>`;
  `#[register_world_component]` emits it). Any other origin that is no plugin root is
  `Owner::Unknown`: a `CatalogProblem::UnknownOrigin`, an error logged when a project
  opens (`unknown_origins`), and a failing test (`catalog.rs`). It still counts at the gate,
  so a mistake never silently drops a registration.

## 11. Phase 1 and 1b as built (p19)

Branch `rewrite/p19-plugin-catalog` in Pulsar-Native, Helio and every plugin repo, on
Tristan's `backlog/wave0-source-branch-pins` / `backlog/b0-lighting-models`.

- **`pulsar_plugins`** (no new dependency): `PluginDescriptor { root, editor_only }`
  replaced `[modules]`; `owns` and `plugin_of` match the root; `Resolution::runtime_roots`;
  `descriptor(id)`; `Owner`/`owner_of`, `engine_origin!`, `unknown_origins()`.
  `contribution.rs`: `Contribution` (`CATEGORY`, `origin`, `id`, `label`, `children`),
  `Summary`, `ContributionSource`, `contributions()`, `active_contributions()`;
  `registration!(T)` collects a type, implements `Registration` and submits its source.
- **Every registration type implements `Contribution`** (38 types, section 1's 1.2 rows plus
  world classes). Types without a natural key gained a `name`/`id` field.
  `AssetComponentRegistration`, `ThumbnailRendererRegistration` and `LinkedScriptLanguage`
  gained an origin and the gate (section 2's "must be gated" rows; `InventoryEntry` AI tools
  are still ungated: they need a toolbelt change, phase 2 with the viewer). World classes have
  their own source (their registry gates across plugin libraries).
- **Root crates.** The 16 object kinds: `<kind>_plugin` at `plugins/vendor/<kind>/` (the
  editor crates renamed `<kind>_editor`), their integration tests moved to the root's
  `tests/`. Animation: `skeletal_animation_plugin` is now the thin root, its editor moved to
  `skm_editor/editor` (`skeletal_animation_editor`). Physics and input: single crates, every
  registration in `src/registrations.rs`, editor code behind `editor`. Editor tools
  (`editor_only = true`) are their own root. The api crate `helio-mats` keeps its
  `MaterialInstanceComponent` ledger and GPU-mirror hooks (surprise 6): they are type
  attachments, and other kinds create instances (a mesh's slots), so the rows must be
  written whether or not the materials plugin is enabled. Moving them to the materials
  root left meshes with no draw rows without it (`meshes` `scene_join_rows`).
- **Hosts**: `plugins/installed` (generated) depends on the roots, `editor` turning on each
  root's `editor` feature; generated games link the enabled runtime roots without it; host
  tests reach a kind's types through its root.
- **Runtime/editor dependency split**: `plugin_editor_api` defaults to the cook and
  headless scripting contracts only. GPUI, `ui`, `window_manager` and `pulsar_lsp` are
  behind its opt-in `editor` feature, which editor hosts and mixed plugin roots forward.
  Mesh inspector widgets in `meshes_component` are likewise behind that root's `editor`
  feature; the runtime mesh component keeps serialization and rendering without them.
- **Helio** `helio-feature-api`: `NodeRegistry::{feature_of, feature_nodes}`, recorded by
  `FeatureRegistrar::node`.
- **Catalog** `plugin_manager::catalog::PluginCatalog::snapshot()`: plugins (descriptor,
  enabled, modules, contributions, `feature_nodes()`), `engine`, `unknown`, `problems`
  (unknown origins, duplicate ids).
- **Tests**: `installed_set.rs` (generated set; root-only registration; every plugin
  contribution from its root; every `#[world_component]` registered by its root),
  `catalog.rs` (static, renderer and disabled-plugin proofs over a fixture plugin; no unknown
  origin), the `plugin_manager` catalog unit test, `pulsar_plugins`' source and owner tests,
  Helio's `the_registry_records_which_feature_added_each_node`.
- **Deleted**: `[modules]` and `installing_module`, every scattered contribution submit in
  plugin component/editor/api crates, the kind editor crates' unused `<Kind>Plugin`
  `EditorPlugin` identities, `LinkedEditorProvider` use by the two former descriptor-less
  plugins, the engine's `typescript` feature and its `--no-default-features` CI step,
  `PLUGIN_API_V2.md`, `PLUGIN_API_V2_REMAINING.md`. Crates left empty by the move are
  gone: GI's component and editor crates (its root holds the feature set and its
  configuration; GI has no SceneDB component), and the decals', particles' and lens's
  editor crates (no editor UI yet; their roots keep an empty `editor` feature).
- **Unit tests of a plugin's own crates.** `animation_component`'s, `splines_editor`'s and
  `voxel_editor`'s unit tests attach components, so they register the class themselves
  under `#[cfg(test)]`: a test binary of those crates links no root, and a dev-dependency
  on the root would link the editor crate twice. `installed_set` ignores only that form.
- **Not done, with the reason.** The `InventoryEntry` AI tools (toolbelt `#[tool]`) stay
  ungated (a toolbelt change; phase 2). The materials api crate keeps SceneDB's binding
  `Once` (`helio_mats::instance::register_binding`): moving it needs a SceneDB
  binding-registration seam. `pulsar_game` linked `input_plugin` by name for the game
  session's input (`player_input.rs`): done in p20 (section 12, a game-session hook).
  Physics' game build pulled GPUI through `pulsar_reflection_derive`'s dropdown hints: gone in
  p20 (section 12, "A game build without the editor's GPUI").

## 12. A3 as built: the kernel (#1605, p20)

Branch `rewrite/p20-kernel` in Pulsar-Native, Helio and every plugin repository it changed,
cut from `rewrite/p19-plugin-catalog` (merged to main by Pulsar-Native#1613). The rule,
Helio's one level up: core and editor know no kind, subsystem or tool. Section 11's two
leftovers (`pulsar_game` naming `input_plugin`, and physics' game build) are below.

**The layer gate** (built first, so it measures the rest): `architecture/layers.toml` puts each
crate in a layer by directory (`[paths]`): `kernel` (crates/core, crates/editor,
crates/subsystems, profiling), `tool` (git, flamegraph, Mission Control, Fab search, the chat's
providers), `plugin` (plugins/vendor), `host` (the editor binary, plugins/installed, and three
tools that need every plugin: `pulsar_package`, `level_migrate`, `scene_inventory`),
`foundation` (UI, vendored, external, Helio). A kernel crate may use only kernel and foundation
crates, dev dependencies included. `[kinds]` lists every plugin's words (Helio's list plus
physics, animation, input; the frame's words, "directional light" and "post process", left
out). Helio's checker runs it (`just arch`, which is `python
crates/renderer/helio/scripts/architecture/check_layers.py --root .`, and a CI step that
replaced the hand-written "ui_core links plugins by name" checks); the checker gained `--root`,
`[paths]`, `[scan]`, dev-dependency checking and `#[path]` test modules, with Helio's own run
unchanged. Baseline: 56 dependency violations, 132 (file, kind) names. Now: **2** violations and
**32** names, each name with its reason (`architecture/layer-violations.txt`,
`architecture/kind-names.txt`, both shrink-only; `--update` only removes).

**Items** (the issue's checkboxes and its folded issues):
- **(a) Physics** is wholly Plugin_Physics'. `crates/subsystems/pulsar_physics` is gone: its
  `.physasset` schema is the new api crate `physics_api` (data only; the animation plugin's
  editor reads it), its two first-model components (`PhysicsComponent`, `RigidbodyComponent`)
  are the plugin's gated classes (`physics_plugin::legacy`, registered by the root), its
  unused water-query API is deleted, and its material defaults are the `.physmat` model's
  constants. The physics root registers the water hitbox rows through `SceneRowsRegistration`
  with `derivation: None` (rows another kind's join reads). `engine_backend`'s `physics`
  feature (a Rapier thread stepping a test ball, and a query service nothing fed) is deleted
  with its ui_core/ui_level_editor plumbing, and so are
  `PluginManager::register_builtin_{subsystem,component_definitions,component_factories}`.
- **(b) No core crate names a plugin crate.** `pulsar_game` runs the plugins'
  `engine_backend::scene::game_hooks::GameSessionRegistration` (session begin and end,
  possession); the input plugin's root submits it (`runtime::session`), so a game links input
  only when its project enables it. `pulsar_package`, `level_migrate` and `scene_inventory` are
  hosts reaching plugins through `installed_plugins` (the packager's languages behind its
  `scripting` feature, which is `installed_plugins/editor`). `engine_backend` lost
  `helio-mesh-api` (sublevel placements are `pulsar_scene_model::sublevels`, which the portals'
  resolver reads) and `helio-mats` (the texture table's per-device capacity is Helio core's
  `texture_table_capacity`); `helio_component` lost `helio-mats` (`texture_mips` is Helio
  core's) and the lens flare properties (the post plugin's); `ui_common` lost
  `skeletal_assets` (the skeletal reference editors are the animation plugin's, over the
  generic `ui_common::asset_ref_editor::asset_ref_editor`); `pulsar_class`'s table of a
  water field it retired is the water plugin's record migration (`retired_fields`). The
  kernel's tests that are hosts' (render acceptance, virtual geometry, mesh reimport, the
  skeletal property editors, render parity, plugin pass lists, memory over ticks, the random
  world) moved to `plugins/installed/tests`.
- **The four editors** (`blueprint_editor`, `code_editor`, `matter_editor`, `table_editor`) are
  workspace members with `workspace = true` dependencies; their own `[patch]` and `[profile]`
  sections and lock files are gone, and with them the second, git-pinned copies of Pulsar
  crates (the lock had `editor_task_queue` from git).
- **`catch_unwind`**: every `extern "C"` plugin entry catches a panic at the boundary
  (unwinding out of `extern "C"` aborts since Rust 1.81): `_plugin_create` and
  `_plugin_manifest` (already), `_plugin_init_globals` (logged), `_plugin_attach_event_bus`
  (`ATTACH_PANICKED`), `_plugin_attach_world_runtime` and `_plugin_attach_profiler` (a
  refusal). `_plugin_version` builds a constant and needs none.
- **Plugin Manager window**: reloads when `PluginManager::revision()` or the project's enabled
  set (`pulsar_plugins::generation()`) changes; built-in providers' AI tools are listed; a unit
  test covers `plugin_details`.
- **Networking**: the multiuser client and the file sync moved to their one user
  (`ui_multiplayer::net`); the unused git sync, P2P and game network modules are deleted;
  `engine_backend`'s `networking` and `vcs` features are gone.
- **Blueprint nodes per domain**: `pulsar_std` has no kind domains; its two input stubs
  (`on_input_key`, `on_input_action`, which nothing fired) are deleted with the compiler's
  entries. A kind's script API reaches scripts through its component methods.
- **`pulsar_game` freecam, camera selection, view targets**: decided, they stay. Views and
  cameras are frame contracts (the architecture's owner table), as Unreal's view target
  (`APlayerController::SetViewTarget`) and spectator pawn are Engine's.
- **Default project content** is the host's: the editor binary hands over the default level
  and the meshes it references (`engine_state::NewProjectContent`); `engine_backend` no longer
  embeds or copies mesh files, and the starter `Spinner` script names no class.
- **`helio-bake`**: decided, baked lighting is a kind of its own (Helio's gate already lists
  it): its own plugin, like GI. Not moved here (see "Left").
- **Optional editor tools** are crates the editor binary links (`tool` layer) and register
  through `ui_common::editor_tools`: `EditorToolRegistration` (status-bar button and Tools menu
  entry, `menu::OpenEditorTool { id }`), `TitleBarItemRegistration` (git's sync state, with
  auto-fetch), `AccountMenuItemRegistration` (Git Settings), `ProjectOpenedRegistration` (git's
  hook sync on the loading screen, whose step list is now built per load); the chat's
  providers through `agent_chat_core::AgentProviderRegistration`. `ui_core` and the loading
  screen name no tool.
- **`ui_level_editor` as a shell**: it depends on no plugin (its plugin tests moved; the
  default-level generator reaches plugins through the installed set); what still names a kind
  is in the budget with its seam (World Settings' roles: T3; the Materials view toggle; the
  properties' default-collapsed sections).
- **#1606 ledger rows per plugin**: each plugin owns `plugins/vendor/<dir>/ledger.toml`; the
  test checks the engine's ledger and every installed plugin's, and
  `every_row_is_in_its_owners_ledger` puts each row in its owner's file by the facts (a
  class's registering root, a schema's crate, a buffer's producers, a pass crate's and a
  site's directory). 19 plugins hold rows.
- **Pre-existing breaks fixed**: `water-examples` (`coastal_showcase`, and `muskoka_showcase`
  and `oil_rig_night`, which had the same break) use `sky_texture::file_source`;
  `LightComponent`'s emitter disk flag is `disk_enabled`, so the light has one `enabled`.
- **A game build without the editor's GPUI**: the kernel's data crates define no GPUI code.
  `#[derive(Reflectable)]` no longer submits a GPUI-typed dropdown hint per enum: the editor's
  property-editor registry (`ui_common::PROPERTY_EDITOR_REGISTRY`) gives any enum whose type
  info lists its variants the enum dropdown, and any type registered as text-edited
  (`ui_types_common::TextEditedType`, GPUI-free) its line editor, so a data type's crate names
  no editor (as Unreal's details panel picks a widget from the property's reflected type).
  `helio_component` lost `gpui-ce`, `ui`, `prims-gpui` and `plugin_editor_api`
  (`AssetKind` is `ui_types_common`'s): the reflected list editor is
  `ui_common::reflected_list` (the item contract `ReflectedListItem` stays), registered by the
  lens and voxel roots' `editor` registrations, and ground-material lists edit through the
  line editor. `engine_state` lost `gpui-ce` and `window_manager` (`create_window` had no
  caller). The fourteen plugin component crates and physics' root dropped `prims-gpui`
  (physics' is its `editor` feature's).

**Left, with the reason** (nothing is half-moved):
- **#1602 asset categories registered by plugins and #1601 one asset-reference resolver**: a
  design of its own over five asset-kind vocabularies and about fourteen resolvers, which also
  decides how GUID references resolve in a packaged game (today only the editor's file index
  resolves them). It is most of the 32 budget lines.
- **`engine_fs`'s editor half, handed to p21**: the game library's last GPUI path is
  `engine_fs`'s `editor` feature (on by default; `engine_state` and the other kernel crates
  use it), which links `plugin_editor_api`, `plugin_manager` and `pulsar_lsp` for the
  editor-only project index, file-type registry and user-type registry. p21 rebuilds
  `engine_fs` (read-only VFS mounts, engine_fs-only IO), so that split is its design, not a
  p20 patch over code p21 replaces; `cargo tree -p pulsar_game -e normal -i gpui-ce` shows
  only that path.
- **The two dev violations** (`pulsar_game` and `ui_level_editor` -> `installed_plugins`):
  unit tests that drive a plugin's component through crate internals (possession with the
  input plugin, light property edits, level rules over the sky and wind singletons); they need
  kernel fixtures or public seams to move.
- **The baked-lighting plugin**: done in p24 (`pulsar.bake`, Plugin_Bake at
  `plugins/vendor/bake`); the G-buffer's lightmap-UV target became the frame's surface
  channel with a requested payload rather than a contributor's target (the G-buffer is at
  eight targets). Helio's `plugin-migration.md`, "As built, p24", has the design.

## 13. T1-T4 as built (p21)

Branch `rewrite/p21-plugin-traits` in Pulsar-Native and every plugin repository it changed,
cut from main after p20 (fcf5e934). T5 (catalog entries and the fixture plugin) is p22's,
with phase 3. Docs: `.agents/FILESYSTEM.md` and `.agents/TRAITS.md` (rewritten),
`PLUGIN_SYSTEM.md` ("Where a plugin meets the kernel"), `CRATES.md`.

**Owners.** `engine_fs` is the filesystem library and nothing else; traits, the trait index
and roles moved to a new kernel crate, `pulsar_traits` (a filesystem library is not the owner
of gameplay contracts). Callers changed imports only.

**T1, plugin folders** (`engine_fs::virtual_fs::mounts`; reworked before landing on Tristan's
correction, 2026-11-10). A plugin that provides files registers an `engine_fs::FileProvider`
(opt-in, origin-gated, category `fs.file_providers`) and every project shows
`plugins/<plugin id>/` for it; a disabled or absent plugin's folder is gone. The engine calls
the provider's `open` once with a `PluginFolder`, the capability to change that folder (only
`engine_fs` constructs it; it goes to the owner alone), and gets back the folder's
`FolderSource`, which the plugin implements over any source: embedded files (one option,
`embedded_files!`), generated or downloaded data, its own cache. The plugin creates, writes
and deletes files in its folder at runtime and reports each change with
`PluginFolder::changed`, the file event the drawer and the watcher follow; `MemoryFolder` is
the convenience source (embedded files plus `write`/`create_dir_all`/`delete`, reporting
itself). One mechanism: the first draft's static `MountedContent` list is gone. `MountedFs` is
a layer over the active provider (what `virtual_fs::provider()` returns and every free
function goes through): every VFS write, create, append, delete or rename under `plugins/`
fails with `engine_fs::ReadOnlyMount`, whoever calls it, so only the owner's capability
changes a folder, never an origin string a caller supplies. Projects are mounted by
`engine_state::set_project_path` and by the trait index (`TraitIndex::load/rebuild/live` call
`mount_project`). An on-disk `plugins/` folder is shadowed and reported (`mount_problems`:
logged, and a banner in the file drawer). The file drawer (`ui_file_manager`) marks items in
plugin folders read-only (`FileItem::read_only_mount`, a lock and a tooltip, a context menu
with Copy only); the trait editor opens their traits read-only. The VFS free functions now
clone the layer out of its lock before calling it (a provider's events re-entering the VFS
could deadlock on the non-reentrant lock). Unreal: `IPlatformFile` layers and per-plugin
`RegisterMountPoint`, opt-in by `CanContainContent`; Unity: immutable `Packages/<name>`.

**Where a plugin's runtime writes persist, and the rule.** `MemoryFolder` is gone at exit;
`CacheFolder` keeps a plugin's runtime writes per project in `<project>/.pulsar/plugins/<id>/`
(ignored by version control like the rest of `.pulsar/`), written through the project's own
provider (the coordinator suggested `LocalFsProvider`; the project's provider also keeps a
remote project's cache, and `.pulsar/plugins/` is outside the virtual `plugins/`, so the VFS
serves it). A plugin folder is the plugin's content, not the project's: a user who wants to
own or change a file copies it into the project. Sources never block: `FolderSource` answers
from what it holds; a slow fetch runs on the plugin's task and announces its results through
`PluginFolder::changed`; the VFS holds none of its locks while it calls a source (the project
table is released before the folders are asked, and the layer is cloned out of its lock).

**Packaging.** `FileProvider::in_game`: `InGame::Snapshot` (the default) or `InGame::Live`.
The packager (`pulsar_package::package`) activates the project's plugin list and writes
`virtual_fs::plugin_snapshot(project)` (every file of every snapshot folder, at
`plugins/<id>/...`) into the package; a packaged game (`ContentRoot::install` ->
`virtual_fs::serve_packaged_folders`) serves those folders from its content, read-only, and
never asks the plugin, so a shipped game does not depend on where the editor's source got its
files. The engine's own folder is `Live` (its traits are embedded in every binary).

**Requirement handed to p22 and #1601.** A project asset that references a file in
`plugins/<id>/` must survive the plugin being disabled or regenerating that file: give such
references a stable id and a "missing" diagnostic, the way a disabled plugin's World Settings
values and trait references are kept ("Missing trait"). Trait references already do (ids);
asset references wait on #1601's one resolver. The capability prevents accidental writes; it
is no sandbox: a native plugin runs in-process.

**The engine's folder is `plugins/pulsar/`**, provided through the same API (the engine's
`FileProvider`, a `MemoryFolder` of its embedded trait files). Not a top-level `pulsar/`:
one virtual root for everything provided; the folder name is the owner's id and its trait
namespace for every owner alike (`pulsar.GameMode`, `pulsar.lights.<Trait>`); and no second
reserved name at the project root, which collided on a case-insensitive disk with any
project folder named `pulsar` (the TypeScript plugin writes `Pulsar/types/pulsar.d.ts`).

**Built-in traits** are files (`crates/core/pulsar_traits/content/traits/*.trait.json`, the
same contracts as the old table) in the engine's folder at `plugins/pulsar/traits/`.
`builtin_traits` (the Rust table, `ensure`, `sync_one`, `by_path`, the drift warnings, the
adopt-a-hand-authored-file path) is deleted. An old project's copy (`types/traits/*.trait.json`
with a `pulsar.` id) is refused as a reserved-namespace problem, left on disk, and the engine's
folder serves; `assets/examples/voxel_desert`'s four copies are deleted.

**T2, all file IO through `engine_fs`.** Added to `FsProvider`/`virtual_fs`: `append_file`,
`copy`, `open_read` (`ReadSeek`), `open_write` (`FsWriter`, committed by `finish`),
`read_to_string`, `is_file`, `is_dir`, `canonicalize`, `is_symlink`. The root `clippy.toml`
lists `std::fs`'s functions, `File`/`OpenOptions` openers and the disk-asking `Path` methods
as `disallowed-methods`; `[workspace.lints.clippy] disallowed_methods = "deny"`. Allowances
are `#[allow(clippy::disallowed_methods)]` in files listed with their reason in
`architecture/std-fs-allowed.txt`, shrink-only (`engine_fs/tests/std_fs_allow_list.rs`).
**T2 count.** Section 0.11's grep count is replaced by clippy's: with the rule on, `cargo
clippy --workspace` found **827 call sites in 199 files** (Pulsar's crates and plugins; the
grep counted test code and every textual match). Six agents migrated them by crate group (no
two groups shared a crate). After: project files go through `virtual_fs`; files of the
**machine** (the user's config and credentials, logs, Downloads, libgit2's checkout) go
through `engine_fs::LocalFsProvider` by name, the physical layer, so a remote or P2P
project's provider never captures them; **57 files** keep `std::fs` behind a fn-level allow,
listed with reasons (build scripts, proc macros, the engine's own install and per-user dirs,
the OS loader's native libraries, the packager's output, profiling, CI inventories of the
engine's source, Helio-layer format crates that take real paths from tools). Tests and
examples are exempt (example crates carry a nested `clippy.toml`, as do the vendored trees
under `crates/ui`, `crates/external` and `crates/third-party`). Along the way:
`pulsar_plugins` reads no files (the project's plugin list is read by
`engine_state::project_plugins` through the VFS); `FsMetadata` gained `modified_ns` (the local
provider's full-precision mtime) so caches keyed on mtimes keep sub-second precision; the
multiplayer file sync's chunk write at offset 0 now truncates (it left a longer old tail);
crates in the migrated groups that lacked `[lints] workspace = true` gained it.

**The `engine_fs` editor split.** The `editor` feature is deleted. Most of it had no live
caller and is deleted: `EngineFs`, `ProjectScanner`, `AssetOperations`, `templates`,
`AssetIndex`, `UserTypeRegistry` (with `engine_state`'s never-set `user_types` slot and
`ui_core`'s dead type-debugger sync; the type debugger keeps its own `TypeInfo`) and the
second watcher (`watchers::start_watcher`). The live pieces went to their one user:
`thumbnails` -> `ui_common::thumbnails`, `tooling` -> `agent_chat_tools::fs_tools`. The
project file index stays (runtime component crates resolve asset GUIDs through it,
#1601): it gets file types from `engine_fs::FileTypeClassifier` registrations
(`plugin_manager` submits the editor's; its lock test moved there), and its watcher, the
live one, publishes asset updates for kinds plugins register (`engine_fs::AssetChangeKind`:
the animation plugin's files, the materials plugin's images and materials), which the dead
watcher had hard-coded. `cargo tree -p pulsar_game -e normal -i gpui-ce` prints nothing.

**T3, the role registry** (`pulsar_traits::roles`). `RoleRegistration { origin, id, label,
trait_id, setting_key, order, start }` (category `gameplay.roles`); the engine registers its
four with the setting keys levels always used. `ROLES`, `EngineRole`, `RoleSpec`, the
`WorldSettingsData` role fields and match arms are deleted. `WorldSettingsData` keeps the
shell's simulation clock and render pipeline and stores everything else in a flattened
`values` map (unknown keys round-trip: a disabled plugin's settings survive). World Settings
builds one picker per registered role, and renders `ui_level_editor::extend::WorldSettingField`
registrations by kind (toggle, number, vector, asset path): the input plugin registers the
player input mapping and the physics plugin its toggle and gravity, so the shell's input
section and physics rows are deleted (kind names 32 -> 22). `WorldRoles` carries the level's
settings (`setting(key)`); the input plugin reads its own key through
`PossessionContext::roles`. Lifecycle on the Gamma hub (`pulsar_events::builtin`):
`RoleSpawned`, `GameBegan`, `PossessionChanged`, `GameEnded`, published by the driver.

**T4, implementer sources.** `TraitImplementerSource { origin, kind, label, claims, scan,
list }` (category `traits.implementer_sources`). The Blueprint plugin's root registers
Blueprints (`pulsar.blueprints.blueprint`); the Blueprint-format code (which files, what they
declare and provide, `check_blueprint`) moved from the kernel into the plugin
(`features/traits/source.rs`). `pulsar_traits` registers native components
(`pulsar.native.component`) over `NativeTraitImpl` registrations (`implements!`, from a
plugin's root), bound onto `ComponentMethodRegistration` methods and checked by
`conformance::check` with `ProvidedMethod`s from `MethodMetadata` (`native_conformance`).
`BlueprintTraitIndex` became `TraitIndex` (`.pulsar/trait_index.json`, schema 3): it stores
only the project's own files' traits and implementers; mounted traits and listed implementers
are merged at every load, so a disabled plugin's traits vanish ("Missing trait").
`TraitImplementer::kind` is the source kind. Each implementer carries a `Binding`
(`ScriptClass { dir }` or `Component { class }`): the runtime reads no Blueprint.
`RuntimeTraits::dispatch` is the one dispatcher for script handlers and native component
methods; `call_trait_hook` is deleted. Plugin trait ids are `<plugin id>.<Trait>` with
`meta.contractVersion`: a mounted trait outside its owner's namespace or unversioned, and a
project trait in a reserved namespace, are refused as `TraitIndex::problems`.

**Not done, with the reason.**
- T5 (catalog entries for traits, roles, sources and implementers; the fixture plugin; cross-
  plugin `requires`): p22 with phase 3, as planned. Roles, sources, native implementers and
  mounted content are already `Contribution`s, so the catalog lists them by category.
- A packaged game ships no `.pulsar/trait_index.json`, so its classes are `TraitCheck::Unknown`
  (the role binding is trusted, as before when it shipped no Blueprints): shipping derived
  editor data in the pak is the packager's design (#1601, how a packaged game resolves).

**#1681 (the severity audit) carried into p21's homes.** Merged from main before landing; where
p21 moved or deleted the code it patched, the fix moved with it:
- trait assets replaced atomically during an index rebuild (was `engine_fs::blueprint_trait_index`):
  `pulsar_traits::index::replace_file`, shared with the index write;
- the VFS wrappers never call a provider under the read guard: already p21's `layer()` clone;
- provider instances replaced atomically: `agent_chat_core` through `LocalFsProvider::write_file_atomically`
  (machine config, not a project file);
- chats written atomically, ids checked: `chat_storage` through `virtual_fs::write_file_atomically`;
- folder copy never replaces a same-named file: `ui_file_manager::helpers::copy_file_new` through
  `virtual_fs::create_file`; `same_file` canonicalizes through the VFS;
- the owner-only credentials directory (`pulsar_auth::create_private_dir`) and the PIE temp copy's
  drop are real-machine code with their allow;
- `GeneralOperations`' `sqlite3` exit check: the code was dead and is deleted in p21 (nothing
  creates a data table that way).

## 14. Phases 2-5 and T5 as built (p22)

Branch `rewrite/p22-plugin-contracts` in Pulsar-Native, Helio and every plugin repository it
changed, cut from main after p21 (2d97ccfe). Docs: `PLUGIN_SYSTEM.md` (the root build, contracts,
the catalog, component classes), `TRAITS.md` (traits in the catalog).

**The root build** (phase 4's builder, needed first by phase 5). A plugin registers everything from
one function, `pub fn build(p: &mut pulsar_plugins::PluginBuilder)`, which its root names in
`pulsar_plugins::installed!("pulsar-plugin.toml", build)`. The macro carries the descriptor and the
build into whatever links the root; the first read of any registry runs every linked plugin's build
once (providers before the plugins requiring their contracts) into one process-wide store, which
`registered::<T>()` reads with the engine's link-time registrations. `PluginBuilder::add` refuses a
registration naming another origin (Q3: the `origin` field stays, the builder checks it). Owners add
sections as extension traits: `engine_backend::scene::ComponentsBuilder::components()`. The engine's
own registrations stay `inventory::submit!` with `engine_origin!()` (the engine is no plugin and is
always present); `installed_set::every_linked_registration_is_the_engines` fails on a plugin
registration made at link time (`pulsar_plugins::linked_contributions`, a third source field). All 28
roots, the four in-tree plugins and the catalog fixture moved; `submit_world_component!` remains only
for a component crate's own unit tests. Class-scoped attachments with no origin (component events,
unfinished-class reports, physics behaviours, reflection hints) stay at their type.

**Phase 2, the Extensions viewer** (`ui_plugin_manager`). The window reads one
`plugin_manager::CatalogSnapshot` (renamed from `PluginCatalog`; `PluginManager::catalog()` joins the
loaded plugin libraries) through a GPUI-free model (`ui_plugin_manager::model::Extensions`): every
installed plugin and editor tool, every loaded library, and the engine's own registrations as an
`Engine` entry. Each entry shows its contributions by category (a render feature with its nodes and
the buffers it reads, each linked to its provider; settings; editors with their file types, editors
and AI tools; importers; classes; systems; traits...), the contracts it provides and requires with
each requirement's state, who requires it, and every problem that names it (activation and catalog).
Counts, filters (All, Enabled, Disabled, Needs attention), search and enabled state come from the
same snapshot. Deleted: the Renderer tab (`RegistryView`, `load_renderer_features`,
`render_renderer_workspace`), the built-in half of `plugin_details` and `get_builtin_plugins` (linked
providers are their plugin's contributions), `LinkedEditorProvider` (only a test used it; the level
editor is a `PluginEditorProvider` with the engine's origin). Tests: the model's headless tests
(`model.rs`), the catalog's unit tests, `installed/tests/contracts.rs`.

**Phase 3, contracts.** `PluginDescriptor { provides, requires }`: `provides = [{ id, kind, members,
version }]` (kinds `buffer`, `api`, `class`, `trait`; ids namespaced by the provider),
`requires = [{ id, optional, version }]` (a contract id, never a plugin id; `version` pins one, no
ranges). `resolve` pulls in a provider of each required contract the list does not turn off, and
names every failure (`pulsar_plugins::Problem`: `Unprovided`, `ProviderDisabled { by_project }`,
`Incompatible`, `Conflict`, `NotInstalled`); an absent optional contract is
`Resolution::absent_optional`. The activated resolution is kept (`active_resolution`) for the
catalog. Seeded from section 3.1 and the features' reads: every render-data requirement is optional
(a consumer runs on the frame's stand-in, the absent-plugins proof), the asset viewer's are required.
`ContractUse` (surprise 5): every feature calls `FeatureRegistrar::consumes` for each scene buffer its
passes read (Helio: repeats recorded once), the render feature summary lists them (`render.reads`),
and the catalog links each to the plugin whose `buffer` contract covers the key, or to the frame
(`helio_frame_api::FRAME_BUFFERS`, listed by the engine as `render.frame_buffers`). New contract
consts where a key had only a string: `helio_light_api::DIRECTIONAL_LIGHTS_ROW`; meshes' skin, bone
palette, VG instance, suppression and object structure/moved contracts (`SkinVertex` moved to
`helio-mesh-api`, the consumer's api owning the row); the portal chain's two. Tests
(`installed/tests/contracts.rs`): the descriptor's linked-contract providers equal the Cargo plugin
graph (normal edges), `api` members are the provider's packages, every feature read links to a
provider its plugin requires, the missing/disabled/incompatible fixtures
(`tests/fixtures/contracts/*.toml`) and the editor's activation naming a disabled provider.

**T5.** Trait definitions are catalog entries read from each plugin's folder files
(`pulsar_traits::catalog`, `engine_fs::virtual_fs::provided_files` over project-independent sources);
roles and native implementers list the trait they use (`traits.uses`); the catalog reports a use of
another plugin's trait without a requirement of its `trait` contract, and a served trait no contract
declares. `implements!` takes the builder. Fixture `pulsar.test_traits`
(`installed/tests/fixtures/trait_plugin`): a trait, a role, a native implementer; the test dispatches
`greet` to a Blueprint class and to the component through `ScriptDriver::call_trait` (now public), and
disabling the plugin leaves the Blueprint's reference in `unresolved` ("Missing trait").

**Phase 5, component classes.** `p.components().class::<T>(ClassSpec { requires, systems, gpu,
presentation })` (`engine_backend::scene::class_spec`). `requires`: placing the class
(`pulsar_world_registry::place_component`: the editor's Add Component and Create entries, the scripts'
`attach_class`) attaches each required class the object lacks, nested under it; loading never places.
The loader checks each requirement (`required_class`): the required class's plugin must provide it in
a `class` contract the requirer's plugin requires (an optional one whose plugin is absent is skipped
quietly); `class_problems` lists refusals. `systems`: `pulsar_world_registry::systems` (label, after,
before), ordered around the engine's component lifecycles (`COMPONENTS`) each frame by
`tick_live_components`; an absent label orders nothing, a cycle is reported. They replace the input
and physics drivers' hand-written `ComponentTickRegistration`s. `gpu`: the class's source rows and
join (`SceneRowsRegistration`). `presentation: Facade`: the inspector shows one card over the class
and its nested members (each member a section), the component tree one entry. `UnresolvedComponent`
round-trips (the character test). Proof: `plugins/vendor/character` (`pulsar.character`, its own
repository [Plugin_Character](https://github.com/Far-Beyond-Pulsar/Plugin_Character), vendored as a submodule): `CharacterComponent`, a
facade over `SkeletalMeshComponent`, `AnimationComponent`, `CharacterControllerComponent` and,
optionally, `PlayerInputComponent`, whose system `pulsar.character.move` drives the controller after
input and before physics; providers gained `class` contracts (meshes, animation, physics, input).

**Phase 4, binary plugins.** One `build` serves a static and a library build: the crate built as
`cdylib` (a plugin's root, or a bundle crate linking several roots) calls
`pulsar_plugins::export_library!()`, which exports every linked root's descriptor and the
registrations its build made in the library's copy as plain data (`library::FfiLibrary`); the
plugin loader imports it (`plugin_manager::attach::import_plugins`, after attaching the world
crates): descriptors join the installed set (`installed()` grows), registrations the store, each
taken as the host's type of its category when the **layout fingerprints** agree
(`library::fingerprint`: type name, size, alignment, category, `Contribution::VERSION`; an
`Importer` per registration type, from `registration!` and `importer!`). Another layout or an
unknown category is refused by name. Contract versions: `provides.version` and
`requires.version` (exact pins) are resolved at activation (`Incompatible`). Proof:
`plugin_manager/tests/world_component_plugins.rs` `a_library_registers_through_its_root_build`
and `..._built_separately_...` (the fixture library registers a class through its build; the
host imports it), and `pulsar_plugins` unit tests (round trip, a wrong fingerprint, an unknown
category, another export layout). **The `replaces =` decision: no such field.** A contract has one
enabled provider; a replacement plugin provides the same contract ids and the project disables
the original; two enabled providers are a named `Conflict` (OSGi's substitutable exports without
version arbitration; Unreal has no replacement either). **CI** already runs
`plugin_dependencies` and `world_component_plugins`: they are in the `ci` nextest profile's
workspace run (`.config/nextest.toml` filters neither). **No statics in api crates:**
`installed/tests/api_statics.rs` scans every `plugins/vendor/*/api` crate and
`helio-feature-api` for `static`, `thread_local!` and `inventory` collection or submission
outside tests, against `api_statics_allowed.txt` (shrink-only: a stale entry fails): the
materials api's SceneDB type attachments and binding `Once` and its graph registry, and the
lights' `SHADOWS` group (identified by address). **Known limits** (`PLUGIN_SYSTEM.md`, "Plugin
libraries"): never unloaded, same compiler, the fingerprint sees name/size/alignment so a
same-size field reorder must bump `VERSION`, and only the world crates share their state across
copies.

**Left, with the reason.**
- **Bundling the first-party plugins into a few libraries**: the export/import path is built and
  proven, but a render plugin in a library would use its own copy of Helio's process-wide state
  (shader and pipeline caches, the scene derivation registry): Helio has no runtime attach like
  the world crates' (`pulsar_world_registry::runtime`). Bundling the object kinds needs that
  attach first, a Helio design of its own, so they stay linked.
- ~~The DLL editor plugins' own manifests~~: retired (#1735). Every editor library exports its
  root's builds and is resolved by contracts, so `PluginManifest`, its load ordering and the
  `export_plugin_v2!` builder are gone.

**Fixed on the way.** `pulsar_content::is_project_root`: a project is a folder with `Pulsar.toml`
(what opening a project already requires), so `%LOCALAPPDATA%\Pulsar` is no project; the test now
covers it. `scene_inventory`'s ledger: the six standalone-host row schemas (`host_rows`, behind the
lights' and meshes' `host-rows` feature) reach the editor only through the meshes editor's
thumbnail snapshot (`helio_snapshot` over `helio-mesh-host`), so feature unification decides
whether a binary links them: they have rows in their owners' ledgers and an unlinked `host_rows`
row is accepted. The scan now follows key constants (`BufferKey::of(KEY)`, `CONTRACT.key()`,
`.name()`, `.resolve(`), so the reads p22 moved from string literals to the owners' constants stay
in the closure graph (and reads that were already through constants appear); class origins come
from the roots' builds.

**Where this meets #1601/#1602.** A class requirement and a trait use name classes and traits by id,
never asset paths, so neither depends on the resolver; a plugin folder's files referenced from project
assets still wait on #1601's stable ids (section 13).

## 15. p23 as built: the black viewport, the shipped pipelines as a plugin, engine-owned render runtimes

Branch `rewrite/p23-render-runtimes` in Pulsar-Native and Helio, cut from main after Tristan's
render-graph work (541d40a9b, e78e741af). Docs: `.agents/RENDER_RUNTIMES.md` (new),
`RENDER_GRAPH.md`, `EDITOR_TASKS.md`; Helio `docs/architecture/plugin-migration.md` ("As built, p23").

**The black editor viewport (cause, from main's log on a fresh `voxel_planet` copy).** The editor
runs wgpui's device on D3D12; Helio's status screen (the renderer's graph while no pipeline is
assigned, which is how every viewport starts, before its level loads) draws its text with the debug
overlay pass, whose fragment shader ended in `discard;` with no return. DXC rejects a non-void HLSL
function whose end is reachable, so the editor's first renderer build panicked ("Initialize Helio
renderer" failed), the viewport's render loop returned for good, and every viewport stayed black.
Vulkan (Helio's examples, the headless tests) accepts the shader, which is why they drew. Fixed at
its owner (the shader returns after `discard`), and the copied render loop that turned one failed
build into a permanent black viewport is gone (the runtime is `Failed` with its reason in the
Tasks window, and a new output builds it again). Test: `installed_plugins`
`default_pipelines::the_editor_renderer_builds_and_draws_on_every_backend` (Vulkan and D3D12).

Found on the way, also the black screen's neighbours:
- **The pin probe always failed** ("the final output is never written"): routing validation ran on
  the probe's graph, which is a set of nodes with no output. The probe now checks structure only
  (`helio-graph-asset` `Purpose::Probe`).
- **Probed pins dropped the flow pins** of a pass node that built nothing under the probe's config
  (SSR off, GI mesh rays), so a chain graph naming it stopped validating once pins arrived.
- **Project render graphs registered with absolute ids** (`find_by_extension` returns full paths),
  so a level's project-relative id never matched. Ids are project-relative now.
- **Project render graphs registered only when the World Settings panel existed.** The engine
  registers them itself (`pipelines::ensure_project_pipelines`, before a renderer asks) and keeps them
  current ("Render pipeline assets" service); registering never waits for the pin probe, and the
  probe's completion registers wired graphs again.

**The shipped pipelines are a plugin (`pulsar.default_pipelines`, repository
Plugin_DefaultPipelines, vendored at `plugins/vendor/default_pipelines`).** Its `FileProvider`
serves `plugins/pulsar.default_pipelines/` (`Deferred`, `DeferredFxaa`, `Forward`, and each
lighting model's pipeline, the lights' `HLFS` and `HLFS_FXAA`), each made with
`helio_presets::graphs::graph_asset` over the enabled plugins' nodes, and made again when the
plugin set changes. Its `PipelineIdMigration` rewrites Helio's old ids (`helio.deferred`,
`helio.fxaa`, `helio.forward_*`, `helio.deferred_graph`, model pipeline ids) when a level loads,
in the editor and the game; a legacy level that named none migrates to `helio.deferred` and then
to `Deferred.rendergraph`. Requires: none (a kind's nodes join by placement). Helio lost its
built-in registrations, default and golden files.

- **Made, not authored (decided).** A kind's passes join where its feature placed them, so a
  plugin this repository has never heard of joins the shipped pipelines, and the frame's
  structure has one owner (Helio's presets). An authored, fully expanded file could drop an
  absent kind's nodes but never pick up a new one's, and would be a second copy of the
  structure. Deleted with the losing path: `installed_plugins/tests/export_default_graph.rs`
  (the hand-run exporter that wrote the wired default graph into a project); its checks moved
  into `installed_plugins/tests/default_pipelines.rs`.
- **Wired and readable.** With the probe's pins (`pipelines::current_node_registry`) each file
  is the wired form (every pass wired to its inputs, lanes and sections) with its pins recorded
  (`GraphAsset::pins`), so a game validates it without probing; before the probe it is the
  chain form, which builds the same pipeline, and the swap rebuilds no renderer (the
  engine's revisions follow `Validation::build_key`). The render graph editor waits for the
  probe before reading, so it always shows the wired form.
- **Make your own.** The render graph editor opens a plugin folder's file read-only (it names
  the folder) and its Save is **Save a copy to the project**: the graph, edits included, goes
  to `<project>/render_graphs/<Name>.rendergraph` and the editor goes on with the copy; World
  Settings offers it; a level that picks it runs it.
- Found on the way: `render_features::disabled_feature_nodes` and
  `helio_component::install_asset_loaders` iterated `inventory` (link-time registrations only)
  for registration types plugins add through their builder, so a disabled plugin's nodes were
  never recorded absent and the materials plugin's asset loader was never installed; both read
  `pulsar_plugins::all_registered` now.

**The black voxel viewport (second cause, after the D3D12 shader).** Voxel scenes still showed the
UI's background in the editor's viewport while the runtime published frames: TSR's transparency
coverage path wrote its coverage mask into its output's alpha, the tone map forwarded it, and every
frame came out with alpha ~0, which the editor composites by alpha (a game's opaque swapchain and
the RGB-only parity tests did not see it). It reached the editor on 2026-11-06 (water asks every
graph for the reactive mask, the spine's TSR node honours it) and only where TSR runs, which with the
"Automatic" setting was voxel scenes then (every scene since). Fixed at TSR (opaque output; coverage stays in its history), the
alpha contract written in `helio_frame_api::color`, and covered by `installed_plugins/tests/
default_pipelines.rs::every_shipped_pipeline_draws_an_opaque_frame` (every shipped file, with and
without TSR) and `voxel_render_parity` (every editor and game frame opaque).

**Engine-owned render runtimes (`engine_backend::services::render_runtimes`).** One scheduler
service draws every runtime in priority order, each at its output's pace, never waiting on a consumer;
first builds run as pooled tasks, one at a time. States: starting, running, paused, stopped (GPU
resources freed, description kept), lost, failed. Update modes: always, when visible, on demand,
disabled. Outputs: `ui_helio_viewport::SurfaceTarget` (wgpui's triple buffer) and `OffscreenTarget`
(async readback). Origin-tagged: a disabled plugin's runtimes are destroyed. Each runtime is a
threadless persistent task (`editor_task_queue::PersistentTask`) with details the Tasks window's new
**Renderers** view lists. Moved onto it: the level editor's viewport and every split viewport
(visibility from the level editor's tab and each viewport's dock tab: hidden tabs draw nothing), the
render graph editor's preview, PIE and the standalone game's windows (host-driven `DrivenRuntime`s:
listed, pausable). The render-graph pin probe runs on the engine's device
(`RenderRuntimes::device`), not a second one.

**Deleted.** `ui_level_editor` `render_thread.rs` (the copied loop), `init_queue.rs` (its build lane),
`frame_pacer.rs`, the dead `record_frame_diagnostics`; `ui_helio_viewport::FramePacer` and
`wait_for_frame_consumed` with their tests; the preview's raw thread and its
`raw-threads-allowed.txt` line; `engine_state::TypedRendererRegistry` (`renderers_typed.rs`,
`EngineContext::renderers`), `LevelEditorPanel::new_with_window_id`; `pipelines::offer_probe_device`
and the probe's headless device; Helio's built-in pipeline registrations, golden graphs,
`deferred_graph_asset_for`, `template_config(_tsr)`.

**Not moved, with the reason.** The materials graph editor's preview and the SKM editor's viewport
draw editor-specific content (a graph's preview program over a backdrop; bones, x-ray ghosts,
onion skins, ribbons, gizmos) with their own wgpu code on the window's device. Making them Helio
runtimes on private scenes needs those overlays as Helio content (debug-draw or plugin passes) and a
transient material from an unsaved graph; each is a port of its own, proposed as a follow-up session.
Matter's canvas is a 2D painting surface (grid and paint layers), not a scene: it stays a canvas
renderer. `helio-snapshot`'s device-creating `render_snapshot` serves standalone tools only (the
editor's thumbnails use its CPU `render_preview`), so it is a host of its own, not an engine renderer.
