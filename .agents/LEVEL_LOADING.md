# Level loading: what blocks, and the rule

**Rule:** a thread that draws or answers input (the UI thread, a render loop,
a winit event loop) never reads a file, scans a directory, parses a level or
waits for an asset. Slow work runs on a worker and hands over plain data
(`PreparedLevelFile`); the frame thread applies it in memory.

## The two halves

| Half | Does | Where it may run |
|---|---|---|
| `RuntimeLevel::prepare` / `prepare_for_project` | read, JSON parse, class-migration, class-registry scan | a worker only |
| `RuntimeLevel::apply_prepared` / `apply_prepared_under` | spawn objects, attach components, expand classes (memory only) | a frame thread, under the world write lock |

`apply_prepared` never waits for assets (the renderer's per-frame
`pump_assets` binds them) and requests sublevels from workers
(`sublevel_display::sync_level_instances_deferred`).

The blocking forms remain, named and documented as blocking, for headless
runs, tools and tests: `RuntimeLevel::load_into[_with_classes]`, `load`,
`from_scene_file*`, `sublevel_display::sync_level_instances`,
`scene::resolve_level_assets` (waits up to `LEVEL_ASSET_WAIT`, 120 s).

## Audit

| Path | Before | Now |
|---|---|---|
| Editor open / default level (`ui_level_editor` `lifecycle.rs`) | Already async: parse on a worker, per-object write batches, asset wait as an async timer with the lock released | unchanged |
| Sublevel displays from the render loop (`helio_bridge::sync`) | **Blocking.** Read file + class scan + parse + hydrate under the world write lock, on the frame thread | File prepared by a worker (`sublevel-prepare`); the frame applies it when ready. `needs_level_instance_sync` is false while a file is pending. While a game runs, its tick applies it and the frame does not (`set_game_paced`) |
| Sublevel displays after an edit (`commands/executor.rs`) and undo restore (`state/scene.rs`) | **Blocking** on the UI thread (same work) | Deferred sync |
| Editor hydration finish (`level_io::finish_prepared_hydration`) | Read sublevel files under the write lock on the loader worker | Deferred sync |
| Game level loads and switches, every host (`pulsar_game::tick::levels`) | **Blocking** the winit event loop: class scan, parse, hydrate, up to 120 s asset wait (startup only; no switching) | One flow in the tick loop: a `level-prepare` worker reads, parses, validates (`PreparedLevelFile::validate`: version, ids, every component's data decodes) and resolves roles and pipeline while the current level runs; at a tick boundary the old level ends and `LevelHydration::step` spends 4 ms a tick, objects appearing as they spawn, with **no gameplay tick** on the partial level. Headless runs load blocking inside the tick (deterministic). See `GAMEPLAY.md`, "The game instance and level switching". A level with `level_streaming` on hydrates what stays and the cells around its start, then streams the rest (`LEVEL_STREAMING_PLAN.md`) |
| Render-graph preview (`render_bps` `preview.rs`) | **Blocking** UI thread: load plus 120 s asset wait | `prepare` + `apply_prepared`, no asset wait |
| Hierarchy refresh for a sublevel that lands in a frame | n/a (was synchronous) | `sublevel_display::applied_generation` polled by the level editor's 50 ms loop bumps the scene revision |

## Asset streaming (SceneDB `assets.rs`)

Assets stream in through `World::pump_assets_within(AssetBudget)`, never one
unbounded call, on every frame thread:

| Piece | Behaviour |
|---|---|
| Waiting for a load | A loop that waits for `asset_work_pending` to clear pumps with `scene::pump_assets`, never `pump_assets_within` alone: staged texture uploads count as pending work, and only `advance_texture_uploads` drains them. The editor's load loop once left them to the viewport, which stops drawing when idle, so levels waited out `LEVEL_ASSET_WAIT`. |
| Budget | `scene::pump_assets` applies and binds at most `streaming.asset_bind_max_per_frame` (8) assets and stops after `streaming.asset_bind_budget_ms` (2 ms); 0 lifts a limit. The rest waits in the world; `AssetPumpReport::pending` counts it (loads waiting, in flight, finished but unapplied, upgrades, unbound). One asset's dependents bind together, so a texture shared by thousands of entities is one indivisible step. Headless and test callers keep `pump_assets()` (unlimited) and `resolve_assets_blocking` (waits for every tier). |
| Priority | `new_scene` installs `asset_priority`: an asset ranks by the distance from `World::asset_focus` (the render camera's eye, set by `SceneRenderer::upload` through `scene::set_asset_focus`, while asset work is pending or once it moved 1 m) to the nearest entity referencing it, using its `Transform` position (a parent-relative transform ranks by its local position), divided by its scale and by the asset's radius where its kind knows it (`register_asset_extent`; meshes: once a job has read the level's mesh headers), so what is large on screen loads first. At most `2 x loader threads` loads run at once, nearest first; scores are rescored every 30 pumps while requests wait, and finished loads are applied nearest first. |
| Load budget | Loads of a kind that registers `register_load_cost` (meshes: from the file's header, `meshes_component::load_cost`) are held together to `streaming.load_budget_mb`, one budget for the process: from the start of the load until what it made is bound and a frame has uploaded it. So a level's peak is what it keeps plus the budget. A load past the budget waits without holding a thread, in the order the loads were started; one larger than the budget runs alone; one under 1 MiB is not counted. Finished loads that nobody binds (a preview that stopped drawing) stop counting after 10 s when others wait. The log says the peak when a level settles. Not counted: geometry read for an instance that turns virtual geometry off, authored LOD levels fetched by a view, impostor and virtual-geometry preparation, and other kinds. |
| Size changes | A texture's size is part of its cook. When the groups that claim a source ask for another size than a bound texture was loaded at (a second component claimed a larger group after it loaded, a claim was released, the preset or `.pulsar/texture_groups.json` changed), `reconcile_detail` notes the source (`texture_groups::note_stale_source`) and `scene::pump_assets` reads it through the scene's `StaleCursor` (`scene/texture_resize.rs`) and calls `World::asset_source_changed`: the world loads the texture again under the frame's asset budget (at most `streaming.asset_bind_max_per_frame` assets, and 1024 sources a call) and goes straight to the full size, not through the coarse tier. Every world has its own cursor, so a preview and the editor both reload it. Claims are per owner (`claim_texture_group`/`release_texture_claim`); the size follows the groups still held. Idle cost: one atomic load and the cursor table lookup. |
| Quality tiers | A kind registered with `register_tiered_loader` loads coarse first: each tier is bound as it arrives (`AssetView::tier`/`complete`, version bumps) and the next tier is requested only after every first tier has been started and only while the asset is referenced. Textures: tier 0 is cooked at `streaming.coarse_texture_size` (128; 0 = off), tier 1 at `max_texture_size`; an image within the coarse size is complete at tier 0. The GPU copy is replaced in the same slot on the version change. How much of its mip chain is resident is separate (the budget sets the finest level any texture may hold, per-texture demand holds some below that; `MEMORY.md`, "Detail budget and per-texture demand"): `texture_assets::reconcile_detail` applies a change of either a few textures a frame, never waiting for a cook, and is called from `scene::pump_assets` before its no-work early return. |

What the profiler showed on a real level (Bistro, 560 textures, `GAMEPLAY.md` "Streaming a level in"), and what changed:

- **Backpressure.** Loads in flight count what has loaded and is not bound yet (`start_pending_loads`): loaders used to outrun the frame, and the residency LRU evicted what they cooked before the frame bound it (the bind then re-read it from the derived cache on the frame thread).
- **Pinned cooks.** A graph material's textures are prepared on a loader thread for their real use (colour, data or normal) and held in the `LoadedTexture` until the upload (`prepare` / `pinned_for` / `unpin`). The texture loader prepares the uses each file has been asked for (`needed_texture`, `collect_texture`), and the material's compose step prepares any it missed.
- **Materials load coarse first.** A graph's textures are assets it needs (`register_composer`): the material composes once each has its first tier, and again as each sharpens or reloads. Each texture's GPU copy follows that texture's version, so one sharpening re-uploads only itself.
- **The time budget is honoured inside a pump.** A bind chunk is sized from the measured cost per asset (`AssetTable::bind_cost`), not a fixed 16: one material bind can cost milliseconds.
- **One pumper.** A render loop pumps once per frame (`SceneRenderer::upload`, nearest the camera); a tick leaves it alone (`TickLoop::render_loop_pumps_assets`), and the windowed frame no longer pumps before the renderer does.
- **Loader threads are half the cores** (`asset_load_workers`), so cooking does not preempt the frame, the renderer's encoder threads and physics.
- **Texture uploads are staged.** `resident_slot_staged` (the materials plugin's bind) allocates the slot and creates the GPU
  texture, but does not copy: `TextureStore::register_mips_staged` queues the cooked mips (`MipSource`, held until the upload
  is whole) and `World::advance_texture_uploads` (called by `scene::pump_assets` after the binds) writes whole block rows
  of the nearest waiting texture first, until `streaming.texture_upload_budget_kb` (4096) or `_ms` (1) is spent; a band is
  sized from the time left and the rate measured so far, so the clock is not overrun by one big write. A fresh slot is
  vacant (a material's fallback) until its texture is whole; a slot that already shows the coarse tier keeps it, and the
  finer texture replaces it in one step when complete (`replace`). The device-wide shared entry is published on
  completion, so another scene never samples half a texture. `resolve_assets_blocking` and `resident_slot` (the blocking
  form) still finish everything inside the call.
- **One asset's dependents are bound over several pumps.** An asset shared by thousands of entities was one indivisible bind
  (49 to 160 ms for a mesh): `bind_dependents` checks the pump's deadline after each entity and keeps the rest in
  `partial_binds`, which the next pump resumes first (`AssetPumpReport::pending` counts them; a new bind of the asset
  supersedes them).
- **Level hydration is incremental all the way.** `LevelHydration::step` spends its budget in units of one object (validate,
  spawn, components), 128 objects (frame and content-space props) or 16 class roots; an object whose components take over
  8 ms is named in a warning. Its prepare half also opens the project file index (components that resolve asset ids
  through it find it ready).
- Still on the frame thread: the renderer's first-use work (pipeline creation, owned by the renderer), the SceneDB mirror's
  scatter writes for rows a step dirtied (10 to 21 ms at worst), and the per-instance copy of mesh geometry in a static
  mesh component's bind (`GAMEPLAY.md`, issue 8).

What to watch when running the app on a texture-heavy level: the level textures
appear blurry within moments and sharpen nearest-first; frame time stays flat
while they do (Tasks window, `scene::pump_assets` scope).
`plugins/installed/tests/texture_heavy_level_probe.rs` (PROBE_PROJECT/PROBE_LEVEL,
optional PROBE_FRAME_BUDGET_MS) now streams the level and prints median/p99/worst
frame time and when assets settled. It was **not run**: no texture-heavy project
was available here, and the workspace did not build `installed_plugins` while
`plugins/vendor/materials` had other changes in progress.

Not done: meshes have no coarse tier (their loaders produce one form;
authored LODs are chosen per view by `LODComponent`, `.agents/LOD.md`, not by the
loader); a texture's GPU copy is replaced when its finer version is whole, not
patched mip by mip (the coarse tier shows until then); the material rebind that follows a bind
still runs on the frame thread.

## Large levels: nothing per object may search the level

A load does a few things per object; any of them that scans the world makes it quadratic.

- Id lookups (`entity_for`, `attachments::instance_by_id`) go through a per-world index that follows the change journal (`pulsar_scene_model` `id_index`, held in SceneDB `World::extension`).
- Children come from an index of the same kind (`child_index`): `children_of` reads one ordered set, `descendants_of` walks a
  tree depth first, and `despawn_tree` reads the tree once and takes it apart from its leaves. Use these; never build a
  parent to children map from a query.
- Both follow the journals through `journal_follower::JournalFollower`. Use it for anything else derived from components: it
  hands back the entities written since the last look, or says to scan when a journal lost entries.
- The component tick follows the journals too (`COMPONENT_LIFECYCLE_PLAN.md`, "Live instances").
- The editor loader holds the write lock for 8 ms at a time, sets the level's render pipeline before the objects arrive, and the hierarchy and World Settings panels do not rebuild until the load ends.

Per-frame code must follow changes, not instances: a load changes the world every frame, so "recompute when the world changed"
walks everything on every frame of it. Fixed that way (#2231): virtual geometry's wanted contents (kept by the change journal),
the animated-mesh check (materials first), the camera's ground providers (their kinds' journals). A stored foliage file is
bound by sharing the loader's arrays; its content id comes from the file's checksum, never from encoding it again.

Known to still scale with instances during a load: SceneDB's `bind_dependents` and load-priority scoring walk a component
column per bind chunk (cost is assets times instances), and the impostor findings are rebuilt from every noted instance on a
frame that changed one.

Measured on empty objects in a world with no renderer (release, 4-core cloud machine; walking every tree with `children_of`,
then `despawn_tree` on every root, which is what ending a level does):

| Objects | Scanning | Index |
|---|---|---|
| 5,000 | 0.6 s | 7 ms |
| 10,000 | 2.4 s | 13 ms |
| 20,000 | 9.7 s | 25 ms |
| 100,000 | not run (about 4 minutes by the trend) | 140 ms |
| 1,000,000 | not run | 1.7 s |

Not measured on a real level: components, their GPU rows and `end_play` come on top.

## Still blocking or not yet done

- `standalone::select_level_pipeline` still reads the startup level and may
  build render graphs on the event loop before the first renderer exists (the
  renderer takes its pipeline at construction). A level switch does this on
  the prepare worker.
- Headless level loads are blocking by design (no UI).
- Not audited: Play-In-Editor snapshot capture (`enter_play_mode`), the
  `class_reload_events` scan in `pie.rs`, `ui_loading_screen` startup tasks.
- No loading screen in the windowed game: it renders an empty world until the
  level lands.
- The `render_bps` change is in a submodule (`Plugin_RenderBps`): it needs its
  own PR and a re-pin.

## Tests

SceneDB: `tests/asset_budget.rs`; `helio_component` `a_large_image_loads_coarse_first...`; `engine_backend` `asset_pump_tests`.
`sublevel_display::tests::a_deferred_sync_asks_a_worker_and_applies_the_level_when_it_is_ready`
and the existing sublevel and `runtime_level` tests. Not run: the
`plugins/installed/tests` integration suite and anything that opens a window.

## Saving

The mirror of loading: a save never runs on a thread that draws or answers
input (`ui_level_editor::ui::save`).

- **Snapshot, then write.** `save_in_background` runs one tracked editor task
  ("Save level", category `Save`, see `.agents/EDITOR_TASKS.md`): scan the class
  registry (no lock), `snapshot_level` under a *read* lock on the shared scene,
  then `write_level` with no lock. The UI thread only awaits the task's result.
  Play-In-Editor's `play.level` is written the same way, inside its build task.
- **Atomic.** `write_level` goes through `virtual_fs::write_file_atomically`:
  a staged `.<name>.<pid>.<n>.tmp` beside the level, `sync_all`, rename over
  it. A crash or a failed write keeps the old file (a failed one removes its
  staging file; one left by a crash is ignored by every reader).
- **Coalesced.** `write_coalesced` allows one write per path. A save arriving
  meanwhile waits as the path's pending snapshot; a newer one replaces an older
  waiting one (latest wins), and every save it covers gets its outcome. A
  snapshot older than one already on disk is `Superseded`.
- **Own writes.** `is_own_write(path)` is true while the editor is writing the
  path or while the file still has the size and mtime the editor last wrote.
  Any reload-on-change path for the open level must check it first. None exists
  today (the editor has no level file watcher; `engine_fs::events` only drives
  asset and file-manager refreshes).

Tests (`ui::save::tests`): concurrent saves leave one whole file and no staging
file; a save during a write is coalesced, latest wins; a write that fails keeps
the old file and releases the path.

Left: `default_level::seed` (`save_to_file_with_editor_camera`) is a one-off at
project creation and still serializes inline; `scene_edit` test helpers use the
synchronous `save_to_file` on purpose.
