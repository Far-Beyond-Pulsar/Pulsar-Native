# Scene data

SceneDB owns all scene state. This page says how it is stored, who writes it, who
watches it and how it reaches the GPU. The closure ledger has one closed row per component class, GPU schema, buffer,
render pass and lifecycle call site: the engine's rows in
`crates/core/scene_inventory/ledger.toml`, each plugin's in its own
`plugins/vendor/<dir>/ledger.toml` (Pulsar-Native#1606). `cargo test -p
scene_inventory` checks them against the linked registries and the source tree,
and that every row is in its owner's ledger.

## Data flow

Data flows one way:

1. An edit (properties panel, gizmo, command, script, plugin, asset drop,
   class placement) writes the typed value straight into the `World`:
   `insert`, `get_mut`, `insert_dyn`, or a reflected setter through
   `get_dyn_mut`. There is no intermediate queue, JSON copy or "refresh"
   call.
2. The `World` mirrors `#[gpu]` fields to GPU rows inside that write.
   `World::flush_gpu_mirror` uploads the dirty rows once per frame.
3. Systems that need data read the `World` or the GPU mirror. Renderers draw
   from the mirror; Helio's scene and environment joins derive the rows its
   passes consume, on the GPU.

Nothing in that direction subscribes. Subscriptions run the other way, for
views (see [Observers](#observers)).

## Ownership

- `engine_backend::scene::SharedScene` (`Arc<RwLock<pulsar_scenedb::SceneDb>>`)
  is the one scene handle. The editor, the renderer, the game tick and
  play-in-editor share it. There is no second scene store, snapshot or
  metadata database.
- Every scene object is a SceneDB entity carrying typed components:
  `StableId`, `Name`, `Transform`, `Visibility`, and the hierarchy
  (`Parent`, `SiblingIndex`).
- Every component attached to an object is its own **component-instance
  entity** (`pulsar_scene_model::attachments`): the typed value, a
  `ComponentOwner` (owner object and enabled flag; GPU-mirrored so passes
  join a component row to its owner on the GPU) and a `ComponentMeta`
  (stable `ComponentInstanceId`, class name, presentation parent, class-slot
  provenance). The object's `ComponentAttachments` lists them in
  presentation order. Several instances of one class are several entities.
- A class the build does not know, or a record that fails to decode, is kept
  as an `UnresolvedComponent` that holds the payload verbatim and is never a
  live component.
- `RenderProps` holds an object's free-form file `props` only. It holds no
  component list.

## Components and registration

- A plugin's component class is an inherent `impl Type {}` marked
  `#[world_component]`, registered by the plugin's root crate with
  `p.components().class::<T>(…)` (`PLUGIN_SYSTEM.md`, "Component classes"). The
  engine's own few use `#[register_world_component]`. Either way
  `pulsar_world_registry` gets (class name = type name):
  default factory, boundary decoder, clone, erased insert/remove.
- `#[derive(SceneStore)]` with `#[gpu]` fields generates the GPU mirror.
  `GpuHeavy<T>` keeps heavy GPU data out of the component column: the column
  holds only the reference.
- A component with no runtime consumer yet is declared with
  `declare_unfinished_component!` (reason and tracking issue) and is
  reported when attached, instead of looking supported.
- Native component lifecycles (`construct`, `begin_play`, `tick`, events, `end_play`)
  run from the component's lifecycle table (`ActorTable`, registered through
  `ClassSpec::actor`) on the live typed value, in the session's scope
  (`SessionScope`: kind, level settings, resources). SceneDB itself has no actor or
  lifecycle: the registry is `pulsar_component_lifecycle` and `tick_live_components`
  (`pulsar_world_registry`) drives it. See `COMPONENT_LIFECYCLE_PLAN.md`.

## JSON

JSON exists only at boundaries: level files, the offline migration tool, the
record API (`pulsar_world_registry::instances`), reflection save codecs and
asset files. A level's records are migrated (`pulsar_class::records`) and
decoded once, at load, into component-instance entities. History, undo,
class instantiation, scripts and the editor clone and write typed values.

## Hidden objects

An object is **shown** when it and every parent of it are visible. Objects
keep only their own flag (`Visibility`); the rule is applied in one place,
`pulsar_scene_model::shown`:

- CPU readers (picking, gizmo, outliner, ray scene, cables, portals, splines,
  widgets, foliage) ask `is_shown` / `SceneWorldExt::is_shown`. Nothing else
  walks parents for visibility.
- The result is derived per world from the `Visibility` and `Parent` journals,
  so it costs work only when one changes, and only for what is under the change.
- The GPU row `object_hidden` comes from the derived `NotShown` marker, which
  `shown::publish` writes. `SceneRenderer::upload` calls it before the mirror
  flush. Anything else that flushes a mirror itself (a test, a tool) and hides
  objects must publish first.
- A journal-following reader watches `Visibility` and `Parent` and asks again.

## Observers

- **Change-journal cursors** (`World::open_change_cursor` / `read_changes`):
  for incremental work. Each reader owns its cursor and sees every change
  regardless of other readers; `ChangeRead::Overflowed` (the journal evicted
  unread entries, or the cursor came from another `World`) tells the reader
  to rescan once. Users: renderer-side cursor-gated rebuilds, script
  `ComponentRefWatch` (`pulsar_world_registry::ComponentWatch`), component
  lifecycle removals.
- **Object subscriptions** (`World::subscribe_object`): for views. A view
  that displays an object follows writes made elsewhere (gizmo, script,
  undo) without polling. The callback runs inside the write with the
  component's full new value. `pulsar_world_registry::ObjectFeed` clones it,
  queues an `ObjectUpdate` and wakes the view; the properties panel follows
  the selected object this way. Renderers and other bulk readers never
  subscribe.
- The world's change tracker only counts (`SharedChangeTracker::counting`):
  `World::revision` paces idle frames. Nothing keeps what was written, so
  there is nothing to drain; who needs it reads a change journal.

## Renderer

- The renderer holds the `SharedScene` to flush the GPU mirror, read the
  revision for frame pacing, and serve picking and selection. It does not
  scan the scene to discover or project render components.
- `engine_backend::scene::helio_bridge` attaches the mirror and builds the
  scene and environment joins. `ensure_gpu_mirror` attaches a mirror late;
  SceneDB replays existing rows on attach.
- Helio has no renderer-owned scene registry; the legacy `Scene`/`SceneActor`
  API is gone ([HELIO_SCENE_API_MIGRATION.md](HELIO_SCENE_API_MIGRATION.md)).
- The editor viewport, the standalone game and the Play-in-Editor viewport
  render through one construction, `helio_renderer::SceneRenderer`: the
  joins, the graph with its voxel passes, the project's settings (TSR preset
  included), the voxel worlds' frames, camera-relative frames and clip
  planes. The editor's `HelioRenderer` adds only gizmos, picking, brushes,
  billboards and debug views on top.

Static-mesh bounds originate in the native mesh asset: PMSH v5 stores an
explicit local AABB, while legacy versions derive it during decode. SceneDB
components carry the conservative sphere derived from that AABB to Helio's
render rows. Viewport picking queries the live `World`, uses those bounds for
broad-phase rejection, and tests resident mesh triangles through a bounded,
content-id keyed BVH cache; no parallel scene snapshot owns pick data.

## Assets

A mesh asset loads synchronously inside the write that names it (the
boundary decoder, or the `mesh_asset` property write), so there is no
in-flight load to cancel or complete stale. Components of one asset share one
GPU geometry allocation. A re-import publishes `AssetUpdated(Mesh)`; the level
editor reloads every static mesh naming that file through the same write.

Assets named by `AssetId` load through the world's pump. An asset that needs
others (a material its textures) says so with `register_composer`: SceneDB
counts, loads, shares and reloads them like any other, and composes the parent
from them on a loader thread. Their GPU forms live in
`gpu::shared_textures`. The model, what is built and what is not:
`ASSET_SYSTEM_PLAN.md`.

## Architecture checks

`crates/core/scene_inventory/tests/integration/architecture.rs` fails when:

- a removed mechanism gets a production call site again: the shared change
  queue and its drains, GPU refresh and render arming hooks,
  `PendingWorldWrites`, CPU projection into pass rows, `RenderProps`
  component sync, runtime-behavior dispatch, force-resync;
- a JSON record is decoded outside the listed boundary files;
- renderer code subscribes to an object;
- a renderer file gains a `World::query` call that is not listed with its
  reason (picking, bake input, cursor-gated rebuilds, the voxel path).

## Working rule

Do not introduce another scene owner, snapshot cache, lock wrapper, write
queue or async facade. If an API cannot be built without one, stop and
record the specific boundary in the plan.

## Object pivots

An object's origin (what the gizmo sits on, and what it turns and scales
about) is its stored `Transform` position plus a pivot offset in its local
space (`pulsar_scene_model::pivots`, prop `pivot_offset`, zero by default).
The stored transform still places the geometry, so moving a pivot never moves
what is drawn and the renderer knows nothing of it. The gizmo
(`helio_renderer::interaction`) puts its handles on the pivot, holds the pivot
fixed through a rotate or scale, and moves a group of objects about their
average pivot. The viewport's right-click "Set Origin" (`scene_edit::origin`,
the `SetPivots` command) computes offsets from content bounds
(`ContentGeometryRegistration` triangles, else positions): per object (bounds
center/bottom/top, world origin, reset) or, with several selected, one shared
point (median, group bounds, primary, world origin).
