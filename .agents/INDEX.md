# Documentation index

Start with [`../ARCHITECTURE.md`](../ARCHITECTURE.md): one page on how the parts of the engine fit together. This
index lists every document by topic, once. Find your topic here before you read code or start a change.

The mark says what kind of document it is:

- **Ref**: how it works today. If the code disagrees, the document is wrong: fix it in the same change.
- **Built**: written as a plan, now also the description of what was built. Read its "As built" part first.
- **Plan**: not built, or only partly. The document's first lines say what is.
- **Record**: measurements, research or an audit of a given day. Not kept up to date.

Adding a document: check that no document here already covers the topic, start it with what is true today, and add one
line below. When a plan is finished, move what is still true into a Ref and delete the plan. Git keeps the history.

## The engine's foundations

| Document | | What it answers |
|---|---|---|
| [ROADMAP](ROADMAP.md) | Ref | What Pulsar is for, and the principles behind it |
| [CRATES](CRATES.md) | Ref | What every crate and plugin does; layers; submodule pins |
| [ENGINE_LIFECYCLE](ENGINE_LIFECYCLE.md) | Ref | How the editor starts; `EngineContext` and shared state |
| [PLUGIN_SYSTEM](PLUGIN_SYSTEM.md) | Ref | Plugins: descriptor, root crate, registrations, libraries or linked in, a project's own plugins |
| [FILESYSTEM](FILESYSTEM.md) | Ref | `engine_fs::virtual_fs`: local, remote and peer projects, plugin folders, the ban on `std::fs` |
| [DISK_USAGE](DISK_USAGE.md) | Ref | The limit of everything written to disk. Read before adding a cache, log or database |
| [EDITOR_TASKS](EDITOR_TASKS.md) | Ref | Background work: tasks, threads and services. Read before spawning anything |
| [SETTINGS](SETTINGS.md) | Ref | Declaring and reading settings; the settings windows |
| [PROBLEMS](PROBLEMS.md) | Ref | The Problems panel and how to report a finding |

## Scene data and types

| Document | | What it answers |
|---|---|---|
| [SCENE_DATA](SCENE_DATA.md) | Ref | How a scene is stored in SceneDB, who writes, who watches, how it reaches the GPU |
| [ECS](ECS.md) | Ref | SceneDB's `World`: queries, journals, schedule; the lifecycle of components |
| [REFLECTION](REFLECTION.md) | Ref | Runtime type information, `EngineClass` |
| [FRAMES](FRAMES.md) | Built | Objects inside objects, sublevels, portals: how positions are resolved |
| [ASSET_SYSTEM_PLAN](ASSET_SYSTEM_PLAN.md) | Built | Assets as handles: loading, sharing, release |
| [LEVEL_LOADING](LEVEL_LOADING.md) | Ref | Loading a level without blocking. Read before adding any load |
| [LEVEL_STREAMING_PLAN](LEVEL_STREAMING_PLAN.md) | Plan | Objects that leave the world by distance (first phase built) |
| [COLLISION_SOURCES](COLLISION_SOURCES.md) | Ref | The scene's colliders, as every effect reads them |
| [PHYSICS_SHARED_ACCESS_PLAN](PHYSICS_SHARED_ACCESS_PLAN.md) | Plan | Physics writing while others read |
| [COMPONENT_LIFECYCLE_PLAN](COMPONENT_LIFECYCLE_PLAN.md) | Built | The lifecycle in depth: order of calls, script actors, live instances |
| [COMPONENT_EVENT_SOURCES_PLAN](COMPONENT_EVENT_SOURCES_PLAN.md) | Built | Events a component offers because of the assets it names |

## Game code, scripts and gameplay

