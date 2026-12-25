# Pulsar-Native

A next-generation Rust game engine where the editor is the runtime and the
runtime is the editor. For the full context, see `.agents/`.

## Quick index

| File | What |
|---|---|
| `ARCHITECTURE.md` | Human-oriented tour: layers, plugin model, startup, scene data, one traced editor action |
| `.agents/ROADMAP.md` | Project philosophy, core insights, architecture overview |
| `.agents/CI.md` | CI workflows, cost rules, how to trigger the full cross-platform run |
| `.agents/BUILD_LESSONS.md` | Why these builds went wrong and what not to do: per-image statics, feature unification and the workspace hack, build-script environment leaks, floating git dependencies, hash-named libraries, per-platform linking; the diagnostics that worked. Read before changing linking, features or a CI build |
| `.agents/CRATES.md` | Complete crate layout — core, editor, subsystems, agents, vendored |
| `.agents/ENGINE_LIFECYCLE.md` | InitGraph startup, EngineBackend (no subsystem registry), EngineContext |
| `.agents/PLUGIN_SYSTEM.md` | Project plugins (descriptor, root crate, gate, catalog), how one plugin uses another ("Using another plugin": `component_api!`, contracts, the gate and the cost test) and dynamic DLL plugins (permanent library, SDK, loading), and linked mode (`--features link-plugins`: every plugin in the executable) |
| `.agents/COLLISION_SOURCES.md` | Collision sources: the colliders as every effect reads them (`helio_frame_api::collision`), physics the producer, row layout, effect bits, velocities, how a consumer plugs in with `collision::table`, cost, the audit of collider consumers |
| `.agents/GAME_CODE_AND_BUILD_PLAN.md` | Game code and builds: user Rust in `src/`, `NativeLanguage`, `#[pulsar::class]`, the generated crates of `pulsar_project`, what is not built (reloadable linking), to review. Read before touching Build, Play, packaging or game code |
| `.agents/HOT_RELOAD.md` | Hot reload of a game's Rust code (Build & Run): what is patched and what starts the game again from a save, how a patch is built and loaded, the crates, limits, measurements, `tools/hot_reload`. Read before touching how the engine calls class functions |
| `.agents/LIVE_EDIT.md` | Live edits of the engine's own code (`just live`, `tools/live_edit`): what a running editor takes and what needs a new start, how a function is replaced from outside the process, the differences between Linux and Windows, limits, measurements |
| `.agents/SCRIPT_LANGUAGES.md` | Script languages as built: the `Language` registration, the `ScriptLanguage` contract, the module store and one-language-per-class rule, class markers, the server spec and settings, diagnostics sources, `ModuleBuilder` (what a text language emits modules through) with a worked example, what the VM can and cannot express, plugin layout, testing, the layer gate. Read before adding a language |
| `.agents/PLUGIN_API_REFACTOR_PLAN.md` | The plugin API plan (#1608): the phase 0 audit (registration matrix, raw `inventory` paths, plugin-to-plugin edges), its review, the Q1-Q4 decisions, phases, as built |
| `.agents/COMPONENT_LIFECYCLE_PLAN.md` | The component lifecycle plan: audit of SceneDB `Actor`/`ActorRegistry`, `ComponentTickRegistration` and the script driver, the target (capability registry, `construct`, session scope, physics, Blueprint class instances), decisions, phases P1-P6, risks |
| `.agents/LANGUAGE_PLUGINS_PLAN.md` | The language plugins plan: one `Language` registration (metadata, script compiler, language server), `LanguageServers` + `DiagnosticsStore`, rust-analyzer and typescript-language-server as plugins; audit of `pulsar_lsp`, its consumers and the `class.ts`/`graph_save.json` hardcoding, decisions, phases P1-P6, risks, issues log |
| `.agents/COMPONENT_EVENT_SOURCES_PLAN.md` | The component event sources plan: asset kinds (and reflected properties) declare the Blueprint events a component offers, generic for any plugin; parametric event families, the `On Input Action` node, cache/invalidation and performance budgets, migration of animation and input, phases P0-P6, unverified list |
| `.agents/MATERIAL_IMPORT.md` | Materials from imported models: a graph's texture list (no texture limit) and the row's role textures, how a graph covers (cut-out, blend), what glTF and other formats import, what is not imported |
| `crates/core/pulsar_content/src/asset_ids.rs` | Asset ids in a packaged game: `AssetIdReader` for a plugin whose files carry their own id; the cook ships `.pulsar/asset_ids.json` |
| `.agents/LEVEL_LOADING.md` | Level loading audit: the prepare (worker) / apply (frame thread) split, which paths block, what remains. Read before adding any level, sublevel or asset load |
| `.agents/LEVEL_STREAMING_PLAN.md` | Streaming ordinary objects by distance (phase 1 built, opt in per level): which objects may leave the world (`ClassSpec::streams`), cells, what play changed, what does not stream yet, measurements |
| `.agents/FILESYSTEM.md` | `engine_fs::virtual_fs` — local, remote, P2P providers |
| `.agents/TRAITS.md` | Trait system: ids, `TraitDb`/index, engine role traits, conformance, trait event nodes, plugin API, level roles at runtime |
| `.agents/SETTINGS.md` | Settings: the editor, project and plugin namespaces and who may register each, the Project Settings and Editor Settings windows (three-level tree, measured pages, search), appearance applied live, reading a setting |
| `.agents/PROBLEMS.md` | The Problems panel (tabs, grouped one-line rows, dismiss) and findings: the `pulsar_findings` model and store, who publishes what, how a plugin or render pass reports a finding |
| `.agents/PROFILER.md` | The profiler: recording, the `.pprec` indexed format, the session screen, memory/GPU/headset data sources, budgets and benchmark numbers, what is unverified |
| `.agents/SHADER_LOOP_AUDIT.md` | WGSL loops whose trip count the data decides (a driver reset when one runs long): the sites, what bounds each, risk, what a fix looks like; the traced shadow lookup is the first one fixed |
| `.agents/REFLECTION.md` | Type system — `Reflectable`, `RuntimeTypeInfo`, `EngineClass` |
| `.agents/ECS.md` | SceneDB's archetype ECS — `World`, queries, journals, `Schedule`, actors |
| `.agents/SCENEDB_MIGRATION.md` | Scene data as built: SceneDB ownership, component instances, data flow, observers, renderer, architecture checks |
| `.agents/FRAMES.md` | Parent-relative transforms, GPU hierarchy resolve (as built), and the planned two-tier frame design for sublevels/portals |
| `.agents/SKY.md` | Sky texture layer — equirect panorama under the procedural sky, controls, data flow, CC0 presets fetched by build.rs |
| `.agents/LENS.md` | Camera lens — graph placement, components, element kinds, presets, prescription bank, masks, overscan, user WGSL hook |
| `.agents/LAYOUT.md` | Layout persistence — `.pulsar/layout.json` v2 slots, resolve/validate/commit restore, restorers + dormant tabs, zoom, chrome, pop-outs |
| `.agents/THEMING.md` | Theme JSON schema, syntax highlighting, window backgrounds |
| `.agents/UI_CRATES.md` | UI crate conventions — flat layout, `components/`/`handlers`/`utils` pattern |
| `.agents/UI_REFACTOR_PLAN.md` | The UI framework refactor plan (spec, not built): a frame costs only what changed; measured cost today, retained node tree, compositor thread, estimated frame times, phases, decisions to confirm, how breakage is caught |
| `.agents/UI_ELEMENT_INVENTORY.md` | Every custom element and `canvas` use to convert in the UI refactor: what each reads, side effects, declaration needed, difficulty, test, work groups |
| `.agents/UI_TEST_BASELINE.md` | Results of the framework, component and motion tests and examples before the UI refactor, with commands and coverage gaps |
| `.agents/UI_COMPOSITOR_DESIGN.md` | The compositor thread design (P1 of the UI refactor, not built): who owns surface and renderer, scene handoff, how viewport frames bypass the UI thread, steps with gates, trade-offs to confirm, risks |
| `.agents/PANEL_CANVAS.md` | `ui::panel_canvas`: Panel Canvas slots, RnD (resize and drag) panels, drag/resize handles with window-level tracking; the viewport overlays use it; gallery example |
| `.agents/TEXTURE_STREAMING_PLAN.md` | Texture streaming and quality plan: phases (budget, per-texture mip residency, demand feedback, groups and presets, slots), decisions, the Issues log and the trade-offs awaiting confirmation |
| `.agents/DISK_USAGE.md` | Everything written to disk has a declared limit: `engine_fs::disk_budget`, `CappedLog`, the gate test |
| `.agents/TEXTURE_STREAMING_FOLLOWUP_PLAN.md` | What follows the texture streaming plan |
| `.agents/MEMORY.md` | How memory is held and bounded (`Residency`, texture size cap), settings, and the Mission Control Memory Explorer |
| `.agents/RAM_ATTRIBUTION.md` | Where the editor's process memory is (RAM, not VRAM): the MCP `memory_process` tool, reading write-combined and heap memory, the driver command memory behind wgpu's never-freed encoder pool, the capture burst that grew it to ~1000 encoders, fixes and what is still open |
| `.agents/VRAM.md` | Video memory only: the `services::vram` tracker (allocator reports for allocated, owner scopes stamped at allocation through our wgpu fork for who owns it, claims for used) and the VRAM Map window (pan/zoom treemap by owner or by driver block) |
| `.agents/SCENE_INSPECTOR.md` | The SceneDB Inspector window: how a scene gets listed (`services::scene_directory`), the browser views, how a component becomes typed fields, the hex/binary viewer, how reads avoid blocking the UI and renderer |
| `.agents/LOD.md` | Authored mesh LOD as a camera-dependent asset choice, separate from renderer-internal geometric LOD, and its residency boundary |
| `.agents/MESH_IMPOSTOR_PLAN.md` | The mesh impostor plan (atlas format, GPU compute bake and G-buffer march built; shadows, transitions and streaming not): AAA far representation in `pulsar.meshes`, design note, missing seams, phases with gates, decisions to confirm, the SmartImposter forest demo level |
| `.agents/MESH_INSTANCE_SETS.md` | Mesh instance sets: one `InstancedMeshComponent` draws a mesh from a `.meshinstances` file of up to millions of transforms (byte layout, numpy writer), how they are culled, drawn, shadowed, picked and traced without an object each, limits |
| `.agents/MESH_INSTANCE_STREAMING_PLAN.md` | Streaming mesh instance sets (design, not built): what of a set can leave by distance under the level streaming rules, what that saves on a level of 2.29 million pieces (little: its meshes are used everywhere), steps, gates |
| `.agents/FOLIAGE_STORED_PLAN.md` | Stored foliage (trees, bushes, rocks as packed 16-byte records in a binary file beside the level): what is decided, the file format, the slices and their state, seams that assume one level object per instance |
| `.agents/FOLIAGE_VOLUME_PLAN.md` | The foliage volume plan (V1 built: the class, the v2 reader and the level copy before the first save with it; grass and the rest are design): one `FoliageVolume` component replacing `FoliageComponent` and `StoredFoliageComponent`; audit of the old classes, plant kinds through one registration, cell-level editing with undo over the base file, migration and deletion list, classic near drawer, phases V0-V8, open trade-offs |
| `.agents/CLADE_PLAN.md` | The Clade plan (M0 built except its regression case: harness `helio-clade-build`, baselines, import audit; M1 blocked on USD composition in Solid3D; "As built" first): close-range plants as a skeleton plus instanced twig/leaf prototypes with cooked levels (geometry, opacity-aware simplification, billboard clouds), the `.clade` format and cook (`AssetPreparer`), GPU cull and composed instance fetch, transitions, shadows, wind, lighting matched to impostors, budgets, settings, a species generator and the five missing species, phases M0-M10 with gates, unverified list |
| `.agents/CLADE_RESEARCH.md` | Published techniques for close-range real-geometry foliage (voxel aggregates per cluster, assemblies, stochastic pruning, points/lines, software raster and visibility buffer, ray-traced forests), each with its source, numbers and confirmation status, mapped onto the Clade cook, gate and GPU paths; ranked recommendation for beech's 2.83 M to ~364 k; the first GPU stage-bound test |
| `.agents/VG_SHAPE_FIDELITY.md` | Virtual geometry shape fidelity: the CPU cut-vs-full harness, baseline per mesh class, the card-merge fix, what is open by value |
| `.agents/ASSET_PREPARATION.md` | Preparing assets (impostor atlases, virtual geometry): the `AssetPreparer` registration, the preparation thread and its tasks, what the editor and packaging prepare, what is open. A game prepares nothing. Read before adding anything derived from an asset |
| `.agents/RENDER_GRAPH.md` | Render pipelines: `IntoGraph`, `.rendergraph` assets, the shipped pipelines (`pulsar.default_pipelines` plugin, old-id migration), pin shapes, the `render_bps` plugin |
| `.agents/RENDER_RUNTIMES.md` | Engine-owned Helio renderers: `render_runtimes` service (one scheduler, one device, states, update modes, outputs, host-driven game runtimes), the Tasks window's Renderers view. Read before creating, drawing or presenting a renderer anywhere |
| `.agents/RENDER_REGRESSION.md` | The render regression suite (`tools/render_regress`, `just render-regress`): the plugins' cases (`regression/cases.toml`), stored references and noise-floor tolerances, running it through the GPU lock, reading the report, refreshing references. Every rendering phase's gate |
| `.agents/GRAPH_CANVAS.md` | Shared node-graph canvas in Graphy: `graphy-render` layout/scene/hit-test/draw data, `graphy-render-wgpu` renderer and visual system, `graphy-gpui` interaction engine and profile API |
| `.agents/CODE_EDITOR_AI.md` | Code editor AI: shared editor LLM, Mockaco inline blocks and hunk review, the inline prompt (Ctrl+I), chat-panel buffer tools |
| `.agents/INSPECTOR.md` | Properties panels: one virtualized list, search/collapse, `VirtualRows` for huge values (arrays, lists, layer stacks) |
| `.agents/EDITOR_TASKS.md` | Editor tasks and threads: every async/background job is a task, every thread is registered (services with heartbeats, rayon/tokio pools engine-owned), each with span-scoped logs and stall diagnosis; the Tasks window has Tasks/Threads/Services views; a raw-thread ratchet. Every async/background editor job is a task with its own span-scoped log, stall diagnosis and a Tasks-window audit view; tab creation and Helio init are enforced. Read before adding any spawn, background job or editor/renderer init |
| `.agents/KEYBINDINGS.md` | Keyboard Shortcuts window, `.pulsar/keybindings.json` overrides, how unbinding reaches the keymap |
| `.agents/VIEWPORT_CONTROLLER.md` | Game controller input in the level viewport: control layout, crosshair rule, moving the selection and its undo, dead zones and speeds, where the code is |
| `.agents/VR_EDITOR.md` | VR in the engine and editors: decisions, the crates and how editors and plugins build on them, editor panels as GPU textures (`gpui::TextureExport`), the pointer rules, the headset runtime (OpenXR), toolbar controls, controller map, and what is not yet checked or built |
| `.agents/MOCAP.md` | Motion capture plugin (`pulsar.mocap`): the `.mocap` take format, capture sources (camera, VMC, synthetic), recorder, the editor workspace and camera viewport, phases |
| `.agents/SPRITE_EDITOR.md` | Sprite editor plugin (`pulsar.sprite_editor`): the `.sprite` format and sheet export, the editor panel (tools, layers, frames, tags, slices, palettes), the animator component, how it reaches `SpriteComponent`, what is and is not verified |
| `.agents/MULTIUSER_EDITING_PLAN.md` | Shared editing: state-level replication policy, the `collab` crate (authority, optimistic replica, Loro text, undo), `ui::collab` input binding, the level editor session (`engine_collaboration`, `ui_level_editor::core::collab`), its own net thread, and `pulsar_state_sync`'s `Endpoint` (quantised delta state replication, no editor knowledge; section 17); as built, decisions, known gaps |
| `.agents/MULTIPLAYER_GAME_PLAN.md` | Multiplayer in a game (transport, replication of transforms, variables and component properties to many players, joining and the dedicated server's build are built, the rest is a plan): listen server and dedicated server, one server-authoritative netcode; what exists, roles, declaring what replicates, tick, interest, transport, the server executable build, players in a browser (`tools/page_player`, `just page-player`), voice chat (section 26), phases M1-M8, decisions to confirm |
| `.agents/MULTIPLAYER_LOAD_TEST.md` | Load-testing a game's multiplayer server (`tools/net_bots`, `just net-bots`): headless players over a lossy link, what is measured, the baseline tables, what it leaves out |
| `.agents/PROJECT_SESSION_PLAN.md` | Project-wide editing sessions (`project_session`): file sync status, badges, the sync engine `engine_fs::sync` with its edit gate (Engine API, 7.2), the session as built and which editor takes part how (7.3) |
| `.agents/MCP.md` | The engine's MCP server: Streamable HTTP on loopback with a bearer token and Host/Origin checks, how a crate or plugin registers a tool (`pulsar_mcp::McpToolRegistration`), the tool catalogue (build, logs, tasks, threads, problems, plugins, open file, and the editor's existing AI tools), how to connect a client |
| `.agents/QUIET_LAUNCH.md` | Quiet launch for scripted runs: `PULSAR_BACKGROUND_WINDOWS` and `PULSAR_OFFSCREEN_WINDOWS` open every window without activating or raising it (#2355), plus the companion flags (`--skip-compatibility-notice`, `PULSAR_MCP`) |
| `.agents/GAMEPLAY.md` | Build & Run as built (regenerate, pack, build, run, findings, game output as a task log), how a level's gameplay roles become actors and what their scripts hear, the default player character (capsule, camera rig, look, move), what was broken and what is known to be missing |
| `.agents/NPCS_PLAN.md` | The NPC plugin (`pulsar.npcs`), plan and as built (section 11, with what is not built): behavior trees on the graph canvas, task graphs inside a behavior, navmesh, senses, components, the `.behavior`, `.navtypes` and `.navmesh` files, the editors (mockup `mockups/npcs.html`), what the engine lacks (navmesh builder, ray query, several scripts per object), phases P0-P7, decisions to confirm |
| `.agents/GAMEPLAY_FRAMEWORK_PLAN.md` | What a Blueprint-only project can and cannot build (audit), the game loop as built (health, death, respawn, win, lose, restart), score, finding objects, interaction, match time, and the next phases |
| `.agents/SAVE_GAMES.md` | Saved games as built: the Save Game nodes and events, what is saved and the one rule that decides it, the save as a patch of the level file, sublevels, the levels the player left (Load Level finds them as they were), the slot files, cost, what is not saved |
| `.agents/PLATFORM_PLUGINS_PLAN.md` | Where each target platform plugin stands (nothing verified end to end yet) and the plans for Android, Windows, Linux, macOS, iOS, Meta Quest and Web |
| `.agents/VOXEL.md` | Voxel worlds: a pointer to the plugin's own docs, what a level's voxel load-in costs in the editor (measured) and how to measure it again from `engine.log` |
| `.agents/ANIMATION.md` | Animation assets (`.animseq` v6, `.blendspace`, `.montage`, `.animgraph` on Graphy, `.animretarget`, `.ikrig`, `.ikretarget`, `.posedb`): schema/ownership table, migrations, node catalogue, mesh-owned skeleton authority, dependency index and validators, runtime, notify/Montage event delivery, root motion, physics bone ownership, hot reload |
| `.agents/RAY_FOG_PLAN.md` | The ray fog plan: a medium seen only where light crosses it (canopy shafts, beams in local volumes), global and local kinds, data model, algorithm, compositing, the shadow requirement, settings, phases, P0 results, "As built" (default off, probe-scene verified) |
| `.agents/INSTANCE_PICKING_PLAN.md` | The instance picking plan (P0-P1 built): a kind-neutral, hierarchical picking contract so a component with millions of sub-objects (foliage) answers ray hits from its own spatial structure and hands back handles; migration, scale, selection and undo, phases, "As built" |
| `.agents/TERRAIN_CULLING_PLAN.md` | Large static mesh culling plan (terrain first, nothing built): how the forest terrain is authored and drawn, the options for culling it with no change of look, recommendation, unverified list |
| `.agents/IMPOSTOR_HULL_PLAN.md` | Impostor coverage hull plan (CPU-measured): fragments a tighter proxy than the box would save, measured on the forest's atlases; its step 0 (the ray from the pixel), the occupancy early-out it recommends first and the near hull (`impostors.near_hull`, off by default, not yet timed) are built ("As built") |
| `.agents/CLADE_EDITOR_PLAN.md` | The Clade editor as built: the tab a `.plantsrc` or `.clade` opens in (original beside Clade, parts with pictures and costs, Atlas, inspector), where its code is, how it counts what the renderer draws, what the first editor had that this one does not |
| `.agents/CLADE_PERF_PLAN.md` | The Clade performance plan and what is built of it: the per-frame path of a plant, how each stage scales, the budget in clusters, merged branch levels and the whole-plant proxy (cook revisions 7 and 8) with measured triangles, work packages, gates, unverified list |
| `.agents/2D_PLAN.md` | 2D plan: sprite levels, 2D passes as plugins, a 2D default pipeline; what exists, gaps, target design, phases, decisions, "As built", P6 physics and lighting |

## Skills (`.claude/commands/`)

| Skill | When |
|---|---|
| `/add-plugin` | create a project plugin: descriptor, contracts, root crate and `build`, tests, pins |
| `/add-language` | add a scripting language (and its server): `Language`, front end through `ModuleBuilder`, `ScriptLanguage`, tests, checklist |
| `/add-component` | create a world component: class, `ClassSpec`, `Actor`/`WorldActor` lifecycle, session scope, script methods and events |
| `/add-blueprint-node`, `/blueprint-system` | add a `pulsar_std` node; how a Blueprint compiles and runs |
| `/add-editor-panel`, `/gpui-patterns` | add a dockable editor panel; GPUI idioms |
| `/bump-deps` | move a submodule pin, SceneDB (its submodule pin and the two Helio manifests that name a rev) or the Pulsar-Profiling rev |
| `/debug-compile-errors`, `/repo-map` | duplicate-crate and Blueprint compile errors; where things live |

## Project data (`.pulsar/`)

| Path | What |
|---|---|
| `.pulsar/import_db.json` | Linked source imports: source, hash, native asset, importer, and for a rigged model the other files it made (`asset_import`) |
| `.pulsar/cache/posedb/` | Derived Pose Search indexes, keyed by settings and source-content hash (never written beside the source); gitignored |
| `.pulsar/keybindings.json` | The project's keybinding overrides over the defaults (`ui_keybindings`, see `.agents/KEYBINDINGS.md`) |
| `.pulsar/dismissed_findings.txt` | Findings the project dismissed in the Problems panel, one item id per line (`ui_problems::utils::dismissed`, see `.agents/PROBLEMS.md`) |
| `.pulsar/layout.json` | Per-user editor layout: dock tree, zoom, drawers, window geometry, pop-outs, one slot per project window (`ui_core::app::layout`, see `.agents/LAYOUT.md`); gitignored |
| `.pulsar/import_presets.json` | Import presets per format: named ones, the last settings, and those new files get without asking (`asset_import::presets`) |
| `.pulsar/import_options.json` | Legacy import options; linked entries migrate into `.pulsar/import_db.json`, while convert-in-place entries remain a fallback |
| `.pulsar/trash/` | Sources replaced by a convert-in-place import, recoverable |
| `.pulsar/saves/` | Games saved while playing in the editor, one file per slot (`pulsar_game::save`, see `.agents/SAVE_GAMES.md`); a packaged game keeps its saves in the player's data folder |

## Workspace

```toml
default-members = ["crates/core/engine"]
members = ["crates/core/*", "crates/editor/*", "crates/subsystems/*", "crates/agent-providers/*",
           "plugins/vendor/<kind>/{api,component,feature,editor,examples,...}", ...]
```

The plugins under `plugins/vendor/` (every object kind, physics, animation,
input, UI, Blueprints, ...) are their own repositories (`Plugin_<Kind>`),
git submodules whose crates are members of this workspace. Each plugin's
root crate (the package at its directory, `<kind>_plugin`) is the one place
it registers what it contributes; hosts reach a plugin only through its root
(`.agents/PLUGIN_SYSTEM.md`); Helio is the
`crates/renderer/helio` submodule. Clone with `--recursive` (or run
`just submodule-init`): cargo cannot load the workspace without them. The
table of plugins and their repositories is in `.agents/CRATES.md`
("plugins/vendor/ — Plugins").

Core and editor know no kind, subsystem or tool: the layer gate (`just arch`,
`architecture/layers.toml`) fails when a kernel crate (`crates/core`,
`crates/editor`, `crates/subsystems`) depends on a plugin or a tool, dev
dependencies included, or names a plugin's kind beyond the shrink-only
`architecture/kind-names.txt`. Plugins use each other only through contracts
they require, and never by name in a frame: the plugin gate (`cargo repo-check
plugins`, part of `just arch`; `.agents/PLUGIN_SYSTEM.md`, "Using another
plugin"). A test that needs plugins belongs to
`plugins/installed/tests` (`.agents/CRATES.md`, "The layers").

## Key commands

```
just check        cargo check
just build        cargo build -p pulsar_engine
just test         cargo test --workspace
just clippy       cargo clippy --workspace -- -D warnings
just arch         the gates: core and editor depend on no plugin or tool and name no kind; file access; plugins use each other through contracts
just submodule-init   git submodule update --init --recursive
cargo run -p plugin_builder   build every plugin except render_bps as its own DLL (its root crate, feature `dll`) and install it
just build-linked   build the editor (release) with EVERY installed plugin linked into the executable (`--features link-plugins` on `pulsar_engine`); no plugin DLLs
just run-linked --project-path <dir>   build and run that editor from the repository root (`.agents/PLUGIN_SYSTEM.md`, "Linked mode")
just check-submodule-pins   every submodule pinned to a commit on its upstream main
```

Submodule changes merge dependency-first: merge the dependency PR into its
main, re-pin the submodule to that main commit, then merge the Pulsar PR (see
"Submodule pins" in `.agents/CRATES.md`).

See `.agents/` for detailed docs on each subsystem.

## Everything written to disk has a limit

Before adding a cache, log, database, recording or any folder under `.pulsar/`
or the app data, read [`.agents/DISK_USAGE.md`](.agents/DISK_USAGE.md): declare
the folder with its limit (`engine_fs::disk_budget`), write logs through
`CappedLog`, cap SQLite write-ahead logs, and do not log per file or per loop
pass. The gate `engine_fs/tests/disk_budget_gate.rs` fails otherwise; do not
add to its allow list to get past it.

## Disk and target directories

A debug build of this workspace is tens of GB per distinct build shape (measured: one test binary's closure is
27 GB; a long-lived target directory reached 450 GB in `debug/deps` alone, 90% of it older copies of crates that
the newest build no longer uses). Cargo never removes those. Rules, with the numbers in
`.agents/BUILD_LESSONS.md` section 10:

- **One shared target directory, never one per task.** Agents and worktrees set the same `CARGO_TARGET_DIR`
  (for example `D:\cargo-target\pulsar`; `debug` and `release` live side by side in it). Do not create `tb_*`,
  `target-<topic>` or per-worktree `target` directories for a run, a measurement or a worktree: each is a cold
  copy of the whole graph. If two builds must run at once, reuse a fixed pool (`...\pulsar-1`, `...\pulsar-2`),
  named by slot, not by task. Cargo's file lock makes concurrent builds in one directory wait; that is cheaper
  than a second 30 GB copy.
- **Do not vary what hashes the build.** A different `-p` set, `--features`, `RUSTFLAGS`, `CARGO_PROFILE_*` or
  `--config profile...` gives the shared crates a new hash and a second full copy (`.agents/BUILD_LESSONS.md`
  section 2). Use the repository's profiles (`Cargo.toml`) and the recipes in `justfile`; for an experiment on
  debug info, use the environment override once on a scratch directory and delete it.
- **Prune.** `just disk` reports where a target directory's space goes; `just clean-stale` (dry run) lists and
  `just clean-stale --apply` removes older copies of crates, old incremental data, stale `plugin_compat` copies
  and idle Build & Run game targets (`scripts/target-disk.ps1`; `-ScanDir D:/ -ScratchPattern 'tb*'` also lists
  idle scratch target directories). Run it when a task ends. It never touches anything modified in the last
  30 minutes, so it is safe beside a running build.
- Build & Run builds a game in `<project>/target` (one per project, reused, not per run); the dialog helper and
  tests use stable directories (`CARGO_HOME/pulsar-dialog/target-<rev>`, `target/tmp`). Add new tools the same
  way: a directory keyed by what it builds, never by the time of the run.

## Required for rendering work

Any change that touches Helio (`crates/renderer/helio`) or Pulsar's rendering
side must load the **`helio-architecture`** skill first:
[`crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`](crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md).
Rendering work includes the plugins under `plugins/vendor/*`, SceneDB
components that publish GPU rows, features and passes, WGSL, render graphs and
presets, scene derivations, and object-kind editor tools. Bug fixes, perf
work, tests and small changes count too. Anything you brief must load it as
well, and end with its report section (Design, AAA comparison, Deleted,
Verified). The skill lives in Helio and is the single source; don't copy its
rules here.