| Document | | What it answers |
|---|---|---|
| [docs/rust-game-code](../docs/rust-game-code.md) | Ref | For game developers: writing a game in Rust |
| [SCRIPT_LANGUAGES](SCRIPT_LANGUAGES.md) | Ref | How a language becomes a scripting language of the engine |
| [LANGUAGE_PLUGINS_PLAN](LANGUAGE_PLUGINS_PLAN.md) | Built | Language servers and compilers as plugins |
| [TRAITS](TRAITS.md) | Ref | Traits and gameplay roles: what a class can be in a level |
| [GAMEPLAY](GAMEPLAY.md) | Ref | Build & Run, roles becoming actors, the player character, game performance log |
| [GAMEPLAY_FRAMEWORK_PLAN](GAMEPLAY_FRAMEWORK_PLAN.md) | Built | The game loop for Blueprint-only projects: health, score, win, lose, interaction |
| [SAVE_GAMES](SAVE_GAMES.md) | Ref | Saved games, and what a server keeps |
| [NPCS_PLAN](NPCS_PLAN.md) | Built | NPCs: behavior trees, navmesh, senses |
| [ANIMATION](ANIMATION.md) | Ref | Animation assets, graphs, montages, retargeting, runtime |
| [MOCAP](MOCAP.md) | Built | Motion capture |
| [2D_PLAN](2D_PLAN.md) | Built | 2D levels, sprites and the 2D pipeline (tilemaps are not built) |
| [SPRITE_EDITOR](SPRITE_EDITOR.md) | Ref | The sprite editor |

Audio, vehicles, characters, input, particles and the other plugins without a line here are documented in their own
repositories; [CRATES](CRATES.md) links each.

## Multiplayer and editing together

| Document | | What it answers |
|---|---|---|
| [MULTIPLAYER_GAME_PLAN](MULTIPLAYER_GAME_PLAN.md) | Built | Multiplayer in a game: replication, prediction, dedicated servers, zones, browsers, voice. Sections 13 on are what exists |
| [MULTIPLAYER_LOAD_TEST](MULTIPLAYER_LOAD_TEST.md) | Record | Many players on one server, measured |
| [PROJECT_SESSION_PLAN](PROJECT_SESSION_PLAN.md) | Built | Several people in one project in the editor. Section 7.3 is the session today |
| [MULTIUSER_EDITING_PLAN](MULTIUSER_EDITING_PLAN.md) | Built | The mechanism under it: shared documents, text, undo, state sync (sections 14 to 18) |
| [MULTIUSER_EDITING_SPEC](MULTIUSER_EDITING_SPEC.md) | Plan | Older protocol and security detail. The plan above wins |

## Building, running and shipping

| Document | | What it answers |
|---|---|---|
| [BUILD_LESSONS](BUILD_LESSONS.md) | Ref | Why builds broke and what not to do. Read before changing linking, features or CI |
| [CI](CI.md) | Ref | The workflows, what they cost, how to run everything |
| [GAME_CODE_AND_BUILD_PLAN](GAME_CODE_AND_BUILD_PLAN.md) | Built | What the engine generates for a game, and how it builds. Section 8 is what exists |
| [PROJECT_GENERATION_PLAN](PROJECT_GENERATION_PLAN.md) | Built | Who owns which generated file; the SDK copy |
| [QUICK_BUILD_PLAN](QUICK_BUILD_PLAN.md) | Built | When a build can be skipped or reused |
| [COOK_GRAPH_PLAN](COOK_GRAPH_PLAN.md) | Plan | Packing only what a level can reach |
| [PLATFORM_PLUGINS_PLAN](PLATFORM_PLUGINS_PLAN.md) | Plan | Where each target platform stands |
| [HOT_RELOAD](HOT_RELOAD.md) | Ref | Changing a game's Rust code while it runs |
| [LIVE_EDIT](LIVE_EDIT.md) | Ref | Changing the engine's own code while the editor runs |
| [QUIET_LAUNCH](QUIET_LAUNCH.md) | Ref | Starting the editor from a script without taking the focus |
| [MCP](MCP.md) | Ref | The editor as an MCP server: tools, connecting a client |
| [DEPENDENCY_REDUCTION](DEPENDENCY_REDUCTION.md) | Plan | Which dependencies could go, measured on one commit |
| [LEGACY_MARKERS](LEGACY_MARKERS.md) | Record | Code marked legacy, and what to do with it |

## Rendering

The renderer's own documents are in Helio: its
[README](https://github.com/Far-Beyond-Pulsar/Helio#readme) and
[`docs/architecture/`](https://github.com/Far-Beyond-Pulsar/Helio/tree/main/docs/architecture). The skill
`helio-architecture` is required before any rendering change.

| Document | | What it answers |
|---|---|---|
| [RENDER_GRAPH](RENDER_GRAPH.md) | Ref | Render pipelines, `.rendergraph` files, the nodes |
| [RENDER_RUNTIMES](RENDER_RUNTIMES.md) | Ref | Who owns a renderer and when it draws. Read before creating one |
| [RENDER_REGRESSION](RENDER_REGRESSION.md) | Ref | Comparing frames with stored pictures |
| [PIPELINE_AUDIT](PIPELINE_AUDIT.md) | Record | What the Forward pipeline lacks (2026-12-24) |
| [SHADER_LOOP_AUDIT](SHADER_LOOP_AUDIT.md) | Record | Shader loops that can run too long |
| [SKY](SKY.md) | Ref | Sky pictures under the procedural sky |
| [LENS](LENS.md) | Ref | The camera lens |
| [RAY_FOG_PLAN](RAY_FOG_PLAN.md) | Built | Fog seen where light crosses it |
| [MATERIAL_IMPORT](MATERIAL_IMPORT.md) | Ref | Materials from imported models |
| [ASSET_PREPARATION](ASSET_PREPARATION.md) | Ref | Data made from assets in advance (impostors, virtual geometry) |
| [NEURAL_TEXTURE_COMPRESSION_PLAN](NEURAL_TEXTURE_COMPRESSION_PLAN.md) | Record | Why neural texture compression is not built, and rules for packing |

### Memory and textures

| Document | | What it answers |
|---|---|---|
| [MEMORY](MEMORY.md) | Ref | How memory is held and bounded; the Memory Explorer |
| [VRAM](VRAM.md) | Ref | Who owns video memory; the VRAM Map window |
| [RAM_ATTRIBUTION](RAM_ATTRIBUTION.md) | Record | Where the process's memory is, and how to look |
| [TEXTURE_STREAMING_PLAN](TEXTURE_STREAMING_PLAN.md), [NEXT](TEXTURE_STREAMING_NEXT_PLAN.md), [FOLLOWUP](TEXTURE_STREAMING_FOLLOWUP_PLAN.md) | Built | Texture streaming: budget, demand, tiles |

### Meshes, plants and terrain

| Document | | What it answers |
|---|---|---|
| [LOD](LOD.md) | Ref | Authored levels of detail |
| [plans/virtual-geometry](plans/virtual-geometry.md) | Built | Virtual geometry |
| [VG_SHAPE_FIDELITY](VG_SHAPE_FIDELITY.md) | Built | How far a simplified mesh may differ, measured |
| [MESH_INSTANCE_SETS](MESH_INSTANCE_SETS.md) | Ref | One mesh, millions of placements |
| [MESH_INSTANCE_STREAMING_PLAN](MESH_INSTANCE_STREAMING_PLAN.md) | Plan | Streaming those by distance |
| [TERRAIN_CULLING_PLAN](TERRAIN_CULLING_PLAN.md) | Built | Culling large meshes in tiles |
| [MESH_IMPOSTOR_PLAN](MESH_IMPOSTOR_PLAN.md) | Built | Meshes as pictures, far away |
| [IMPOSTOR_HULL_PLAN](IMPOSTOR_HULL_PLAN.md) | Built | Drawing fewer pixels for one (off by default) |
| [INSTANCE_PICKING_PLAN](INSTANCE_PICKING_PLAN.md) | Built | Picking one plant or piece among millions |
| [FOLIAGE_VOLUME_PLAN](FOLIAGE_VOLUME_PLAN.md) | Built | The foliage component |
| [FOLIAGE_STORED_PLAN](FOLIAGE_STORED_PLAN.md) | Built | The foliage file format and how it draws |
| [CLADE_PLAN](CLADE_PLAN.md) | Built | Plants up close, as instanced parts |
| [CLADE_PERF_PLAN](CLADE_PERF_PLAN.md) | Built | What they cost, and how it is bounded |
| [CLADE_EDITOR_PLAN](CLADE_EDITOR_PLAN.md) | Ref | The Clade editor |
| [CLADE_RESEARCH](CLADE_RESEARCH.md) | Record | Published techniques, with sources |
| [VOXEL](VOXEL.md) | Ref | Voxel worlds: pointer to the plugin's own documents, load-in measurements |
| [docs/voxel-system](../docs/voxel-system.md) | Ref | The voxel system as the engine sees it |

## The editor

| Document | | What it answers |
|---|---|---|
| [UI_CRATES](UI_CRATES.md) | Ref | Conventions for editor UI crates |
| [LAYOUT](LAYOUT.md) | Ref | Remembering panels and windows |
| [THEMING](THEMING.md) | Ref | Themes |
| [PANEL_CANVAS](PANEL_CANVAS.md) | Ref | Panels over the viewport |
| [INSPECTOR](INSPECTOR.md) | Ref | Properties panels |
| [KEYBINDINGS](KEYBINDINGS.md) | Ref | Keyboard shortcuts |
| [GRAPH_CANVAS](GRAPH_CANVAS.md) | Ref | The node-graph canvas every graph editor uses |
| [VIEWPORT_CONTROLLER](VIEWPORT_CONTROLLER.md) | Ref | A game controller in the viewport |
| [VR_EDITOR](VR_EDITOR.md) | Ref | VR in the engine and the editors |
| [PROFILER](PROFILER.md) | Ref | The profiler |
| [SCENE_INSPECTOR](SCENE_INSPECTOR.md) | Ref | The SceneDB Inspector window |
| [CODE_EDITOR_AI](CODE_EDITOR_AI.md) | Ref | AI in the code editor and what the chat sees |
| [AGENT_CHAT_COMMANDS](AGENT_CHAT_COMMANDS.md) | Ref | A project's own chat commands |
| [AGENT_CHAT_PERMISSIONS](AGENT_CHAT_PERMISSIONS.md) | Ref | What the chat may do without asking |
| [HIERARCHY_PERF_PLAN](HIERARCHY_PERF_PLAN.md) | Plan | A fast outliner (waves 0 to 3 built) |
| [UI_REFACTOR_PLAN](UI_REFACTOR_PLAN.md) | Plan | A UI frame that costs only what changed |
| [UI_COMPOSITOR_DESIGN](UI_COMPOSITOR_DESIGN.md) | Plan | The compositor thread (built, off by default) |
| [UI_ELEMENT_INVENTORY](UI_ELEMENT_INVENTORY.md) | Plan | The elements that refactor converts |
| [UI_TEST_BASELINE](UI_TEST_BASELINE.md) | Record | Test results before it |

## Finished plans

Kept until what is still true in them has moved to the documents above.
[BACKLOG_DISPATCH_PLAN](BACKLOG_DISPATCH_PLAN.md),
[COMPONENT_RUNTIME_GAPS](COMPONENT_RUNTIME_GAPS.md),
[HELIO_SCENE_API_MIGRATION](HELIO_SCENE_API_MIGRATION.md),
[MERGE_2026-11-25](MERGE_2026-11-25.md),
[PLUGIN_API_REFACTOR_PLAN](PLUGIN_API_REFACTOR_PLAN.md),
[READABILITY_REPORT](READABILITY_REPORT.md),
[SCRIPTING_EPIC](SCRIPTING_EPIC.md),
[SCRIPT_VM_PLAN](SCRIPT_VM_PLAN.md),
[VG_DIAGNOSIS](VG_DIAGNOSIS.md),
[VOXEL_STREAMING](VOXEL_STREAMING.md),
[flamegraph viewer](plans/flamegraph-viewer/PLAN.md),
[layout persistence](plans/layout-persistence/PLAN.md),
[settings rebuild](plans/settings-rebuild/README.md),
[import window](plans/issue-2660-import-window.md),
[mesh bounds picking](plans/issue-705-mesh-bounds-viewport-picking.md),
[reusable viewport](plans/issue-reusable-helio-viewport.md).
