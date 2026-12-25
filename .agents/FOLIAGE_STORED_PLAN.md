# Stored foliage (phase 1 of the foliage plan)

Trees, bushes and rocks as a packed list instead of one level object each.
The draft plan (goal, placement kinds, risks) was written outside the repo;
this file is what is decided and what is built.

## Decided

- **Storage:** a binary file beside the level (decided with the user). 16-byte
  records in cells (32 bytes for a plant that hangs, is stretched or mirrored), `helio_foliage_api::stored` (`StoredFoliage`).
- **Reading:** shaders read the records directly and decode them with
  `STORED_SNIPPET` (decided with the user). The impostor cull, the impostor
  G-buffer vertex shader, the shadow caster cull and the proxy rule each read an
  instance through one accessor, so the four share one decode. They do not get
  expanded 208-byte rows.
- **Types:** a type is a mesh asset plus its material overrides. Each type has a
  template mesh object in the level so the existing asset, material and impostor
  atlas paths load it unchanged (to confirm: that a hidden template still gets its
  atlas and representation slot).
- Streamed ground cover (grass) stays as it is; it is not stored.

## File format

Header (32 bytes: magic `PULFOLI\0`, version, cell edge, type, cell and instance
counts), type table (mesh, materials JSON, radius, height), padding to 16, cell
table (32 bytes each), instance records (16 bytes each), FNV-1a 64 checksum.
Instances of a cell are contiguous and sorted by type. Precision: 2 mm in x and z
over a 128 m cell, 0.24 degree tilt, 0.05% scale.

**How a plant may be turned** (`helio_foliage_api::stored_record`). The top two bits of a cell's `first` say how its
plants are turned (`StoredForm`); a plant's index is that of its first 16-byte slot.

| Form | Bytes | Holds | Written for |
|---|---|---|---|
| `Tilted` | 16 | yaw, then tilt x and tilt z to 30 degrees (`Rx * Ry * Rz`), one scale | cells of upright plants; every file from before the forms |
| `Slope` | 16 | the same fields in a level's order (`Ry * Rx * Rz`) | a cell with a plant that leans |
| `Free` | 32 | any turn, stretch or mirror: the axes of a `helio_mesh_api::MeshInstanceRecord`, 1/32767 of the longest | a plant that leans more than 30 degrees, is stretched by more than 0.5% or mirrored |

- `Tilted` loses a direction: at a yaw of 90 degrees both tilts turn the plant about one axis, so a plant on a slope
  there could not lean to one side at all. It stays readable (and draws as before), and leaning plants are no longer
  written with it.
- `StoredFoliage::build` puts the free plants of a square of ground in a cell of their own after the others' (same
  `coord`), so only they pay for the second slot. A file without leaning or free plants is version 1, byte for byte what
  it was; one with them is version 3 (version 2's type table), which older builds refuse.
- Why the instance sets' 32-byte record and not a third one: position, type, seed and a bound on the stretch take 12
  bytes, and a matrix with stretch and mirror 14 at the least at this precision (nine 12-bit components and an exponent),
  so 28 at best; a pool indexed in 16-byte slots cannot use the 4 saved.
- A plant's sphere, its lean in the wind and the drawers' rectangle for far points follow its own upright axis
  (`stored_up`); those of a `Tilted` cell stay on the vertical, so an old file draws and culls as it did.
- A cell with leaning or hanging plants is culled with a margin on every side for what they reach past the box of their
  bases (`stored_cell_margin` + `stored_cell_lean`; `StoredCell::margin` is the same rule for picking).
- **Limits.** Mirrored plants of a volume without virtual geometry draw as impostors at every distance: the classic
  near drawer has one winding a draw. Impostor atlases hold views from above the plant by default, so a plant seen from
  under its own base (one hanging upside down, from above) shows the nearest view they have; a level with many of those sets
  `impostors.bake_views_from` to all around. The ground-conforming near rows leave a plant that leans over 45 degrees alone.

## Slices

| Slice | What | State |
|---|---|---|
| 1 | Record, cells, file codec, WGSL decode, unit tests | built; the WGSL is not yet validated by a shader build |
| 2 | Converter: level JSON to a stored file plus a level with the trees removed (`foliage_component::stored_level`, example `convert_level`) | built, tested; 1.6 km forest converts (163,055 plants, 2.6 MB) |
| 3 | `StoredFoliageComponent` (`file`), asset kind `pulsar.foliage.stored` decoded on a worker, binding into content-interned GPU columns (`foliage_stored_instances`, `foliage_stored_cells`), registered by the plugin root | compiles, plugin tests pass; loader and path tests pass; not yet run in a level, and no pass reads the columns yet |
| 4 | Cell cull then plant cull on the GPU (`StoredCullPass`, `shaders/stored_cull.wgsl`): lists survivors, near/far by the impostor switch, under `foliage_stored_visible` and `foliage_stored_counters`; Hi-Z and frustum helpers now one shared snippet (`foliage_visibility.wgsl`) | built; WGSL validates (naga) and the pass compiles; never run on a GPU, no drawer reads the list yet; plants are in world space (the layer transform is not applied), the frame origin is not subtracted |
| 5a | Far plants as impostors: the expansion pass (`StoredExpandPass`, `shaders/stored_expand.wgsl`) turns the cull's far list into per-atlas-slot instance rows and indirect draws, offered to the impostor G-buffer drawer through `helio_mesh_api::ImpostorSources` | built; WGSL validates (naga), layouts tested, expansion tested on a software adapter (skipped where there is none); never run on the machine's GPU. Draws nothing until a type has an atlas key (5b) |
| 5b | A stored type gets an impostor atlas: publish `foliage_stored_type_atlas` (one `StoredTypeAtlas` key per type row) and have the meshes' host bake and keep the atlas | built, tested on CPU and a software adapter; not run on a real GPU (see "Type to atlas") |
| 5c | Sun shadows of far plants | built as map shadows (`StoredShadowSource`, see "Sun shadows of stored plants"); traced sun shadows (`impostors.traced_shadows`) still read the object batch only; not run on a GPU |
| 6 | Convert the 1.6 km, 3 km and 10 km forests; measure load, memory, frame time | not started |
| 7 | Near plants with virtual geometry (opt-in per volume, `virtual_geometry`, default off): `VgRun::FOLIAGE`, the expansion into its rows | run, expansion and cull classification built and tested on a software adapter; the meshes' provider of the geometry rows (`owned_geometry`) is not built, so nothing draws yet (see "Near field as built") |

The component of slice 3 is now `FoliageVolume` (`.agents/FOLIAGE_VOLUME_PLAN.md`, "As built"); the
sections below that name `StoredFoliageComponent` describe the same class under its former name. The former
name is not read: a level that still uses it keeps the record, and draws no plants until it is renamed by hand.

## Seams that assume one level object per instance (from the code map)

Selection masks, the ray scene (one TLAS instance per mesh entity), per-object
representation rows and the impostor shadow seed (`object_row`), previous-frame
transforms, virtual geometry rows. Stored instances do not join these in phase 1:
they get impostor drawing and sun shadows, no selection, no ray tracing.

## Open

- Whether a hidden template mesh object still loads its impostor atlas.
- The impostor cull runs one 64-lane workgroup per draw group, looping over its
  instances. Stored instances need their own dispatch (per cell), not that loop.

## Code map results (how it will be wired)

- **Load:** `AssetLoaderRegistration` (kind `pulsar.foliage.stored`) decodes the file on a SceneDB worker;
  `register_binding` hands the payload to the component on the main thread. Slices 1-2 are built
  (`helio_foliage_api::stored`, `foliage_component::stored_level`, example `convert_level`).
- **Upload once:** a foliage host part (`RenderHostPartRegistration`) owns one buffer per stored layer and
  publishes it under a fixed name through a `SceneDerivation`, like `ImpostorReadyPublisher`; passes read it by
  name. This avoids the shared pool's buffer-identity churn and its binding-size cap (64 MB at 4 M plants fits
  under the 128 MiB default, with little headroom).
- **Cull:** a foliage compute pass on the graphics encoder (so Hi-Z is the current frame's): cells first, then
  instances, reusing place's frustum and `hiz_occluded` code, the impostor switch rule from
  `mesh_representation` and `ImpostorSwitch` (needs a dependency on `helio-mesh-api`).
  It writes a compacted `GpuInstanceData` list per atlas slot (so no `visible[]` indirection).
- **Draw:** `ImpostorGBufferPass` iterates a list of extra sources (`ImpostorExtraSources`, a shared slot in
  `helio-mesh-api`) after the mesh batch's draws. The shaders already take instances, visible list and args as
  bindings, so only the Rust loop changes. Atlas slots come from `ImpostorRuntime` (slot per atlas key).
- **Atlas slot for a type:** needs a `StaticMeshComponent` to bake from. Bridge: one hidden template object per
  type (a few per level, not per plant). Proper: `ImpostorHost::want_mesh` for non-entity owners (meshes repo).
  Unverified: that a hidden object is excluded from the batch, shadow casters and ray scene.
- **Sun shadows:** `ShadowProxies` takes one drawer (`offer` replaces it); it must become a list. The mesh
  shadow pass draws inside an open depth pass, so foliage's per-face cull must run before it, and no face list is
  published there yet. Phase 1 alternative: traced sun shadows only.
- **Near field (decided with the user: option B):** stored plants inside the impostor switch distance draw with full geometry straight from the packed records, a second instance source for the virtual-geometry and classic draws, with no per-plant entity and no runtime hydration into level objects. Seam mapped from `meshes/feature/vg/src/portal_instances.rs`.

## Near-field geometry seam (mapped from `meshes/feature/vg`)

- **Virtual-geometry path** (since phase 4 of the virtual geometry plan there is no third run: the plants are rows of the frame's own, `plans/virtual-geometry.md`, "Plants and meshes in one run"; what follows is the first design)**:** a third run, `VgRun::FOLIAGE`, modelled on `SECONDARY` (portal instances):
  registry source (`GpuVgInstance` 16 B + one `StaticObjectRow` ~240 B per material section), `tree: None`,
  `builds_hiz_early`, own keys and a gate so its passes join the graph only while foliage publishes rows.
  `VgRun::remapped()` does too much (chain clip, remaps, stream key, dense tier): split it into `chained` and
  `registry`. The foliage pass expands only the plants that survive the cell and instance cull into those rows
  (frame origin subtracted, real `prev_transform`), so row cost is bounded by what is visible, not by the file.
- **Classic fallback** (asset not VG-ready, or VG unsupported): a foliage `Phase::GBuffer` drawer with its own
  indirect args over the shared mesh pools. The object batch cannot take extra rows (all-or-nothing frame data).
- **Per-type table** (CPU, uploaded once): VG `asset_slot` (via `VgRuntime::request_asset(content_id, source)`),
  section count, per-section `material_slot`, local radius, `lod_error_scale`; classic draw parameters.
  Geometry and material rows come from one hidden holder entity per type (not per plant), which must not be
  placed in the ray scene.
- **Excluded in v1:** sun-shadow casting from near plants (VG meshes do not shadow themselves either; the
  geometry proxy does), ray scene, selection, portal chains and secondary views.
- **Risks:** overflow drops plants silently and capacity grows 1-2 frames late; a third run adds page requests
  to the shared cluster feedback and competes for the visibility budget; until `vg_asset_ready` nothing draws
  without the classic fallback; the cull needs 19-20 storage buffers, check the device limit.
- **Repos:** the VG and impostor changes are in the meshes plugin (its own repository), the cull, expansion and
  host are in the foliage plugin.

## Far field as built (slice 5a)

```text
foliage_stored_cull ──► foliage_stored_visible, foliage_stored_counters
foliage_stored_expand   (before_phase GBuffer, order 2; compute on the graphics encoder)
   cs_args    the list's length -> dispatch (x <= 65535, the rest on y); copied to an INDIRECT-only buffer
   cs_count   a lane a listed plant with CLASS_FAR: its type's atlas key -> slot -> plants a slot
   cs_layout  one lane: each slot's first row and room (capacity bounded); starts each draw empty
   cs_list    a lane a plant: GpuInstanceData row + visible[row] = row; the draw's instance count
   cs_finish  a lane a slot: the counts clamped to the room
        │  ImpostorSourceBuffers {instances, visible, args, slots}  (helio_mesh_api::ImpostorSources)
        ▼
ImpostorGBufferPass::execute: the object batch's slots as before, then each offered source with the
same pipeline and the same per-slot atlas bind group (group 1), its instances and visible list in
the group-0 bindings 2 and 3.
```

- **Seam (meshes, `helio-mesh-api`):** `ImpostorSources` (offer by name, replaces), `ImpostorInstanceSource`,
  `ImpostorSourceBuffers`; `IMPOSTOR_MAX_SLOTS`/`IMPOSTOR_ARGS_BYTES` (the drawer's `MAX_SLOTS`/`ARGS_BYTES`
  now come from them); `ImpostorReadyRow`, the `IMPOSTOR_READY` contract and the `mesh_impostor_ready`
  snippet (`ImpostorReady`, `content_less`) moved here from `meshes_component` so the foliage shader and the
  virtual-geometry instance derivation share one definition. With nothing offered the drawer's draw loop is the
  batch's own.
- **Slot lookup:** not a CPU-written slot in `StoredTypeGpu.asset_slot`. That column is write-once and
  content-interned (one copy per file), and a slot differs per renderer, so a slot there would be wrong or
  stale. The expansion finds the slot on the GPU: the type's atlas key (`foliage_stored_type_atlas`,
  `StoredTypeAtlas`, row for row with the type pool) is binary-searched in `impostor_ready`, which the meshes'
  host already publishes. A type with no key, or whose atlas is not resident (or was evicted), draws nothing as
  an impostor, and a slot reassignment needs nothing from foliage. `asset_slot` stays reserved for the
  near-field geometry path.
- **Capacity:** `DEFAULT_INSTANCE_CAPACITY` (131072 rows, 27 MB). Rows past it are dropped and counted
  (`W_OVERFLOW` of the work buffer); `W_NO_ATLAS` counts far plants without a resident atlas, `W_LISTED` the
  rows written. Neither is surfaced anywhere yet (no stats or Problems finding).
- **Fixed on the way:** the cull's second stage used `cell_args` both as bound storage and as indirect
  arguments in one dispatch, which wgpu rejects (conflicting usages); the args are now copied to an
  INDIRECT-only buffer between the stages. Not observed failing (never run), fixed from the rules.
- **Tests:** `feature/gbuffer/tests/shaders_validate.rs` (naga: both stored shaders, struct sizes and
  constants against the Rust rows); `feature/place/tests/stored_expand_gpu.rs` (the stages on a software
  adapter over a synthetic list: slot selection, runs, rows, overflow; skips without one);
  `helio-mesh-api` `wgsl_rows` and unit tests.

## Near field as built (slice 7: virtual geometry, opt-in)

The expansion publishes into the frame's own run (`VgRun::DIRECT.published()`, `helio_vg_format::VgPublished`), with
the scene's meshes; the separate `VgRun::FOLIAGE` run and its node are gone (`plans/virtual-geometry.md`, "Plants and
meshes in one run"). The gate says that some layer draws with virtual geometry and when the run's pipelines landed.

```text
StoredFoliageComponent.virtual_geometry (default false) -> foliage_stored_layer_flags (word a layer)
foliage_stored_cull   a plant is NEAR only if its layer asked (flag) and its type's geometry is resident
                      (key -> owned_geometry row, asset_slot != NOT_READY); everything else is FAR
foliage_stored_vg     (before_phase GBuffer, order 3; a member only while some flag word is non-zero)
   cs_args  cs_list   a lane a listed NEAR plant: VgInstance (16 B) + one StaticObjectRow a section
        │  registry buffers vg_published_instances / _objects / _composed_parts / _count (`VgPublished`)
        ▼
virtual_geometry  (drawer GBuffer, after the terrain, before the impostors): the scene's rows, then these;
                  one cull, one raster, one resolve and shade
```

- **The rule (user decision):** with no layer flagged, the cull never lists a near-only plant, no geometry is
  requested (`StoredFoliageComponent::geometry_wants` is empty), and none of the run's passes are scheduled:
  the expansion is not a member (`holds_rows` of the flags column: all-zero rows are dead rows) and the run draws
  the scene's rows alone. The flags' column is the only CPU-visible signal; nothing scans plants.
- **Run flags:** a published row has `INST_PUBLISHED`: its `object_row` indexes the owner's object table. Only the
  portal run is `chained()` (remaps, chain clip, tagged surfaces).
- **Seam (meshes api, `helio_mesh_api::owned_geometry`):** `owned_geometry_key(mesh, materials)`; `OWNED_GEOMETRY`
  (`OwnedGeometryRow`, 32 B, sorted by key: VG asset slot or `NOT_READY`, section range, lod scale) and
  `OWNED_GEOMETRY_SECTIONS` (`StaticObjectRow` templates, identity placement); `VgRunOffers` (the owner offers
  its gate; the VG feature answers there: pipelines landed, clusters a bin holds); re-exports of `VgRun`, `VgRunGate`,
  `GpuVgInstance` and the `INST_*` flags. Foliage depends on this api crate only. The per-type key is a
  content-interned column (`foliage_stored_type_geometry`, `StoredTypeGeometry`), so it costs nothing per plant.
- **Dissolve band:** the cull marks a band plant NEAR and FAR; the expansion sets `VG_INST_IMPOSTOR` on it and writes
  the object row's `bounds` from `stored_sphere` (one snippet function: centre half the plant's height up, reach the
  larger of radius and half height), the sphere the impostor expansion dithers by. The VG cull and raster then use
  `mesh_dissolve_level` / `mesh_dissolve_keeps_geometry` exactly as for mesh instances: no new dither logic.
  The run's cull, raster and shade are given the frame's `ImpostorSwitch`.
- **Capacity:** buffers start at 1024 instances and 4096 object rows and grow to the next power of two from the
  totals the GPU counted (read back a frame or two later, as the portal instances do); plants past the room are
  dropped and counted (`VG_W_OVERFLOW`). Rows are cleared each frame (a zero row is a disabled instance).
- **Not done:** the **provider**. Nothing yet publishes `owned_geometry` / `owned_geometry_sections` from the
  meshes' host, so with the flag on a type has no resident geometry, the cull lists it far and the run stays
  empty. It needs, per `(mesh asset, materials)` an owner wants: the `.vgeo` asset requested from `VgRuntime`
  (`request_asset` is idempotent), refcounted by the owner so it is released with the layer, the asset's slot from
  the runtime, and the section templates (material slot and generation, draw parameters, flags) from the mesh and
  its material overrides. The impostor host already follows an owner's `ImpostorWants` on the layer's own entity
  (`helio_mesh_api::impostor_wants`, slice 5b); the least invasive way in is for the same want to carry a
  `virtual_geometry` request that `geometry_wants` fills, so one follower serves atlas and geometry. Unverified:
  the same hidden-holder question as the atlas (what a mesh needs to be in the holder's scene join).
- **Not done:** frame origin and the layer transform (as the far path: plants are in world space), previous-frame
  transforms (a plant stands still: `prev_transform` equals `transform`), sun shadows, ray scene, selection.
- **Shared formula:** `stored_sphere` is used by the VG expansion; the impostor expansion (`stored_expand.wgsl`,
  `instance_of`) and the cull compute the same sphere inline and should call it (not touched here: the file is
  being changed by the atlas work).
- **Tests:** `feature/place/tests/stored_cull_gpu.rs` (software adapter: flag off lists every plant far even with
  geometry resident; flag on lists near only where resident), `stored_vg_gpu.rs` (software adapter: instances,
  sections, asset slot, band flag, bounds, overflow counts), `feature/gbuffer/tests/shaders_validate.rs` (naga and
  row sizes), `vg/format` run tests (no shared key, `chained`/`registry`), `meshes api` `owned_geometry` tests,
  `foliage_component` stored tests (default off, flag word, no wants without the flag).

## Type to atlas (slice 5b, as built)

The preferred way in (an owner without an entity) was taken, not a hidden template object: that the scene join,
shadow list, ray scene, VG host, batch and selection all skip a hidden object could not be proven.

- **Want API** (`helio_mesh_api::{ImpostorWant, ImpostorWants}`, `meshes/api/src/impostor_wants.rs`). An
  `ImpostorWant` is a clone-shared handle (mesh asset, materials JSON). The owner puts `ImpostorWants` on its own
  entity; the meshes host writes the atlas key back into the handle (`key()`, `revision()` moves only when the key
  changes). No statics, no kind-to-kind link.
- **Host side** (`meshes/component/src/impostor_owned.rs`, used by `ImpostorHost::sync`). It follows `ImpostorWants`
  by change journal (a rescan on overflow), counts owners per source (mesh asset, materials), loads each source
  once on a `helio_tasks` job (`StaticMeshComponent::for_loaded_mesh`; materials from the slots through
  `impostor_materials::slot_inputs`), computes `impostor_key` (the same `identity()` as an entity, so an object and
  a stored type of the same mesh share one atlas) and drops a source with its last owner. The load and bake after
  that is the entity path (`Materials::Slots`).
- **Foliage side** (`foliage/component/src/stored_host.rs`, a `RenderHostPart` named "foliage"). It puts one want
  per `StoredType` on the layer's entity, and `TypeAtlasPublisher` writes `StoredTypeAtlas` rows at the types' pool
  offsets (`type_params_gpu_handle`) into `foliage_stored_type_atlas`, rewriting only when the row, offset, count
  or a want revision changes (`atlas_rows`).
- **Load order**: file decoded, component bound, types known, wants made, atlases loaded or baked, keys published.
  A plant whose type has no key draws nothing as an impostor and is counted in `W_NO_ATLAS`, not lost.
- **Tests**: want and release counting, key stability and equality with an object's key (`impostor_owned`, 8),
  `impostor_wants` (2), row layout and offsets (`stored_host`, 4), and a software-adapter cull to expand run
  (`stored_cull_expand_gpu.rs`, skipped without an adapter).
- **Fixed on the way**: the placeholder HiZ of `StoredCullPass` was `R32Float` against a filterable layout (wgpu
  rejects the bind group); it is `R16Float`. `pass.rs` (the older pass) has the same pairing and was not touched.
- **Not tracked**: a change of the material assets, or a reimport of the mesh, under a loaded owned atlas (an
  entity's atlas repaints on its `signature`).
- **Overlap**: `owned_geometry` (virtual geometry, keyed by mesh and materials) is a parallel owner-without-entity
  concept; the two could share one source table.
- **Unverified**: nothing ran on a GPU or in the editor; the real bake of a stored type; the editor's handling of
  `ImpostorWants` on a layer entity (scene tree, save); the cost of the world write lock in `prepare_frame` when
  layers change.

## Known gaps of the far field

- Plants are placed in world space with no frame-origin subtraction and no layer transform (as the cull).
- Inside the switch's dissolve band a plant is listed near and far; the drawer dissolves against geometry that
  does not exist yet (no near field), so the band shows dithered holes until the near field draws.
- Near plants (inside the switch distance) draw geometry only for a volume with `virtual_geometry` on and a
  type whose asset is resident in `owned_geometry` (no provider yet); every other plant is listed far at every
  distance.
- No selection or ray tracing for stored plants, and no traced sun shadows (the shadow map casting is built:
  "Sun shadows of stored plants" below; the traced path reads the object batch).
- The drawer's `slots` is set only while the object batch exists and some atlas is held, so far plants draw
  only in a frame where the meshes' feature has a batch.

Descriptors: `pulsar.foliage` provides `foliage_stored_type_atlas` (rows) and requires `pulsar.meshes.rows`
(optional, for `impostor_ready`); `pulsar.meshes` lists `impostor_ready` among its rows.

## Optional ray traced far plants (design study, nothing built)

- Today's traced path (`meshes/feature/impostor/src/traced*.rs`, `traced_*.wgsl`) is **sun shadows only** and a software
  grid march (no hardware ray queries, no acceleration structures); it is gated by the `impostors.traced_shadows` setting,
  deferred lighting and `TEXTURE_BINDING_ARRAYS`. Hardware ray queries exist elsewhere (`ray_scene.rs`, `feature/rays`,
  `vg-dense/shaders/rt.wgsl`), one TLAS instance per mesh entity from the CPU.
- The vendored wgpu has no GPU-written or indirect TLAS in its safe API (instances come from a CPU `Vec`; only `as_hal`
  plus `mark_acceleration_structures_built` could do it, backend-specific and unsafe). So one TLAS instance per plant
  is out. The visible list (view dependent) is also the wrong input for rays that start off screen.
- Recommended: one opaque proxy BLAS per resident cell (static, built when the cell streams in, within the existing
  triangle budget), one TLAS instance per cell (thousands, not millions), an atlas march at each hit, shadows first
  (`TracePass` using ray queries when `EXPERIMENTAL_RAY_QUERY` is usable, the grid march otherwise), then a primary
  visibility pass writing the G-buffer like `impostor_shade`. Devices without ray queries keep the box draw.
- The box draw already uses early depth (`@early_depth_test(less_equal)`, clamped conservative depth) where
  `SHADER_EARLY_DEPTH_TEST` exists. A ray query primary pass should win only in dense far forest; measure first.

## Hidden objects (the `visible` flag)

A layer whose object, or any parent of it, is hidden (`Visibility`) draws nothing (`foliage_component::stored::is_shown`).
It stays loaded: the foliage host part keeps its atlas and geometry wants and its canopy summary, so showing it loads
nothing. It is left out of `foliage_stored_layer_rows`, and takes its `CanopyVolumes` off the ray scene. With no layer
left to draw the list is not published at all (`lists_layers`): the cull, expansion, near draw, sun shadow and traced
casters are idle, and the virtual-geometry and point passes leave the graph. A change of the list rebuilds cached
shadows (`StoredShadowPools::layer_rows_generation`). Its plants are not picked, by click or box.

Meshes and lights read only the object's own flag; stored foliage also honours a hidden parent.

## Virtual geometry is opt-in (user decision, 2026-12-09)

Virtual geometry renders trees badly and still has to be fixed (open, unscheduled). Until then a stored volume's
`virtual_geometry` setting defaults to off: its plants draw as impostors at every distance, no geometry asset is
requested for them and the foliage VG run does not join the graph. Performance benchmarks use impostors only.

## Smart parts instancing (user decision, 2026-12-09)

Grouping near-identical leaves/branch pieces into a few instanced prototype parts (mid and far virtual-geometry
representation only; the original mesh stays for close views, impostors bake from the full mesh) is a secondary
setting under `virtual_geometry` on a foliage volume: `smart_parts: bool`, default off, only meaningful while
`virtual_geometry` is on. The prototype count comes from an error tolerance. The cook is per mesh asset; the volume
setting decides whether it is drawn. Not built; the leaf-merge and coverage work in `.agents/VG_SHAPE_FIDELITY.md`
is its groundwork.

## Debug views for the near field (user request, 2026-12-09)

Ids `158..=161` are reserved in `helio_foliage_api::stored_cull::debug_views` (category "Stored Foliage"):
`158` near/far class per plant, `159` layers that opted in to virtual geometry, `160` near plants listed against
the run's capacity, `161` rows per plant (one per material section). They are reserved only: nothing paints or
advertises them yet, and no screenshots exist (no real render was run). What shows today: the meshes' `140`
(which representation drew a pixel) and `141` (the switch band) already paint near plants drawn by the foliage
VG run, because the VG shade honours them. The counts for `160`/`161` come from the run's counted totals
(the readback `follow_totals` uses in `stored_vg.rs`), so their painting needs no new readback. Screenshots go to
`Downloads\fab-forest\review\near\` and `blog-assets\near\` (at most 1800 px wide, never committed) when a real
render is allowed.

## Debug views for the far field (user request, 2026-12-09)

Ids `162..=165` are reserved in `helio_foliage_api::stored_cull::far_debug_views` (the near field has `158..=161`):
`162` plant by type, `163` plant by cell, `164` far plant by atlas slot (black: no atlas yet), `165` far plants
listed and without an atlas. Reserved only: no pass paints or advertises them, no screenshots exist. The
near/far class is `158`; `140`/`141` already show far plants through the impostor drawer. Screenshots go to
`Downloads\fab-forest\review\impostors\` and `blog-assets\impostors\` when a real render is allowed.

## First GPU run: no stored plant drew (2026-12-09), cause and fix

The 10 km level (4,163,129 plants, 42 types, 42 atlases resident after 144 s, no device loss) showed
`meshes.impostor.instances` 0 and no visible trees. Evidence, read from `forest10km_stored.json`:
`StoredFoliageCull` 0.032 ms and `StoredFoliageExpand` 0.215 ms with identical p50 in the walk, aerial
and centre paths (0.032 ms is the floor another trivial pass also reports; the expansion's 0.215 ms is
`cs_layout`'s single lane looping 1024 slots). Work that follows the view would differ between a ground
and an aerial camera; it did not. So the cull listed nothing.

- **Cause (the layer walk).** The cull visited layers `0..min(handle table rows, MAX_LAYERS = 64)`
  (`stored_pass.rs`, `layer_count`). A pool's `::handles` table is indexed by the component's entity
  index, not by layer number (`scenedb` `*_gpu_handle(store, entity.index())`). The stored layer is the
  last of about 2,050 objects of the level, so its row is far past 64 and no workgroup ever reached it.
  A small level (the 1.6 km one, the unit tests) has the layer at row 0.
- **Fix.** The foliage host part publishes the layers' rows as `foliage_stored_layer_rows` (word 0 the
  count, then the rows; `stored_host::layer_row_words`), the cull binds it (binding 18) and maps its
  workgroup row to the layer's row; only the count of layers, at most 64, is bounded now.
- **Not the cause (read and ruled out):** the type-to-atlas keys (42 atlases resident means 42 wants
  loaded under `impostor_key`); the `impostor_ready` order (rows sorted by the 128-bit key, the shader's
  `content_less` compares the high word first, the same order); the drawer's gates (the object batch
  exists with 2,044 meshes, `draws.slots` counts the atlases, offers are read after the expansion's
  `execute`); the cull's class bits (a plant with no virtual geometry is always far).
- **`meshes.impostor.instances` is not evidence.** It is the object batch's cull counter; a stored
  plant has no entity and never adds to it. New stats, read back from the GPU's counters (64 bytes, a
  frame or two late, the last values reported every frame): `foliage.stored.listed`, `.tested`,
  `.cells`, `.cells_tested`, `.far`, `.near`, `.overflow`, `.as_impostors` (rows drawn), `.no_atlas`.
  The next run answers "are they listed, are they drawn, is an atlas missing" from the JSON.
- **Not verified:** this change was written without a build or a run (the machine's GPU was busy with the
  benchmark queue); the new GPU test (`stored_cull_expand_gpu.rs` now puts the layer at row 100) and the
  other changes compile and pass only once built.

## Frame origin: plants followed the camera in steps (2026-12-09)

Report from the editor (10 km level): above a height threshold all trees followed the camera up by a step,
again after about the same distance more. Cause: every Helio frame is camera-relative. `follow_origin`
(`helio/src/camera.rs`) snaps `world_origin` to 1024 m cells and `cameras[0]` (`view_proj`, `position_near`)
is built with `view_proj_in(world_origin)`. Rows other drawers publish are origin-relative (the scene join,
`FRAMES.md` phase 1; `foliage place` passes hi/lo `ctx.world_origin`). The stored cull and expansion read
plants in world metres (`stored_position`, cell centres) and met the camera directly, so every plant sat
`world_origin` away from where it is: culled against the wrong place, and drawn offset by the origin, which
changes by 1024 m whenever the eye leaves its cell.

Fix: `StoredCullUniforms::origin` and `StoredExpandUniforms::origin` (from `ctx.world_origin`, `origin_of`),
subtracted in `stored_cull.wgsl` (cell centre, plant centre) and `stored_expand.wgsl::instance_of` (so the
model, its previous model and the bounding sphere are frame-relative). Test:
`a_step_of_the_frame_origin_moves_no_plant` (software adapter). Still world-space and NOT shifted (the near
agent's file): `stored_vg.wgsl:118` (`stored_position`), which needs the same subtraction with
`StoredVgUniforms`. The layer entity's transform is still ignored (identity only; plants are placed in world
metres), not built here.

Note for the impostor agent: the drawer needs nothing for this; stored rows are frame-relative like object
rows (`prev_model = model`, the renderer re-bases `prev_view_proj` on a step).

Flicker / fuzziness / only-while-moving: read, not proven. The Hi-Z test is conservative (farthest depth over
the footprint, nearest point of the sphere, relative margin) so a plant cannot occlude itself; its footprint
includes background texels unless it fills it. With the origin bug present, which plants fell in the frustum
depended on the origin, so changes with eye motion are explained by it. Re-check after the fix before
touching Hi-Z.

## Near field rows are frame-relative (2026-12-09)

Cameras are origin-relative (`ctx.world_origin` snaps in 1024 m steps), so `stored_vg.wgsl` subtracts the frame's
origin (`StoredVgUniforms.origin`, 32 B, set with `origin_of(ctx.world_origin)` like the cull and the impostor
expansion) from the plant's position before it writes the transform, normal matrix, bounds and the previous transform
(equal to the transform). The flag-off path writes no rows, so it is untouched. Test:
`a_step_of_the_world_origin_leaves_the_rows_frame_relative` (stored_vg_gpu) runs the same plants at origin zero and with
the world and origin moved by (1024, 2048, -3072): the rows match.

## Impostor cost, capacity and thinning (2026-12-09, impostor perf agent)

**Read this first: the v2 bench numbers predate the frame-origin fix.** `forest10km_stored_v2` ran at 19:05, the
origin fix (above) landed at 19:19. Until then the cull tested plants against a camera `world_origin` away, so
the walk (eye x, z about -64: origin -1024) and aerial (origin z -6144) listed the plants of the wrong place
(walk 29,616, aerial 224k listed; the CPU model below counts 4062 frustum cells for the aerial against 525 the GPU
passed, and 1239 for the centre against 1239, whose origin is 0). Only `centre` is comparable. Every cost below
that was read off walk or aerial has to be measured again after the fix (harness run at the end).

### Where the 2.8 GB went
`meshes.impostor.atlas_bytes` is 2,898,874,368: 42 atlases of about 69 MiB (12x12 views, BC7/BC5, mips). They are
created inside `ImpostorCullPass::prepare` (`sync_slots`), so the VRAM tracker stamps them with the owner
`helio.pass.impostor_cull`. It is not a cull buffer: the cull's own buffers are `Impostor Visible` (4 bytes a row
of the object batch) and the 16 KiB draw table. Nothing to remove; the atlases are the resident view data.

### What 30k impostors cost (read from the code, quantified on the CPU, not yet timed per stage)
- One draw per atlas slot, an indirect draw of 36-vertex boxes; the fragment shader marches the atlas
  (`impostor_march.wgsl`: up to 64 depth samples plus 6 refine steps, a stochastic view and coverage threshold per
  pixel). Vertex work is not the cost (30k plants = 1M vertices). The cost is marched fragments:
  proxy area x overdraw x steps. The walk's 8 ms for 30k plants is the nearest trees: with virtual geometry off
  nothing replaces them, so a plant 5 m away is a box covering screens (`examples/impostor_cost.rs`: sphere diameters
  past 1024 px for tens of plants in the walk frames; the CPU model's areas, up to 1000+ screens, overstate because
  the type table holds a nominal radius 8 m, height 16 m for every type, but the order is right).
- Draw order was by slot, random in depth: a far box is marched in full when it is drawn before the tree in
  front of it (early depth only rejects after the nearer plant wrote its depth).
- Atlas reads are incoherent: each pixel picks its own view cell (`impostor_pick_view`, a random draw), so
  neighbouring pixels read different cells of a 69 MiB atlas. Not changed (it is the stochastic blend); the
  harness experiment for it is below.
- `StoredFoliageExpand` 0.22 to 0.86 ms: `cs_layout` was one lane looping the 1024 slots, and `cs_count`/`cs_list`
  added to a handful of global counters from every lane (505k plants onto 42 addresses).

### Built
- **Bands are quantiles of the frame (changed the same day, after the editor's aerial numbers).** The first
  version cut distance at fixed edges (8 m, then every 2.4x). Over the 10 km forest seen from 4 to 12 km every
  plant fell in the last band, so the aerial view got no ordering at all and early depth rejected nothing.
  Now the cull stamps each plant with one of 64 fixed depth bins (`DEPTH_BINS`, 8 m then every 0.2 octave,
  `depth_bin_of_distance`), `cs_measure` counts the far plants per bin, and `cs_policy` (one lane, 64 bins)
  cuts the cumulative count into `band_count` bands of as many plants each (a bin goes whole into the band its
  middle falls in). `cs_count` and `cs_list` read the bin's band from a 64-word table. Cost: 64 extra
  workgroup counters in `cs_measure` and one more global add per non-empty bin per workgroup; no readback, no
  per-frame CPU work. Layout, overflow (the farthest band loses plants) and the drawer are unchanged.
- **Near-to-far bands** (`helio_mesh_api::IMPOSTOR_MAX_BANDS` = 8, `ImpostorSourceBuffers::bands`). The cull packs
  each plant's depth band (first version: fixed edges, see above) and the
  octave of its width in pixels into `kind_class` (`band_of_distance`, `size_octave`, one snippet, Rust twins).
  The expansion's draw table is band by slot (`band * 1024 + slot`), the drawer issues band 0 first. Early depth
  (`conservative_draw_source`, where the device has `SHADER_EARLY_DEPTH_TEST`) now rejects the far boxes behind
  what a nearer band already wrote. Cost: up to bands x atlases bind-group switches (8 x 42 = 336) a frame, CPU.
- **Parallel layout and workgroup counts**: `cs_layout` is one 256-lane workgroup with a scan (32 entries a lane,
  not 1024 serial); `cs_count`/`cs_list` count the first 256 slots of every band in workgroup memory and add to the
  global counters once a workgroup. `cs_policy`/`cs_measure` are no-ops unless thinning is on.
- **Capacity**: rows are laid out band by band, so past the rows it is the farthest band that loses plants, never
  a whole atlas slot (before: slot order, so one tree type could vanish). The rows start at 131,072 and **grow to
  what the frame needed** (the counts already read back a frame or two late) up to a memory budget, the new
  project setting `foliage.impostor_row_budget_mb` (default 256 MiB = 1.26 M plants at 212 bytes: row plus
  visible entry). Below the budget no plant is lost to a fixed count; past it plants are thinned or dropped and
  counted (`foliage.stored.overflow`, `.thinned`, `.rows`).
- **Thinning, off by default** (`foliage.thin_distant_impostors`; a project setting, not per volume: the layer
  flags column also gates the virtual-geometry run, so a second bit there would have switched it on). When the rows
  are not enough: the smallest size octaves give up plants first by a stable rank (a hash of the plant's index,
  the same plants every frame), none keeps under a quarter, and a survivor is drawn `1/sqrt(share)` wider so its
  octave keeps its coverage. Coverage-compensated thinning cuts rows and per-plant work, not marched pixels
  (the same area is drawn by fewer, larger plants); it is for plants of a pixel or two. **Trade-off for the user**:
  enabling it by default changes what is drawn far away; it stays off until confirmed.
- **Magnified impostors drop the random coverage threshold** (`impostor_gbuffer.wgsl`, `impostor_pixel`): once a
  pixel is smaller than an atlas texel the threshold goes to 0.5 (a deterministic edge) in proportion; at one
  texel a pixel or coarser it is the random one as before. See the "fuzzy" section of `MESH_IMPOSTOR_PLAN.md`.
- Stats: `foliage.stored.thinned`, `foliage.stored.rows`.

### Not built, with the reason
- **Occlusion of impostors by impostors** (two-pass: draw the near bands, rebuild the depth pyramid, cull the far
  bands against it). The cull's Hi-Z holds the frame's depth before the impostors, so a tree hidden by a nearer
  impostor tree is listed and drawn (cheaply once early depth rejects it, but still a vertex and raster cost and a
  row). It is the next lever and needs a pyramid rebuild between bands and a second cull; not started.
- Compact records (the 212-byte row could be the 16-byte stored record read by the drawer's vertex shader, as the
  decided design said); `GpuInstanceData` is shared by every drawer, so this is a drawer-side second decode path.
- Lower atlas mips by distance (atlases are BC-compressed already; mips follow the pixel footprint).
- Quad proxy: the box's projected silhouette is what is marched; a camera-facing quad is not smaller.

### Editor aerial numbers and what they say (2026-12-09, user's run on the new build)
GPU 42.2 ms, `FoliageGBuffer+ImpostorGBuffer` 15.15, `StoredFoliageExpand` 0.88, `StoredFoliageCull` 0.15,
Render CPU 42 ms, 17 draw calls, 1.82 M vertices, 5.2 GB. (The pass list the user sent was the first page of a
scrolling panel; `__graph_graphics` is the sum of the passes not shown.)
- **The 15 ms is marched box area.** `examples/impostor_cost.rs`: the aerial lists 2.68 M plants in 4,062 frustum
  cells; their boxes cover 9.6 screens (sphere area 7.5), so each pixel is marched by about 9.6 box fragments, at
  least 6 depth steps each plus the hit reads, from a 69 MiB atlas whose view cell changes per pixel. That is
  about 35 M fragments a frame. Vertices (1.82 M) and draw calls are not the cost.
- **Rows**: 2.68 M listed against a 256 MiB budget (1.26 M rows): the farthest quantile band is not drawn
  (`foliage.stored.overflow`). It is counted, not silent. Past the budget the options are the thinning setting
  (off), a larger budget, or both; the user's call.
- **Render CPU 42 ms is not the band draws.** `tests/encode_cost.rs` (meshes impostor crate, software adapter):
  recording 336 atlas rebinds and indirect draws takes 0.21 ms, against 0.10 ms for 42 rebinds with the same
  draws. The CPU number is the sum of every pass's own CPU timer; the pass that owns it is not named in the
  numbers received. Needed: the Render Pipeline panel's CPU column, per pass.

## Sun shadows of stored plants (slice 5c, built)

Why it was flat: the shadow drawer culls casters from the object batch and the stored plants are not in it, so
no plant cast a sun shadow (nothing onto plants or ground either). The G-buffer, normals, albedo, material and
screen-space AO were already the entity impostors' (same `impostor_gbuffer.wgsl`; `instance_of` writes an
origin-relative model and the inverse transpose of its uniform scale and rotation). GI rays hit only ray-scene
entities, so stored plants have no ray-scene entry (open, below). Debug views 158..165 are reserved, not drawn.

As built:
- Seam: `helio_mesh_api::ShadowCasterSource` (`offer_source` on `ShadowProxies`, by name). The mesh shadow
  drawer asks each source, per face job, to `prepare_faces` (params and uniforms, through the deferred
  `ctx.write_buffer`, one 256 byte row per job) and `list_face` (record the cull and expansion into the drawer's
  encoder, return instances/visible/args). The drawer draws the lists with its existing impostor shadow caster
  (`ImpostorShadowCaster`) into the static layer or the spread face. A source's revision folds into the proxy
  key, so a change rebuilds the static layers.
- Foliage side: `StoredShadowSource` (`stored_shadow.rs`, `shaders/stored_shadow.wgsl`): `cs_cells`/`cs_plants`
  cull cells and plants against the face's orthographic frustum (not the camera's), gated by the face's dirty
  bit (`FACE_REGION_GATES[2]`) unless the layer is being rebuilt; perspective faces list nothing. The listing
  reuses `record_expand` with one band. Registered by the `foliage_stored_expand` node.
- Cost: no CPU work per plant or per object; per face a cell cull and an indirect plant cull on the GPU, only
  for faces whose static layer is drawn that frame. Rows grow from a 32 byte counter readback within the same
  row budget (`grown_rows`). Stats: `foliage.stored.shadow_plants`, `foliage.stored.shadow_rows`.
- Bug found by the test: the params uniform is bound as one row (48 bytes) so the dynamic offset fits the buffer.

Limits and open: far cascades only through the static layer; no near-field shadows (plants nearer than the
switch distance cast none); no traced sun shadows (`traced_shadows` still reads the object batch); no ray-scene
entry, so no GI bounce from or occlusion by stored plants; debug views not drawn; nothing run on a real GPU;
`stored_cull_expand_gpu` was failing on the tree draw in this tree while another change to the depth bins was
in progress (not from this slice).

### Black patches seen in the editor after 5c (investigation, 2026-12-09)

Live stats at the time (MCP `show_performance`): `foliage.stored.shadow_plants` 101,842 (the busiest face's
reach, near the camera's own 102,898 far plants), `shadow_rows` 1,048,576, `overflow` 0. The row count is the
grown allocation, not a cap: the log line `stored foliage shadows: rows 131072 -> 1048576 (505692 wanted, budget
1266204)` shows the largest face wanted 505,692 and got room for 1,048,576, so no face lost plants to capacity
(a face that did would show as light gaps, not black). Read-only captures at 445, 250, 200 and 120 m over the
same place show no large patches; small black spots appear only where the ground shows through a gap in the
canopy. Reading the code found no origin mismatch (rows and face matrices are both frame-relative; the origin
step test passes), no stale static layer (a face lists when its layer is cleared and redrawn, the same
condition the drawer clears by) and no solid-box caster (the impostor shadow caster discards a texel whose march
misses). What is left, unconfirmed: the patches are the correct sun shadows of the forest edge on clearings (the
shape of a conifer's silhouette), made black because a shadowed pixel receives only ambient, and the ambient
there is low (screen-space AO against a canopy 25 m taller). The check that decides it needs a debug view of the
sun shadow term (reserved, not built); until then this is a hypothesis, not a result.

### GI for stored plants (design, not built)

The ray scene is a hardware TLAS built on the CPU from entity rows (`meshes/host/src/ray_tracing.rs`,
`meshes_component::ray_scene`: `TlasInstanceInput` per caster, one BLAS per geometry, `RayInstance` rows for hit
shading). GI rays, the radiance cache and the shadow rays all read it. Stored plants have no row, so they
neither bounce light nor block rays. Evidence: `ray_instances 6`, `blas_bytes 18 MB`, `tlas_refits 0`.

Options, cheapest first:
1. Per-cell canopy proxy in the TLAS: one TLAS instance per stored cell in range (about 1,300 cells in the camera's
   range, 6,400 tested), a shared box BLAS scaled to the cell's canopy bounds, a masked material row whose alpha is
   the cell's density and whose albedo is the types' mean atlas colour. CPU cost is per cell in range, not per
   plant, and only when the set of cells in range changes (the eye moves a twentieth of the culling radius, as
   the entity projection already does). Needs: a seam in the ray scene for a plugin to offer extra TLAS
   instances and `RayInstance` rows (`helio_mesh_api`, owned by the meshes), a per-cell summary the foliage
   plugin keeps (bounds of the plants, density, mean colour) beside the packed file, and a program for the proxy
   material. Not testable on the software adapter (no ray tracing there); it needs the real GPU.
2. Inject the canopy into the radiance cache: cells' summaries as emitters/occluders consulted by the cache's
   own march. Smaller, but it changes the GI plugin's trace shaders (`plugins/vendor/gi`), another owner, and
   still needs the per-cell summary of option 1.

Chosen: option 1, as a seam plus a foliage-side offer. Not built in this slice: it needs the real GPU to check
(hit shading of a masked box, TLAS update cost) and a change to the meshes' ray scene that the meshes' owner
should review. Until it exists the ground under the forest is lit as if open to the sky (no bounce, no
occlusion beyond the screen-space AO).

## Classic near drawer (flag off draws real geometry near): state and plan (2026-12-09)

Slice (a), built and compiling: the meshes' second instance source for the classic G-buffer drawer
(`helio_mesh_api::ClassicSources`, `ClassicInstanceSource`, `ClassicSourceBuffers`; `GBufferPass::classic_sources`; nodes
`gbuffer_classic_sources` at drawer order 5 and `gbuffer_classic_sources_feedback`). A source lists `GpuInstanceData`
rows, a visible index list, indirect draws (one a mesh section) and the material keys with the contiguous range of
draws each owns; the drawer issues them after the batch with the same program and pipelines and joins the graph only
while a source is `live()`. Sun shadows of offered instances stay in slice (d) (`ShadowCasterSource`).

What the rest needs, found by reading the code:

* (b) the provider. Pool ranges of a mesh's sections exist only for meshes bound to a scene object
  (`static_objects` rows, a section a row, SceneDB's residency), and the material key of a draw
  (`material_class`, `graph_hash`) is what the object batch derives from the material rows. A provider therefore
  needs a hidden proxy object a plant type (one, not one a plant), suppressed from the batch like a virtual-geometry
  object, whose first-section row and section count `OWNED_GEOMETRY` publishes (the rows already carry
  `section_first`/`section_count`), plus the CPU's material keys of its sections handed back through the want
  (as `ImpostorWant::key`). Spawning the proxy objects from the meshes' host and deriving the keys is unbuilt.
* (c) foliage: keep `CLASS_NEAR` for flag-off layers while a type's classic sections are resident; an expansion that
  writes one draw per (type, section) and `GpuInstanceData` rows from the section templates, offers them as a
  `ClassicInstanceSource`, and a near cap by a distance limit that tightens while last frame's near count is over the
  cap (farthest dropped first, no sort). Dissolve band and hysteresis come from the impostor switch already in the
  cull (`dissolve_band`).
* (d) shadows: near plants as a classic list in `ShadowCasterSource` (the lighting agent owns `stored_shadow.rs`).

Settings planned for these slices (registered only when their code lands, no dead setting): `near_geometry` (bool,
true), `near_max_distance` (m, 150), `near_size_scale` (bool, true), `near_max_plants` (4096), `near_hysteresis`
(fraction, 0.15), `plane_cards_double_sided` (bool, true). None exists yet.


### Reference comparison for the near drawer (2026-12-09, both references read)
Read: the native reference's LOD section, its instance-list builder and its any-hit/intersection hand-over. The web
reference (`...\fab-forest\refsrc`) does not exist on this machine (checked the bench folder and the usual checkout folders); nothing
was taken from it. No code copied; the points taken:

| What | Reference | Ours before | Decision |
|---|---|---|---|
| Hand-over distance | per plant: 44 m times the plant's LOD scale (height / 16 m, clamped 0.25..1.2; grass at least 0.4), so a 32 m tree switches at about 60 m and a fern at 12 m; real grass cards to about 20 m | one 150 m for everything | size-scaled is the default and the base distance drops: `near_distance` 48 m times the scale (was `near_max_distance` 150 m flat). A big tree is meshed to about 58 m, a shrub to about 15 m |
| Transition | stochastic per-pixel dissolve over a 12 m band; both copies exist in the band and share one random number per pixel and plant, so exactly one answers each pixel; fade computed from exact distance each frame | the impostor switch in the cull, a hard class change | adopt: `near_dissolve_band` 12 m. The classic drawer and the impostor march use one hash of (pixel, plant, frame) against one fade of the exact distance. Needs a per-instance fade the classic G-buffer fragment reads (slice c) and the same fade in the impostor march |
| State | CPU per-plant state machine with hysteresis, list rebuilt on change | GPU cull each frame, hysteresis 0.15 | drop hysteresis: a fade that is a pure function of distance cannot flicker and our cull is per frame on the GPU, so `near_hysteresis` is not registered |
| How many near meshes | no cap on count; an 8 M instance budget guards long distances | 4096 cap, farthest-first | keep a cap as a guard but follow the distance as the real bound: `near_max_plants` default 8192 |
| Instancing | one TLAS instance per mesh part, same few meshes thousands of times | one indirect draw per (type, section) | same idea, ours is the classic indirect structure |
| Shadows | near meshes are real instances, shadow rays see them; impostors cast through the ordinary shadow ray; no dissolve for shadows | slice (d) | near plants cast without dissolve; in the band both cast (the union, no darkening). Same distance as the draw |
| Alpha-tested cards | non-opaque instances with an alpha any-hit | plane cards: check in (c) | alpha cut in the G-buffer fragment, double sided (`plane_cards_double_sided`) |
| Impostor cost | atlas resolution scaled by LOD scale (small plants switch earlier, need less) | one atlas size | noted for the impostor plan, not part of this slice |

Settings planned after the comparison (registered when their code lands): `near_geometry` (true), `near_distance`
(m, 48, times the size scale), `near_size_scale` (true), `near_dissolve_band` (m, 12), `near_max_plants` (8192),
`plane_cards_double_sided` (true). Replaces the list above (`near_max_distance`, `near_hysteresis` are gone).

#### The web reference, read after the native one (it is at `...\fab-forest\refsrc`, `RESULTS-near.md`, `HARNESS.md`)
Its numbers settle several choices (measured by it on a 5080 at 1080p; not our numbers, ours are still to be taken):

* **Distance and band confirmed**: meshes within 50 m, band 12 m, scaled per variant: our `near_distance` 48 m and
  `near_dissolve_band` 12 m, size-scaled, agree with both references.
* **A hard switch pops, a per-pixel dissolve does not**: hard switch 161 levels change in one frame (a tree jumps),
  per-pixel dissolve 27, lost in the frame's own noise; with a temporal pass 0.84. The dissolve hash must change with
  the frame (a fixed one per pixel was as good, 29 against 27, but only with the temporal pass). Taken: our dissolve
  varies with the frame and relies on the existing temporal pass.
* **Per-part frustum culling is the big win** (17.0 to 6.6 ms at the floor); a perfect occlusion test would save at
  most 1.4 ms; so no occlusion culling for near plants (the cull already tests the frustum per plant; per section is
  the next refinement if a section list shows cost). Indirect versus direct draws: same cost at 57 draws; ours stays
  indirect because the GPU cull fills it.
* **Reduced levels by pixel size**: a merge grid of about one pixel is the default; coarser (two pixels or more)
  visibly changes the picture (11.5 levels) and the cost stops falling below about 15 M triangles because the leaf
  fragments remain. Taken: near plants pick a level by pixel size (the authored LOD seam, `LOD.md`), never coarser
  than one pixel by default: planned setting `near_pixel_error` (px, 1.0), registered with the level choice; slice (c)
  first draws the full geometry.
* **Leaf cut-outs**: a fixed 0.5 alpha test thins the far forest and shimmers; a stochastic (blue noise) threshold
  plus the temporal pass keeps the coverage at the same cost; alpha-to-coverage costs 4 ms more. Taken: planned
  setting `near_leaf_alpha` (`hashed` default, `test`), registered when the G-buffer cut-out lands in (c).
* **Mesh brighter than its impostor without shadows or occlusion** (11.6 levels in tone): at the hand-over a soft
  step across the band. Slice (d) (near plants cast) and our traced occlusion are what close it; check it in the
  plane-card shading review.
* **Cost follows the leaf fragments, not triangles**: a plant cap, not a triangle cap, stays the guard
  (`near_max_plants`); take the real numbers on a GPU before changing the default.
### Settings added (2026-12-09, the user's standing directive: every trade-off is a project setting)
Each is a real setting of the settings system (no environment variable), documented in `.agents/SETTINGS.md`,
default quality-first and no added cost.

| Setting | Default | What it decides |
|---|---|---|
| `foliage.thin_distant_impostors` | off | when the rows are not enough, drop the smallest plants on screen by a stable rank and enlarge the rest (otherwise the farthest band is not drawn); off keeps every plant at its size |
| `foliage.impostor_row_budget_mb` | 256 | memory the stored impostor rows may grow to (212 bytes a plant, about 1.26 M plants) |
| `foliage.impostor_depth_bands` | 8 | depth bands the impostors are drawn in, nearest first, each holding as many plants (1 to 8; 1 is no ordering) |
| `foliage.impostor_row_shrink_frames` | 600 | frames of needing under a quarter of the rows before they shrink to the need (0: never); growing is at once |
| `impostors.settle_magnified_coverage` | on | a pixel smaller than an atlas texel draws its edge at the ramp's middle instead of a random level (no texel-wide dither band) |
| `impostors.mip_bias` | -0.75 | unchanged: the atlas level a pixel reads, negative is sharper and shimmers more under motion |

Frame-time reading: the editor numbers that showed 31 to 42 ms GPU and a 36 to 43 ms submit were taken with
`gpu_pass_stepping` on (see `MESH_IMPOSTOR_PLAN.md`, "Render CPU per frame"). Take the next ones with it off.

## Settings added (standing directive: every uncertain choice is a project setting)

All in the `foliage` group (`FOLIAGE` in `feature/place/src/settings.rs`, project settings; no environment
variables), defaults quality-first:

| Key | Default | What |
|---|---|---|
| `stored_shadows` | on | Stored plants cast the sun's shadows at the far cascades (static layer). Off: the shadow source is not offered, nothing is listed or drawn. |
| `stored_shadow_row_budget_mb` | 256 (16..2048) | Memory for the shadow casters' rows, 212 bytes a plant; rows grow to what the busiest face needs up to this, plants past it cast no shadow and are counted (`shadow_plants` against `shadow_rows`). |
| `leaf_transmission_lobe` (group `shadows`, "Crown Back-Light Lobe", `lights/api/src/settings.rs`) | on | Light through an impostor crown is a broad lobe of the sun's angle to the crown's normal (`(1 - cos) / 2`, both sides) instead of one leaf's cosine: back-lit crowns glow, no hot patches. A few ALU on impostor pixels, no memory. Set by `SURFACE_FLAG_BROAD_TRANSMISSION` (the impostor G-buffer marks every two-sided texel) and read by the lighting. Not in the ray hit shading (impostor texels are not ray hits). |
| `volume_density_scale` (group `ray_tracing`, "Traced Volume Density", `meshes/feature/rays/src/settings.rs`) | 1.0 (0..2) | Times the density of the coarse volumes the traced scene holds (a forest's canopy, one box a cell) within the culling radius. 0 leaves them out; higher darkens the ground under them more. Live. It replaces the foliage group's two canopy settings (`canopy_gi`, `canopy_gi_density_scale`), which only the meshes' ray scene could have read and which meshes cannot depend on. |

The foliage group no longer declares them (removed with the consumer; see "GI seam and per-cell canopy"). The impostor rows keep `impostor_row_budget_mb` and
`thin_distant_impostors`.

## Debug views for the black patches, and what exists (2026-12-09)

The lit surface's shadow term and the ambient-only view already exist in the deferred lighting pass (debug
modes, View menu "Lighting"): `Shadow Heatmap` (10: white lit, black shadowed), `Direct Lighting` (22),
`Indirect Lighting` (23: the sky ambient or GI diffuse alone, no sun), `Combined AO` (12) and `GI vs Sky Ambient`
(29). A black patch is classified by comparing 10 and 23: black in 10 and bright in 23 is a correct sun shadow
with ambient present; black in both is too little ambient (look at 12 for the AO, 29 for GI). The per-face
split of the stored plants' shadow lists is in the stats `foliage.stored.shadow_faces` (faces the last readback
listed), `shadow_plants` (the busiest face) and `shadow_plants_all_faces` (their sum); a face far below its
neighbours listed little. No new pass was written: a screen painting of per-face counts would need the
deferred pass to know which face each pixel samples, which it does not publish.

## GI seam and per-cell canopy (built: seam, summary, offer, ray-scene consumer; consumer not run on a GPU)

Built and unit-tested without ray tracing:
- `helio_mesh_api::CanopyVolumes` (`meshes/api/src/canopy_volumes.rs`): a component an owner puts on its own
  entity, holding an `Arc<dyn CanopyVolumeSource>` (`revision`, `volumes_near(eye, radius, out)`); `CanopyVolume`
  (world centre, half extents, density) with the unit-box transform frame-relative like every traced instance.
- `foliage_component::canopy` (`component/src/canopy.rs`): `cell_volume` turns a `StoredCell` into a box from
  its own bounds (footprint grown by the types' mean radius, open trunk space under the crown of a tall cell,
  density the plants' discs' share of the footprint), `StoredCanopy` keeps the summary, built on the first ask,
  answers the cells in range. `Wants::apply` puts it on each bound layer's entity and takes it back with the
  layer. Cost: the cells (about 6,400 for the 10 km level), never the plants; nothing is built until asked.
- The consumer, `meshes_component::canopy_scene` (pure slot/row maths, 6 unit tests) and four hooks in
  `ray_scene.rs`. Additive: no entity slot index changes. The volumes are a **tail** of the TLAS's slot lists
  (`slots`, `instances`, `masks`, the table's tints) with the sentinel entity `Entity::DANGLING`, which no
  `entries` key equals. Before a mesh joins or leaves a slot (`leave_slot`, `admit_built`) the tail is taken off
  (`detach_canopy`: rows removed last-first, lists truncated, moved slots past the end dropped); `sync_canopy`,
  run at the end of `prepare` before the table upload and TLAS build, puts it back when the wanted volumes, the
  frame origin or the density setting differ from what it was made from (`TailKey`). Gathering reads one
  `CanopyVolumes` component per owner a frame (a query of a handful of entities) and asks the sources for the
  cells in range only when the eye moved a twentieth of the culling radius or a source's revision changed; at most
  4,096 volumes (the nearest). No per-frame work in the number of plants or meshes.
- A volume is an instance of one shared unit-box BLAS (8 vertices, 12 triangles, built once, non-opaque so the
  any-hit path sees it) with a `RayInstance` row flagged proxy and two-sided, its transmission what a ray keeps
  crossing a face (sqrt of 1 - density times 1.0/0.8/1.0 for red/green/blue, never below 0.02: leaves stop red and
  blue most). The box vertices and indices are published as `ray_proxy_vertices`/`ray_proxy_indices` while a
  volume is held (these pools were otherwise the standalone projection's). Rays therefore pass a canopy box
  tinted, as they pass glass: GI and sun rays are darkened and green-tinted by the canopy above. The volumes
  bounce no light of their own (no shaded hit surface, no emissive), which is the trade-off against a real cut-out
  surface row: a surface row needs a material row and a program, which a volume does not have; a first real-GPU
  run decides if the missing green bounce matters.
- Stat `meshes.ray_canopy_volumes`; `meshes.ray_instances`, `instance_count()` and `Stats::traced` count meshes only.

**Not verified**: everything past the maths. The consumer has not run on a ray-tracing device (the software
adapter has none); the TLAS build with a non-opaque proxy BLAS, the any-hit transmission of a proxy row under the
GI passes (`ray_surface.wgsl` proxy path reading `proxy_vertices`), and the pools being published only while a volume
is held are all unproven. The standalone projection (`meshes/host/src/ray_tracing.rs`) has no consumer.

### Real-GPU verification plan (the consumer is built, never run on a GPU)

Setup: ray tracing on (the project's GI settings), the 10 km level loaded, camera on the forest floor near a
clearing's edge. Settings: `ray_tracing.volume_density_scale` 1.0 for "after", 0 for "before" (live, no restart).
Read `show_performance` and `engine.log` each time; screenshot the same camera for each setting.

1. Counts. `meshes.ray_canopy_volumes` is the number of cells within the culling radius (hundreds, at most
   4,096; 0 with the scale at 0 or a level with no stored layer). `meshes.ray_instances` is unchanged by the
   scale. `tlas_builds` and `tlas_refits`: the volumes appear in one full build when they are gathered or put
   back, then refits; `tlas_builds` must not climb every frame while standing still (a rising count would mean the
   tail is detached and re-attached every frame: `canopy_stale` never clearing).
2. Shadow heatmap (10) against Indirect Lighting (23) under the canopy: 10 shows the sun's shadow of the plants
   (the stored shadow source); 23 is the ambient. Before (scale 0): 23 is the same sky-lit value under and beside
   the forest. After: darker under the canopy with a gradient to the clearing's edge, and the sun term in 10
   unchanged by the scale. `GI vs Sky Ambient` (29) reads darker than sky under the canopy after, equal before.
   Combined AO (12) is independent of this and shows what is left when 23 and 29 are not the cause of a dark patch.
3. Tint: with density 1.0 ground under dense canopy is slightly green-biased in 23 (green passes most), never
   black (floor 0.02 a face). Scale 2.0 darkens more, 0.1 nearly removes it.
4. Cost: GPU ms of the ray passes (`MeshRays gi`, `MeshHitSurfaces gi`, the GI passes in the frame profile) at
   the same camera with the scale at 0 and at 1.0. Expected: a little more for the rays that cross boxes (any-hit
   candidates); a large rise would mean the non-opaque proxy any-hit is hot and the volumes should be fewer or
   opaque-with-mask. The CPU side: `ray_scene: canopy volumes` in the profiler is near zero on a still frame.
5. Failure checks: no `TLAS failed`/`box BLAS could not be built` warning in `engine.log`; no validation error naming
   `ray_proxy_vertices`, `ray_proxy_indices` or the transforms buffer; no box visible in `Ray Trace vs Raster`; a mesh
   added or removed in the level (move or delete one) does not corrupt the volumes (the tail is detached and
   re-attached the same frame: the count of volumes is unchanged afterwards).
6. If the volumes show as dark boxes or the any-hit path ignores the proxy row: set the scale to 0 (the
   consumer is then inert) and report which view shows it.

## Hi-Z (2026-12-09): the stored cull no longer tests plants against the last frame's depth

Symptom (10 km v2 level, three layers, `viewport_screenshot` at 40, 260, 62): the forest is mostly missing;
whole cells stay, and the plants along the screen edges stay, the interior goes. The same picture twice in a
row, and looking straight down (pitch -1.4) shows the same edge band (as wide as a plant's footprint).
That signature is the Hi-Z test: it can only reject a sphere whose whole footprint is on screen
(`foliage_visibility.wgsl`, `uv_min >= 0 && uv_max <= 1`), so anything touching the screen edge survives.
Stats at that view: 1087 of 6423 cells listed, 749,018 plants tested, 85,995 listed (88% rejected after the
cells were kept), none by the frustum or distance in the sense of the picture.

What a test against the previous frame's depth needs and does not have: that depth is this view's. It is
the last frame's, drawn from another camera or size after a teleport or a screenshot, and tested with this
frame's `view_proj`; and the plant's sphere (type sizes in the files are the generator's default 8 m
radius, 16 m height for every type, while `beech_B` measures 12 m across and 23.7 m high) does not bound
what is drawn, so a canopy of nearer neighbours or the plant's own crown hides it from above. I could not
run the editor, so which of these the build hit is not proven; both are removed by the same change.

Reference: the web reference's far field measured a depth pyramid per tile ("c_hiz", RESULTS-far.md): it
hid no work, the depth test of the draw already rejecting hidden samples. A far plant here is one impostor
row; the expansion thins the smallest octaves first when the rows run out.

Change: `stored_cull.wgsl` has no `hiz_occluded` call in `cs_cells` or `cs_instances` (the bindings stay,
the layout is unchanged). Test: `a_step_of_the_frame_origin_moves_no_plant` now runs its moved frame with
`hiz_valid = 1` over a pyramid that is the nearest depth everywhere, and asserts the same plants are listed
as with no pyramid.

Open: occlusion of far plants behind terrain is not culled any more; measure the rows' demand
(`foliage.stored.listed` against `instance_capacity`) in the editor before bringing a test back, and if it is
wanted, test with `prev_view_proj` (the camera that drew the depth) and a bound from the mesh's own extents
(the impostor atlas holds them), as the virtual geometry cull's first phase does.

## Lighting and shadow of far plants against two reference implementations (2026-12-09, read, not yet acted on)

Read: the native reference (shaders `impostor.rchit`, `main.rgen`) and the web reference's canopy study
(`RESULTS-canopy.md`, `canopy-study/REPORT.md`). No code copied; the comparison is of what each does.

| Concern | Reference | Ours | Gap |
|---|---|---|---|
| Sun shadow of a far plant | A traced shadow ray per pixel marches the plant's own impostor layers: self-shadow and plant-on-plant shadow, soft because a crown is porous. The web one, far away, uses a canopy height map with max mips and a fitted extinction: a ray crossing a crown is attenuated, not blocked, and starts a tenth of a crown width past its own crown. | The cascade shadow maps draw each plant's impostor surface by tracing it (`impostor_shadow.wgsl`, stochastic per texel), so entity plants are in the maps; stored plants were not before slice 5c, which added them (`stored_shadow.rs`). Binary depth with a stochastic per-texel draw: soft edge, no attenuation through a crown. | The v2 ground screenshot predates 5c. With 5c a stored crown shadows the ground; a crown is dark where its density is high (binary), where the references' is 0.5 to 0.8 lit (they measured crown sun visibility 73 to 102 of 255). Candidate, no added cost: sample the stochastic draw with the crown's coverage as the pass probability so a dense crown passes some light; verify on the GPU with debug view 10. Not done: it changes the look of every entity impostor shadow too. |
| Ground ambient under the canopy | AO rays of 30 m from a ground pixel (the canopy overhead blocks most sky), plus a baked per-texel cosine sky visibility (`a * mix(0.7, 1, skyVis)`) on the plants. Ground under a canopy is properly dark. | Baked per-texel occlusion on the plants (`surface.ao = hit.occlusion`); the ground has nothing that knows a canopy is above it, except the new ray-traced volumes (needs ray tracing). | This is the visible flatness in v2: ground and grass lit the same under and beside the forest. The consumer built here darkens it when ray tracing is on. Without ray tracing nothing does; an analytic term would need the canopy volumes in the deferred pass (a per-cell box test against the ground point's sky cone), not built. |
| Leaf transmission | Back-lit crowns glow: a per-species transmission colour times a broad lobe (`0.25 * (1 - ndl)` for an impostor, half the peak of a mesh leaf's), shadowed by the sun visibility. | Not found in the impostor G-buffer or its lighting. | Crowns look flat in v2 against the sun. Needs a G-buffer material flag and a lighting term: a cost of a few ALU in the deferred pass, no memory; not built because the G-buffer layout is owned by the lighting plugin. |
| Crown normals | The averaged baked normal is shortened to its length (the spread), so Lambert gives the mean diffuse over the leaves. | Stochastic draws of the normal's spread, which shows as speckle (the dotted trunks and crowns in v2). | Taking the mean normal would remove the speckle at no cost and match the references; it trades the noise for a flatter crown. Not changed. |
| Far thinning | Far trees are dropped and the rest are tinted by a geometric-optical stand model (lit share, shaded ground), so brightness is kept. | `thin_distant_impostors` thins without a brightness model. | A thinned forest gets brighter in its shadow term than the full one: worth the same lit-share compensation. Not built. |

What closes the v2 flatness, in order: (1) the 5c sun shadows (built, GPU unverified), (2) the canopy volumes in the
ray scene (built, GPU unverified), (3) leaf transmission and the mean normal (not built), (4) crown porosity in the
shadow draw (not built). Verify (1) and (2) with the plan above before spending on (3) and (4).

### Real type sizes and the occlusion setting (2026-12-09)

Type sizes. The converter (`foliage_component` example `convert_level`) gave every type the placeholder 8 m
radius and 16 m height: `gltf_size` read every `VEC3` accessor and failed on the first one without bounds
(normals), so each mesh fell back to the default. It now reads the `POSITION` accessors of the glTF's
meshes only (`stored_level::gltf_size`, test `a_plants_size_is_the_bounds_of_its_positions_not_of_its_other_accessors`),
and warns for a mesh without a glTF. The cull, expansion and proxy read the sizes from the type table, so
they follow the file; no shader changed for it. `forest_full_10km_v3.level` and
`forest_full_10km_v3_{trees,shrubs,ground_cover}.foliage` (bench project) are the 10 km level converted with the
real sizes (alder_A 5.5 m radius, 16.4 m high; beech_B 6.2, 23.7; shrubs 1.3, 1.7; ground cover 1.7-1.9, 0.3-0.8);
v2 is untouched. The sphere convention is unchanged (`stored_sphere`: radius `max(radius, height / 2)` around
the half height), which the near/far switch ratio depends on; a bound that holds the box's corners would be
`sqrt(radius^2 + (height / 2)^2)` and is used by the occlusion test only.

Occlusion. Setting `foliage.stored_occlusion` (default off). On: `stored_cull.wgsl` drops a cell or plant when
the previous frame's depth proves it hidden: `hiz_occluded_in(prev_view_proj, ...)` (the matrix that frame drew
the pyramid with, rebased to this frame's origin), a sphere a quarter wider than the box's bound. It is
the previous frame's depth, so after a camera cut (a new view's first frames) a plant can be dropped for a
frame; the cost saved is rows and draws, which has not been measured on the 10 km view (it is off until it is).
Test: `the_occlusion_setting_drops_only_what_the_previous_depth_hides`.

## Sun mode decides which shadow code runs (2026-12-09, found reading the bench project's settings)

The bench project sets `shadows.sun_mode = "rays"` (also the default in `ShadowSettings`): on a device with ray
queries the primary sun's shadow is a ray from each pixel against the TLAS (`sun_traced` in the deferred
lighting reads `sun_visibility`; no cascade is read for the sun). Consequences:
- Slice 5c (stored plants in the cascaded shadow maps) does not shadow the sun in that configuration: the maps
  stay the shadow of local lights and of the sun only with `sun_mode = maps` or on a device without ray queries.
  Stored plants shadow the sun only through the TLAS, that is through the canopy volumes
  (`meshes_component::canopy_scene`, built, density setting `ray_tracing.volume_density_scale`). So the flat,
  shadowless ground in the v2 screenshot is expected until the volumes run on a GPU; 5c cannot be its fix and
  cannot be the cause of anything seen with `sun_mode = rays`.
- The shadow maps' `max_distance` is 500 m there; the far cascades the plan assumed are not drawn past it.

### The dark parallelograms and near-black facets (aerial and terrain views), classified by reading only

Not classified on the live editor: its screenshot tool was stuck (`a screenshot is already being taken`, viewports
#1 and #2 never drew a frame, #3 stopped at 1,620 frames) from the first call, so no debug view could be captured.
What the code and the level say:
- With `sun_mode = rays` the sun's shadow at every pixel is traced against the TLAS. The TLAS holds `terrain.mesh`
  (600 m square, high resolution) and four far meshes `far_0..far_3` (a ring from 297 m to 5 km, 34,974 vertices
  each, heights up to about 300 m), all static and large, so the culling angle keeps them traced
  (`culling_radius` 300 m, `culling_angle` 1 degree). A far hill's coarse triangles therefore shadow the forest and
  the terrain behind them along the sun's direction (Sky at yaw 205, pitch -44): straight-edged, sun-aligned bands
  of the size of the far mesh's triangles (about 100 m), dark over trees and ground alike. That matches both
  screenshots and is not a shadow-map tile footprint (the rays mode reads no tile) and not the stored-plant
  shadow source (it draws only into the maps).
- What would separate that from a bug, in the live editor: `level_editor_set_session_setting owner=shadows
  key=sun_mode value=maps` (session only), same camera, screenshot with view 0 and view 26 (sun visibility) and 10
  (shadow heatmap). If the bands are gone with maps, they are ray-traced shadows of the far/terrain meshes; if
  they stay, they are in the maps (then look at `foliage.stored.shadow_faces` against `shadow_plants_all_faces`
  and view 10 per cascade). Then set the setting back to `rays`.
- If they are the far meshes' shadows, the options are a project decision, not a renderer bug: (a) sun rays skip
  the far ring (a ray-tracing mask for far meshes), at the cost of no hill shadow from them; (b) a finer far
  mesh; (c) a fill so a shadowed pixel is not near-black (ambient under hill shadow: look at views 23 and 29
  there). Not built.

## Night directive: the reference-derived candidates (state)

1. Leaf transmission lobe: built (above). `SURFACE_FLAG_BROAD_TRANSMISSION` (64) in `gbuffer_surface.wgsl` and
   `surface_flags::BROAD_TRANSMISSION`; `bsdf_eval_prepared` adds `subsurface_color / pi * (1 - cos) / 2` for
   two-sided surfaces carrying it; the deferred lighting clears the flag when the setting is off; test
   `lights/feature/deferred/tests/broad_transmission_gpu.rs` (software adapter: back, along the normal, 60 degrees
   either side, the one-leaf lobe unchanged without the flag, no effect without two sides). Not verified on a GPU:
   the look. The sampler (`bsdf_sample`/`bsdf_pdf`) does not know the lobe; it only matters to path-traced
   consumers, which never see an impostor texel.
2. Non-RT canopy occlusion in the lighting: designed, not built. Data: the CPU already has the volumes
   (`CanopyVolumeSource::volumes_near`). Rasterise them on regather (not per frame) into a top-down grid
   (128 x 128 texels over 512 m, bottom, top and density a texel, 128 KB) published as a graph buffer under a
   `lights` api key and read by the deferred lighting as an optional storage binding (group 3, binding 7, with a
   zero-sized stand-in as the indirect-diffuse buffer has); in the pixel's ambient, 5 loads (up, and four
   tilted samples) give sky visibility `exp(-density * overlap)`, multiplied into `ao_combined` by a
   `canopy_occlusion` strength setting. It needs a host publisher in `meshes_component` (it owns the world
   query) and the layer rule keeps the lighting free of any kind. Blocked here by the live editor being unusable
   for checking the look; the plumbing is about 300 lines in four crates.
3. Crown porosity in the shadow draw: not built; with `sun_mode = rays` it would not change the sun (see above).
4. Lit-share compensation for thinned plants: not built; no brightness model exists to compensate yet.

## Ray-traced sun: far terrain shadows and canopy volumes (state)

Cause of the large hard-edged dark wedges in `sun_mode = "rays"`: the sun's rays ran to the horizon
(`SUN_RAY_FAR`), so the coarse terrain and far-ring meshes in the TLAS shadowed the near scene
(confirmed live: rays shows them, maps does not).

Settings added (shadows group, quality-first defaults):
- `sun_rays_within_shadow_distance` (default on): the sun is traced only within `max_distance` of the eye
  (fading over the last fifth); past it a pixel is lit unshadowed and rays are no longer than it. Far pixels
  cost no rays. Off: every pixel to the horizon.

Canopy volumes in rays mode: the sun counts a volume's front faces only (`RAY_INSTANCE_VOLUME`, 64), so a crown
inside its own cell box is not darkened by it; the least a face lets through is 0.15 (a dense canopy keeps about a
fifth of the light on the floor). `ray_tracing.volume_density_scale` still scales it.

Verified: unit/software tests (params layout, WGSL constants, shaders validate, settings defaults). Not verified:
the new build live (the running editor predates it; images before: review\night1\v4_aerial.png, f_*.png,
g_floor_*.png). meshes_component host tests need the impl DLLs built with the same selection.

### Reference check for the sun-ray range (web reference, shadows results)

The web reference traces its sun shadows only within a distance of the camera (250 to 2000 m tried; it
recommends tracing to about 2 km and cross-fading to a statistical far-field model over 2 to 3 km), and beyond
it uses a stand-in: the ground darkened by canopy cover (sun 1 - 0.8 x cover), plants fully lit. It also tried
the terrain's own shadow and judged it a loser as built (false hits near the ray start). Ours matches in
shape: a distance limit with a fade to unshadowed (`sun_rays_within_shadow_distance`).
Deviations: (1) our range is the shadow distance (500 m default), not 2 km, because the ring's wedges start
inside 2 km here and the setting reuses the one distance the user already tunes; a separate longer range is
a follow-up setting. (2) We trace the terrain (the reference does not); the range removes its far wedges only.
(3) Beyond the range we leave the sun unshadowed; the reference's cover-based ground stand-in is the same as
night-directive item 2 (not built).

## Cost savers from the references (2026-12-09, read before design; nothing built yet)

First aerial reading on the v2 level (38.4 ms GPU, unreliable: the viewport was forced to keep rendering): StoredFoliageExpand 13.2 ms, impostor G-buffer 10.4, StoredFoliageCull 2.4; 3.49 M plants listed, 1.27 M rows, 2.22 M past the rows (`thin_distant_impostors` is off, so they are dropped). Centre high: G-buffer 10.5 ms for 0.94 M plants. A clean five-camera sweep waits for the editor restart.

What the references do, and what ours has:
- Handover by crown size in pixels, each plant at its own size inside a band (web `in_far_field`: `wpx < px * (1 + band * (2h - 1))`, `h` a hash of the plant's seed; 2 px, +-25%, cost 0.17/0.54/0.72 ms at 1/2/4 px). Ours: `switch_pixels` and `dissolve_band` already do this for near/impostor; there is no tier below the impostor, which the standing rule keeps (no extra tiers).
- Thinning by rank inside a tile, weight-compensated (web `thin_keep`: keep the first `u` of the tile's order, fade the last, area x 1/u). Ours: `thin_distant_impostors` thins by size octave when rows run out; off by default. Candidate: also thin by distance and size before the rows run out, as a setting (quality-first default off).
- Tile cull before records: frustum and distance per 256 m tile. Ours: `cs_cells` per 128 m cell already; at the aerial camera 5375 of 6423 cells pass, so a frustum test saves little there, only at ground cameras.
- No Hi-Z in the far field (web: it "hid no work"); already removed here.

### Native reference, cover stand-in and the trace range (as built)

Native reference (read: `shaders/main.rgen`, `src/world.rs`): it traces the sun to 10 km over everything, terrain
included, with the instance mask excluding a tree's own impostor from its shadow ray (self-shadow from baked
directional visibility), the ray origin pushed off the surface along the geometric normal by an amount that grows
with distance (and a larger sag allowance for coarse ground meshes). Our pass already scales its offset with
distance; the self-exclusion is the impostor agent's. The native canopy cover grid (2048^2 splat of crown radii,
blurred) drives grass and ground masks, not the far sun.

(Later: the direct pass took the sun in r6 and `sun_ray_range` and `sun_volume_shadows` are gone. The cover
grid is read by `helio_mesh_api::CANOPY_COVER_SNIPPET` in the direct pass; no shadow ray meets the boxes.)

Settings (shadows group): `sun_ray_range` (m, default 2000, 0 = everywhere; replaces the boolean
`sun_rays_within_shadow_distance`) and `sun_far_cover` (default on). Ray tracing group:
`canopy_cover_radius` (m, default 4000, 0 = no grid).
Built: `meshes_component::canopy_cover` splats the sources' volumes top-down onto a 256x256 grid (bottom, top,
cover per cell; ~1 MB, rebuilt when the eye moves a sixteenth of the radius or a source changes, uploaded when
rebuilt or the frame origin moves) published as `helio_mesh_api::RAY_CANOPY_COVER`; `sun_rays.wgsl` `far_sun`
reads it past the range and in the fade: `1 - 0.8 x cover x depth into the canopy` (depth 1 at/below the canopy
bottom, 0 at the top). Deviation from the web reference: it knew which pixels were ground; our G-buffer holds
ground and crowns together, so depth into the canopy stands in for that.
Cost: nothing per pixel inside the range; the grid is CPU work on eye moves only. The 2 km range's ray cost is
NOT yet measured (editor stats needed). Risk: wedges closer than 2 km are no longer removed by the range; the
previous 500 m default removed them, so set `sun_ray_range` to 500 if they return.
Tests: canopy_cover (4), params layout, defaults, wgsl composition validates. Not run: anything needing the impl
DLLs (a rebuilt editor held `profiling_api.dll` locked); everything compiles (`cargo check --release --tests`).

### The band left after the range fix (live, 500 m build)

With `ray_tracing.volume_density_scale` 0 the dark band along the aerial view's foreground is gone
(`review\night1\k_novol_1.png`, against `v6_aerial.png` with the volumes on): it was the canopy volume boxes
(48 within the culling radius of the aerial eye) shading the crowns and ground behind them, with the box edges
as the straight edges. That build predates the front-face-only rule and the 0.15 floor
(`RAY_INSTANCE_VOLUME`, `LEAST_TRANSMISSION`), which are the fix; to be verified in the next build.

### Canopy boxes no longer shade the sun (live finding, 2000 m build)

The band survived the front-face rule and the 0.15 floor: with `volume_density_scale` 0 it is gone, with `sun_ray_range` 500
it stays (`review\night1\m_novol.png`, `m_range500.png`). Cause: a volume is a cell's axis-aligned bounds, so on a slope
(the river banks) it holds air above the crowns, and a dense cell's box is near-opaque to the sun (floor 0.15).
Fix: `shadows.sun_volume_shadows` (default off): the sun's rays pass the boxes; the canopy shadow in rays mode comes from the
cover grid instead (`far_sun`, now applied at every distance, `1 - 0.8 x cover x depth into the canopy`: the ground fully,
crown tops not at all). The boxes still serve GI rays. Trade-off: no dappled sun inside the near canopy from boxes (they never
gave any), only the cell-wide dimming at the grid's ~31 m cells.

## Line-for-line: near geometry, draw / cull / instance data / dissolve (near agent, 2026-12-09)

Read before any code. "Web" is `fab-forest/refsrc/harness/src/techniques/forest/` (raster, wgpu), "native" is `SmartImposter`
(ray traced). Paths are relative to each. What each does, and what ours does or will do:

| Step | Reference (file:line) | Ours | Same / different, and why |
|---|---|---|---|
| Which plants | web `near.rs:460-474`: grid of 32 m cells within `reach`, then per plant a squared distance test `far * lod_scale + 2 * radius * scale + 2`, cap `MAX_TREES` 8192 (`near.rs:17`). native `renderer.rs:2635-2652`: same grid, candidates within `(lod + band) * max_lod_scale + 4` | `stored_cull.wgsl` `cs_cells` (cell sphere vs frustum) then `cs_instances` (plant sphere vs frustum, class by `mesh_impostor_switch_ratio`); cap in the near expansion | Same shape (cells first, then plants), done on the GPU from the packed cell list instead of a CPU grid; the cap is `near_max_plants` 8192 as the web's 8192 |
| Distance scaled by plant size | web `near.rs:478` fade of `d / v.lod_scale`; native `renderer.rs:2672` `(lod +- band/2) * lod_scale` | the switch is a pixel width of the plant's sphere (`representation.wgsl:21-34`, radius over distance), so the distance already scales with the plant's size; one rule for objects, virtual geometry and stored plants | Deviation, forced by one owner: a second metre-based rule would have to agree with the impostor march's own ratio (`impostor_gbuffer.wgsl:150-161`), which reads the shared switch. So `near_distance`, `near_size_scale` and `near_dissolve_band` are NOT registered; the project's `impostors.switch_pixels` and `impostors.dissolve_band` are those settings for every kind |
| Fade / dissolve value | web `shared.wgsl:61-64` `band_fade` (smoothstep of `(centre + width/2 - d)/width`), `mesh.wgsl:77-80` `mesh_wins`: `lod_rand(px, plant, 1) < fade`; `shared.wgsl:56-58` the random is a hash of (pixel, frame, plant, channel). native `rt.glsl:97-106`, `tri.rahit:112`, `impostor.rint:190` | `representation.wgsl:69-74` `mesh_dissolve_level` (linear in the switch ratio) and `:97-115` `mesh_dissolve_mask` (16x16 Bayer shifted by a key of the sphere centre); geometry keeps a pixel where `mask < level` (`gbuffer.wgsl:312-315`), the impostor where `mask >= level` (`impostor_gbuffer.wgsl:161`) | Same principle: one number per pixel and plant read by both copies, so exactly one answers. Ours is integer and static in time (no frame in the hash), shared by every drawer already; a frame-varying hash is a separate change to that one function (web `RESULTS-near.md`: with the temporal pass 0.84 against 27 levels) and is not mixed into this one. The key is `mesh_dissolve_key(bounds.xyz)`: near rows carry the same sphere `stored_sphere` the impostor rows carry (`stored_instance.wgsl:78-80`), and `INSTANCE_FLAG_IMPOSTOR_READY`, so the classic vertex stage computes the same ratio (`gbuffer.wgsl:163-203`) |
| Instance data | web `near.rs:19-32` `TreeRec` 48 B a plant (position, scale, yaw, tilt, fade, data word, plant id, first part) and `near.rs:322` an 8 B `(tree, part)` vertex-stepped instance; `mesh.wgsl:148-175` builds the world position from them | the shared classic drawer reads a 208 B `GpuInstanceData` (`gbuffer.wgsl:208-297`) | Different, forced: the drawer's vertex stage is the one program of every material template; a vertex stage that decodes 16 B records would be a private drawer. The 208 B is paid only for the capped near set (8192 plants x sections x 208 B = 3.4 MB written a frame), never the file. The web's own numbers say the cost is in leaf fragments, not instance bytes (`RESULTS-near.md`) |
| Part culling | web `near.rs:483-494`: whole-in-frustum plants skip it, otherwise every part's sphere is tested (`frame.sphere_visible`); per-part cull took 17.0 to 6.6 ms at the floor (`RESULTS-near.md`) | plant sphere only (the cull), per section nothing | NOT ported, and the largest known gap: a mesh asset's `MeshSection` is a material split (bark, leaves), not a spatial part; there is no part table to test. It needs a cooked part table (index ranges with a sphere each) in the mesh asset, the same cook that `vg/build/src/parts.rs` begins. Until then the near set draws whole plants; the cap and the switch ratio bound the cost |
| Level of detail | web `near.rs:496-506`: per part, the coarsest level whose cell is within `k * distance * pixel_angle / scale` | none: the full geometry (the asset's level 0) | NOT ported: needs the reduced levels the web builds offline (`near_lods.py`); `near_pixel_error` is not registered (no dead setting) |
| Draw structure | web `near.rs:508-527` counting sort of (plant, part) by bucket, one indirect draw a (variant, level) bucket, `near.rs:540-562` binds a variant's vertex and index buffers once and issues its draws | one indirect draw a (type, material section); the draws are the section rows of the meshes' `OWNED_GEOMETRY_SECTIONS`; counting and rank on the GPU as `stored_expand.wgsl` `cs_count`/`cs_list` do for atlas slots | Same: instanced draws grouped by what shares geometry, the same few meshes thousands of times |
| Leaf cut-out | web `mesh.wgsl:84-122` hashed threshold (Wyman and McGuire) fixed to the surface in plant space, `:299-308` `opacity >= threshold` | `gbuffer.wgsl:394-399` and `:427-428` fixed `params.z` test | Ported as `RASTER_FLAG_HASHED_ALPHA` on the near segments only (`near_leaf_alpha` hashed, default): the same hashed threshold from the plant-space position's derivatives |

What this means for the reported cost and look: the references draw near plants with per-part culling and reduced levels; ours,
until a part table and levels are cooked, draws whole plants with full geometry inside the same switch. That is the honest reason
a near plant here is costlier per plant than theirs.

## Line-for-line: look and lighting (2026-12-09)

Analyst LOOK. Read-only: no engine code changed. Paths: native reference `the SmartImposter reference checkout` (`shaders/...`),
web reference `<bench folder>\refsrc` (`harness/src/...`), written `native:` / `web:`.

### What was and was not read (honest scope)

Read in full: native `bake.rgen`, `impostor.rchit`, `impostor.rint`, `taa.comp`, `resolve.comp`, the whole forest path
of `main.rgen` (lines 295-860 and 1100-1212: primary hit, shadow, direct, transmission, sheen, AO, ambient, haze, sky;
skipped the globe, water, sand, snow, cloud and aircraft branches, which the forest scene does not run), `shared.glsl`
`treeTint`/`dryTint`/`foliageLook`. Web: `forest/light.wgsl`, `forest/march.wgsl`, `forest/shared.wgsl`,
`forest/far_gbuf.wgsl`, `shaders/common.wgsl`, `shaders/env.wgsl`, `shaders/present.wgsl`, `near/temporal.wgsl`,
`tf_far_bake.wgsl`, `README.md`, the numbers of `RESULTS-combined.md`. NOT read: native `tri.rchit`, `globe.rchit`,
`atmosphere.glsl`, `renderer.rs`, `world.rs`; web `shadows/resolve.wgsl` (909 lines), `t5_canopy_*`, `mesh.wgsl`,
`near/*`, splat and far-field compute files. Ours read: `impostor_views.wgsl`, `impostor_march.wgsl`,
`impostor_gbuffer.wgsl`, `impostor_proxy.wgsl`, `impostor_shadow.wgsl`, `traced_core.wgsl`, `bake_trace.wgsl` (texel
resolve), `settings.rs`, `deferred_lighting.wgsl` (lines 575-1070), `sun_rays.wgsl` (grep + head), `stored_instance.wgsl`,
postprocess defaults, TSR header constants. NOT read: Helio's radiance cache / `MeshHitSurfaces`, `sky_radiance`,
`surface_ambient`, `traced_grid/screen/resolve.wgsl`, the foliage ground-cover shaders, the terrain material.
Pictures seen: reference `temperate8/4m` aerial, floor, canopy; ours `v7_aerial`, `w_default`, `w_settle_off`,
`v4_aerial_maps`. Ours and the reference are different cameras on different forests, so colour/contrast statements are
about the look, not a pixel diff. The editor was not run; no number below is a new measurement.

### The reference's pixel pipeline in one place (so the table reads)

Native, per primary hit (`main.rgen`): `direct = alb / PI * E * max(ndl,0) * sh` (503), `sh` from a traced shadow ray
through every tree's own impostor (487, 3-view layered march `impostor.rint` shadow branch), leaf transmission
`transW = imp ? 0.25 * (1.0 - ndlDir) : ...; transTerm = pl.trans * 2.0 / PI * E * transW * sh` (580-581), a Fresnel-only
sheen for glossy impostor leaves `specTerm = E * (IMP_SHEEN * F / (8.0 * PI)) * sh` (596), then
`vec3 skyUp = vec3(0.13, 0.20, 0.36), ground = vec3(0.05, 0.06, 0.035)` (709), `amb = mix(ground, skyUp, n.y*0.5+0.5)`
(721), `col = direct + alb * (amb * ao + fill)` (811), haze `col*T + hazeColor(dir)*(1-T)` (1183), TAA, then
`pow(aces(hdr * exposure), 1/2.2)` with exposure 2.2 and sun intensity 4.6 (`resolve.comp:18-23`, `main.rs:794`,
`HARNESS.md` light block). The impostor's own terms (`impostor.rchit`): per-tree colour
`pl.albedo = alb * treeTint(plantSeed(pr), leafiness)` (30), shortened normal
`pl.n = foliageOnly ? n : n * spread` (66-ish), baked AO times baked sky visibility
`pl.ao = a.a * mix(0.7, 1.0, skyVis)` (73-ish), `skyVis = clamp(v.x + (2.0/3.0)*(v.z-0.5)*3.0, 0, 1)`.
The web port is the same maths in `common.wgsl shade_plant` (199-239) and `forest/light.wgsl` (the lit pass) with the
sun traced over the whole forest.

### Ranked table

Effort: S = a setting or a few lines, M = a day, L = days. Cost = what the reference pays, or what the port would add
(no number of ours was measured).

| # | Visible difference | Reference mechanism | Ours | Port effort | Cost |
|---|---|---|---|---|---|
| 1 | No tree-to-tree variation: every crown the same lime; reference has dark conifers, blue-green and yellow-green beeches | `shared.glsl treeTint`: `leafT = mix(vec3(0.76,1.0,0.72), vec3(1.25,1.03,0.55), h1) * mix(0.64, 1.26, h2)`, seed in `PlantRec.data`; web `common.wgsl:167-173`, `forest/march.wgsl:92` (`ids = (vid, data, plant)`) | `StoredInstance` is 16 bytes with no seed (`stored_instance.wgsl:5-14`: xz, y_yaw, tilt_scale, kind_variant); `impostor_gbuffer.wgsl:131` writes `hit.albedo` untouched; no tint anywhere in `meshes/feature/impostor` | S/M: hash of the instance position to a seed in `stored_expand.wgsl`, tint in the G-buffer albedo; no new data | a few ALU in the expand or the G-buffer fragment, no memory |
| 2 | No sun shadow between crowns or on the meadow; trees cast nothing; ground and crowns equally lit | every tree's sun-facing impostor marched layer by layer from each pixel, over the whole forest (`impostor.rint` shadow branch; web `light.wgsl` `trace_grid`, `OPT_NS = 16`). Web measured: no sun shadows = plants +40.6 levels too bright, "the shadows are worth 15.7 levels for 2.3 ms" (`RESULTS-combined.md:86`); canopy-only stand-in is a loser (:87), tracing everything beats a 2 km handover (:90, +0.65 ms) | default `sun_mode = rays`; the traced impostor casters are the static *instances* `mesh_traced_caster` names (`traced.rs:3-6`, `:18-26`), a stored plant has no entity so it is not one (my reading, not run); past the range `far_sun` = `1 - 0.8 x cover x depth` per ~31 m cell (`sun_rays.wgsl:77-90`, `:168-201`), canopy boxes off for the sun by default | L: stored plants into the traced grid (`traced_core.wgsl` already follows the reference march, 16 thresholds, 0.12 layers) | web: 1.3 to 5.4 ms light pass at 4 M, 2.3 ms for the whole shadow; ours has the march code but not the caster list |
| 3 | Crowns have no interior depth: no dark under-crown, no "lit top / dark inside" structure | bake: `aoRays = 6`, `aoRange = 1.5`, `visRays = 12` (`main.rs:161`; `bake.rgen:130-135` traced AO, `:140-150` sky/self visibility into `bakeVis`); shading `ao = a.a * mix(0.7, 1.0, skyVis)` | `bake_occlusion_rays` default **0** (`settings.rs`, deliberate: "an impostor takes the same light as its mesh"), reach 0.25 radii; `surface.ao = hit.occlusion` (`impostor_gbuffer.wgsl:132`) is 1; no visibility atlas exists, the material map's four channels are spread, roughness, metallic, transmission (`impostor_march.wgsl:158-161`) | S for the AO (set rays, rebake); M for sky visibility (needs a channel: pack into the colour alpha with AO, or add a map) | bake time only; runtime reads the same texel |
| 4 | Grain on trunks and crowns at ground level | same stochastic view/coverage, but the normal is NOT drawn: `pl.n = n * spread`, Lambert on the shortened normal (`main.rgen:469-471`), transmission on the unit one | `impostor_spread_normal` draws a cap normal per pixel (`impostor_march.wgsl:79-90`, `:158`) and the GGX lobe sees it (roughness from the map, `:159`), so speckle in diffuse and in the sheen; `drawn_leaf_normals` default on (`settings.rs`) | S to switch off (doc says darker); M to do it as the reference does (needs the length to reach the lighting: octahedral G-buffer normal is unit) | none, saves ALU |
| 5 | Near trees smeared, trunks streaked, crowns fat | `SHELL = 0.12` radii (`impostor.rint`, `march.wgsl:176`) | `IMPOSTOR_SHELL = 0.3` (`impostor_views.wgsl:38`, project key `impostors.depth_shell`) | S, rebuild; fewer-steps trade: steps = span / (0.8 x shell), so 0.12 costs about 2.5x the steps (cap 64 ours, 40 ref) | march cost up at grazing views |
| 6 | Tone: reference is mid-dark and saturated greens with deep blacks; ours reads washed, flat yellow-green | fixed `ACES(x * 2.2)`, then `pow(., 1/2.2)`, no auto exposure, no grade (`resolve.comp:18-23`) | default `TonemapOperator::AgxPunchy`, `tonemap_exposure 1.0` (`helio-pass-postprocess/src/gpu_types.rs:215-216`), exposure mode Manual, optional local exposure and grading in the same pass | S as a project setting; the right values need the sun/ambient numbers (below) | 0 |
| 7 | Ambient: shade side is a cool dark fill; ours flat | fixed hemisphere, no GI: with sun 4.6 the lit side gets ~1.3 x alb and the fill ~0.13-0.36 x alb x ao, i.e. ~5:1 before AO and shadow | `hemi = surface_ambient(...)` or the GI cache replaces it (`deferred_lighting.wgsl:958-980`), times `ao_combined` (`:610`); sun intensity and ambient scale are level/project values I did not find | unknown until measured: dump `lights` view 22 (direct) and 23 (indirect) on a crown | 0 |
| 8 | Leaf sheen: reference crowns have a smooth Fresnel sheen; ours frosty or glittery | `IMP_SHEEN * F / (8 PI) * E * sh`, independent of the normal, calibrated "front-lit within 3-10%" (`main.rgen:585-597`) | GGX on the per-pixel normal, roughness from the baked map (`impostor_march.wgsl:159`) | M (flag in the G-buffer, or fold into #4) | 0 |
| 9 | Clearings: reference ochre/yellow-brown meadow, ours dark teal-green | native scanned ground; web stand-in `env.wgsl:70-76`, `alb = mix(vec3(0.095,0.145,0.035), vec3(0.21,0.18,0.08), m.b*0.7)` ... plus canopy darkening `sh = 1 - 0.8 cover` | terrain material not read; v7 clearings look dark teal, probably the terrain's own albedo plus no sun on it | unknown | - |
| 10 | Haze/horizon | `apply_haze`, `beta = (5.8e-6, 13.5e-6, 33.1e-6) + 2e-6`, `hazeColor` (`common.wgsl:131-141`): at 3 km a 10% blue veil, sun-side warm | ours: Helio sky/fog, not read | - | 0 |

### Top 5 "why it looks different", with evidence

1. **The sun does not see individual trees** (row 2). The reference's whole look is a traced shadow of every tree over
   its neighbours and the ground. Its own ablation: without sun shadows plants come out 40.6 levels too bright, the
   difference to the ray-traced picture goes 11.4 to 29.2 (`RESULTS-combined.md:86`). Ours in `rays` mode traces only
   entity impostors (`traced.rs:3-6`), canopy boxes are off for the sun, and what is left is a cover-grid dimming per
   ~31 m cell (`sun_rays.wgsl:77-90`, `:198`). That is the "flat" aerial: every crown at full sun, no gaps, no
   crown-on-crown dark. Unverified on a GPU (view 26 on a stored crown settles it).
2. **No colour variety** (row 1). The reference multiplies each tree by its own hue and brightness (0.76..1.25 red,
   0.72..0.55 blue, brightness 0.64..1.26); at 700 m that is the dark/light/blue-green mosaic in the reference aerial.
   Ours has no seed in the 16-byte stored record, so one albedo for all: the uniform lime (v7). Cheapest big win.
3. **Nothing darkens a crown's inside** (row 3). Reference bake traces 6 AO rays and 12 visibility rays per texel and
   shades with `a.a * mix(0.7, 1, skyVis)`; ours bakes none by default (`bake_occlusion_rays` 0). Together with 1 and 2
   there is no value structure inside a tree: lit top and shaded inside are the same pixel value.
4. **Per-pixel normal and sheen noise** (rows 4, 8). Same stochastic view and coverage as the reference (not the
   difference: the reference stills are 64-frame averages, `taa.comp` still branch, so compare converged ours to
   converged reference), but ours also draws the normal and lights the sheen with it. This is the dotted trunks and
   crowns in `w_settle_off.png`. Settle (default on) hides it near, at the cost of the soft smear in `w_default.png`.
5. **Fat shell and a different tone curve** (rows 5, 6). Shell 0.3 against 0.12 fills crowns and smears sides;
   AgX Punchy at exposure 1 against ACES at 2.2 changes where the greens land. The aerial pictures differ in
   brightness and saturation partly for this; the exact levels of sun and ambient in the project were not found.

### Is anything here expensive in the reference?

No look feature of the reference is costly, which matters for "uses far more resources": at 4 M trees the whole
reference frame is 9.86 ms worst view, of which sun shadows 2.3 ms, tree colour and AO nothing at run time. Ours is
8.8 to 10 ms with fewer of these features, so the cost gap is not in the look; that is for the other two analysts.

### Not verified, and what would settle it

- Whether any stored plant reaches the traced casters: stats `impostors.traced_casters` and debug view 26 on a stored crown.
- Sun intensity, ambient, exposure and tonemap actually set in the bench project; dump them from the project
  settings and the level's sky (the files were not found from here).
- The real GI value on a crown (lights views 22, 23, 29).
- Terrain albedo of clearings (row 9) and ours haze (row 10).
- Temporal: ours (TSR, history cap 64 still / 4 moving, variance clip gamma 1-2, `tsr_main.wgsl:110-125`) and the
  reference (10% blend, clip 1.25, plain mean while still) are comparable in kind; I did not compare noise at equal
  frame counts.

## Line-for-line: data, culling and draw (2026-12-09)

Read-only analysis (no engine code changed). Scope: data layout, culling, draw structure, overdraw, pass order. Another analyst
has lighting/shadows and another the march/atlas shader, so those are only touched where they change the draw.
References, paths relative to the repo root of each. **Native** = `the SmartImposter reference checkout` (ray tracing). **Web** =
`<bench folder>\refsrc` (WebGPU; `harness/src/techniques/`: `tz_forest.rs`, `forest/*.wgsl`,
`tf_far*.{rs,wgsl}`; numbers from `RESULTS-combined.md`, `RESULTS-march.md`, `RESULTS-far.md`).

What was read in full: Native `README.md`, `shaders/impostor.rint` (first 80 lines in detail, the march body by its twin in
ours), `renderer.rs` `update_instances` and `PlantRec`; Web `README.md`, `RESULTS-combined/march/far.md`, `tz_forest.rs`,
`forest/march.wgsl`, `forest/shared.wgsl`, `forest/far_gbuf.wgsl`, `tf_far_core/cull/compute/draw.wgsl`, `tf_far.rs` (config and render).
Not read line by line: Native `main.rgen`, `tri.rchit`, `globe*`, the bake and the other 25 k lines (terrain, ocean, clouds,
lawn); Web `near.rs`, `mesh.wgsl`, `light.wgsl`, `ts_shadows*`, `t5_canopy*` (shadow/near/canopy: other analysts and out of scope).
Ours read line by line: `stored_cull.wgsl`, `stored_expand.wgsl`, `stored_instance.wgsl`, `stored_visible.wgsl`,
`impostor_gbuffer.wgsl`, `impostor_proxy.wgsl`, `impostor_views.wgsl`, `impostor_march.wgsl`, `impostor/src/pass.rs` (pipeline and draw loop),
`stored_expand.rs` (prepare/execute), headers of `stored_shadow.rs`, `stored_vg.rs`. Nothing was run or timed here.

### 1. The one structural difference: what is done per plant per frame

| Stage | Web (4 M trees) | Native (6.2 M plants) | Ours (aerial: 3.49 M listed) |
|---|---|---|---|
| Instance data, static | `Instance` 24 B (pos f32x3, yaw+scale u32, data u32, tilt 2xi16; `ts_shadows.rs:39`) + 4 B plant number; one vertex buffer in Morton order of 128 m cells (`tz_forest.rs:201-265`, `:565-566`). Far records 8 B, 256 m tiles (`tf_far_core.wgsl:84-105`). 4 M x 28 B = 112 MB; far 2.5 M x 8 B = 20 MB | `PlantRecGpu` 52 B (`renderer.rs:3688`) + 24 B AABB per plant, one AABB BLAS per 192 m cell (`renderer.rs:1763`), built once | `StoredInstance` 16 B (`stored_instance.wgsl:5-14`) + 32 B cell. 4 M x 16 B = 64 MB. **Smallest of the three** |
| Per-frame plant list | none. CPU walks a quadtree of 128 m cells (`tz_forest.rs:268-292`), emits draw ranges (first, count) | none for far plants. The CPU touches only plants inside mesh reach (`renderer.rs:2625-2650`); the TLAS is rebuilt only when a state changes (`:2681`) | **GPU rewrites a list every frame**: `cs_instances` tests every plant of every surviving cell (`stored_cull.wgsl:160-214`), writes `StoredVisible` 16 B each, 2 global atomics per plant (`:198`, `:211`) |
| Per-frame instance rows | none. The vertex shader reads the static record (`march.wgsl:71-113`) | none | **212 B row per drawn plant** built by `cs_list` (`stored_expand.wgsl:238-261`, `ROW_BYTES = 212` `stored_expand.rs:36`), 7 expand dispatches (`stored_expand.wgsl:264-505`) |
| Cap | none. 4 M draws, all of them | none | rows = 256 MB budget = 1.26 M plants (`settings.rs:76`); the farthest band loses the rest (`stored_expand.wgsl:425-437`) |
| Culling | tile/node level on CPU (`reach`, `box_visible`, `tz_forest.rs:276-283`); GPU tile cull for the far points, 10,728 tiles, 0.005 ms (`tf_far_cull.wgsl:54-83`, RESULTS-far:183); per plant only `clip.w = 0` in the vertex shader (`march.wgsl:111`) | the BVH | cell sphere test (`stored_cull.wgsl:123`) then a per-plant sphere test, distance and switch ratio (`:173-191`) |
| Draw calls | one `draw(0..36 or 4, first..first+count)` per selected node, 4 slabs (`tz_forest.rs:977-985`), one atlas binding for all variants (`texture_2d_array`, `march.wgsl:15-18`) | one TLAS trace; atlases are bindless arrays `sampler2D depthAtlas[MAX_VARIANTS]` (`impostor.rint:19-22`) | 8 bands x 42 atlases = up to 336 indirect draws with an atlas bind group each (`pass.rs:920-927`) |

**Items touched per frame, aerial, 4 M-class forest.** Web: march vertex shader <= 2.4 M plants (RESULTS-combined:67), far records <= 1.31 M
(20,453 items x 64, RESULTS-far:183), plus 4 CPU quadtree walks of a few hundred nodes. Ours: ~3.5-4 M plants tested in `cs_instances`,
3.49 M listed, 3 x 3.49 M reads of the list (`cs_measure`, `cs_count`, `cs_list`), 1.27 M rows written, 45.7 M vertices (1.27 M x 36).
**2.22 M plants (64 %) go through the cull and three expand passes and are then dropped** (`stored_expand.wgsl:487`, `taken >= room`).
Web draws all of its 4 M for 4.63 ms (march) + 0.36 ms (far) at the aerial station.

### 2. What is drawn per plant

| | Web | Ours |
|---|---|---|
| Proxy | box (36 vertices) only within 192 m, **a camera-facing rectangle of 4 vertices beyond** (`tz_forest.rs:174`, `:978-983`; `march.wgsl:129-156`, 1.5 px margin) | box, 36 vertices everywhere (`impostor_proxy.wgsl:24-44`; draw args `PROXY_VERTICES` `stored_expand.wgsl:80,432`) |
| Measured value of the rectangle | RESULTS-march m02 -> m08: 10.73 -> 8.12 ms worst station (-2.6 ms, -24 %) "far boxes cost vertices" | not tried. `FOLIAGE_STORED_PLAN.md` says "a camera-facing quad is not smaller" (line 444): true near the camera, measured false beyond 192 m on the web |
| Vertex work per plant | `place()` (sin, cos) once per vertex, 28 B fetch | `impostor_world` = a 4x4 x 4x4 product per vertex, then view x proj (`impostor_proxy.wgsl:7`, `impostor_gbuffer.wgsl:44-53`) plus a 208 B row fetch |
| Fragment | box-entry depth against the previous slab's depth copy, else discard (`march.wgsl:305`); mesh/draw-distance dissolve by hash; march; 4 targets 32 B (`shared.wgsl`) | dissolve test reads the row, the coordinate space and computes the switch ratio per fragment before anything (`impostor_gbuffer.wgsl:152-162`); march; 8 targets 52 B + motion vector from `prev_model` with 16 vec4 compares (`:138-145`) |
| Early depth | **none** (WebGPU has no conservative depth, `RESULTS-march.md:109`); manual depth_before discard and 4 slabs (`tz_forest.rs:955-987`) | hardware early depth where `SHADER_EARLY_DEPTH_TEST` exists (`pass.rs:608-613`, `config.rs:85`), 8 count-quantile bands, nearest first. Equivalent or better **if the feature is really granted and the compiler keeps it with a discard**: not verified |
| March | 6..40 steps of `0.8 x 0.12` radii, 6 refinements, frame-bounds skip (`march.wgsl:198-253`) | 6..64 steps, shell 0.3 (setting `impostors.depth_shell`) plus a `texels/2` term, 6 refinements, bounds skip (`impostor_march.wgsl:102-168`, `impostor_views.wgsl:38`) | 
| Measured march | 1.3-2.4 M plants, 9-33 M fragments, 1 in 5 hits, 8.1 steps and 10.5 depth reads per fragment (m04, m17) | not counted per fragment. `impostor_cost.rs` models it on the CPU only |

The march itself is **not** where the references are far ahead: web `march` at the aerial station is 4.63 ms for up to 2.4 M submitted
plants at 1080p; ours is 3-5 ms for 1.27 M drawn plants at an unknown resolution. Per drawn plant ours is 1.2-2x costlier
(3-5 ms / 1.27 M = 2.4-3.9 ns; 4.63 ms / 2.4 M = 1.9 ns, an upper bound on the web's plant count, so the gap is, if anything, larger).

### 3. Below the impostor: the point tier

Web `far` (`tf_far_*`): a plant whose crown frame is under 2 px (+-25 % by a per-plant hash, `tf_far_core.wgsl:249-252`) is not a box at all.
A compute pass, one thread per 8 B record, finds the pixels its view rectangle covers (usually 1-4), picks one of three views, reads **one texel at
the coarsest level**, decides coverage by chance, and `atomicMax`es depth (`tf_far_compute.wgsl:28-66`); a second pass writes the id where the depth won;
one full-screen pass lights each pixel once (`far_gbuf.wgsl:26-50`). Measured 0.54 ms (4 M) and 0.96 ms (16 M) at the worst station (RESULTS-far:295), 0.77 ms for
16 M bare points (RESULTS-far:73). Records are tile-ordered so thinning is a prefix count, the tile cull is 0.005 ms.
Ours: `FOLIAGE_STORED_PLAN.md:881` records the standing rule "no extra tiers", so a 2-px plant costs a full row, a box and a march, or is dropped.
The march session measured what the tier is worth by itself: marching everything at 16 M is 17.07 ms against 7.84 ms with the 4 px handover (m11 vs m13).

### 4. Pass order, per frame

Web (`tz_forest.rs:904-1026`), 13-14 passes: temporal begin (CPU jitter) -> env/terrain -> meshes (clears the G-buffer) -> 4 x [depth copy, march pass] -> far tile cull (compute)
-> depth to buffer copy, clear ids -> far depth (compute) -> far tree (compute) -> far G-buffer resolve (fullscreen) -> light (fullscreen, includes the shadow trace)
-> temporal resolve. Transient memory traffic: 5 depth copies (~8 MB each), 2 x 8 MB per-pixel buffers. No upscaler: native 1080p.
Ours (aerial): `cs_cells` -> `cs_instances` -> `cs_args`, `cs_measure`, `cs_policy`, `cs_count`, `cs_layout`, `cs_list`, `cs_finish` (9 dependent dispatches; 4 of them one lane or one
workgroup) -> foliage G-buffer -> impostor G-buffer (<= 336 draws) -> and, per sun shadow face, a repeat of cull + 7 expand stages and an impostor shadow draw (`stored_shadow.rs` header)
-> lighting -> TSR (0.5-4 ms). Transient traffic: 56 MB list written, 3 x 56 MB read, 269 MB rows written, ~270 MB rows read by the vertex stage, ~0.8 GB/frame
(~0.8 ms at ~1 TB/s if purely bandwidth bound; the measured 2-3 ms for expand says it is latency/atomics/dependency bound, not bandwidth).

### 5. What they do not do that we do

- Per-plant frustum, distance and switch test on the GPU every frame (`stored_cull.wgsl:173-191`). The web does it per node on the CPU. At the aerial camera 5375 of 6423 cells pass the cell test (line 883 above), so the per-plant test removes little there.
- Re-list, re-count, re-layout and re-write rows every frame; 3 reads of the list plus a binary search of `ready` per plant per pass (`stored_expand.wgsl:163-180`, only `cs_count` and `cs_list` always search).
- Per-fragment dissolve, motion vector and 52 B of G-buffer on hit (web: 32 B, no motion vector: it uses its own jitter-aware TAA).
- A separate shadow re-list per face (web traces shadows in the lighting pass from a static 2.5 D grid; measured 2.3-5.5 ms, the shadow analyst's).
- Upscaler/TSR (0.5-4 ms; web temporal pass 0.13 ms, native uses DLSS-RR at 1708x960 internal).
- 42 separate 40-69 MB atlases against the web's 8 variants in one 715 MB array, so more distinct texture working sets in one frame. Not measured.

### 6. Ranked differences

| # | Difference | Reference (file:line) | Ours (file:line) | Est. saving | Port effort |
|---|---|---|---|---|---|
| 1 | No per-frame list or rows: vertex stage reads the 16 B record | `march.wgsl:71-113`, `tz_forest.rs:565` | `stored_cull.wgsl:198-207`, `stored_expand.wgsl:238-261,355-493` | expand 2-3 ms (user's number) + ~0.55 GB/frame (269 MB rows written + ~270 MB read) + visible list 56 MB w, 168 MB r. Also removes the 256 MB row cap | High: drawer-side second decode path (already listed as "not built" at line 441); the row cap goes with it |
| 2 | 64 % of listed plants die after the work | web draws all 4 M | `stored_expand.wgsl:487`, `settings.rs:76` | work on the dropped plants: 2.22 / 3.49 = 64 % of cull + count/list reads; ~1.5-3 ms by proportion of the cull (0.15-2.4 ms) and expand (2-3 ms) | Medium: cull by size/rank *before* listing, or pair with #4 |
| 3 | Rectangle proxy beyond 192 m (4-6 vertices, not 36) | `march.wgsl:129-156`, `tz_forest.rs:978-983`; RESULTS-march m08 | `impostor_proxy.wgsl:24-44`, `stored_expand.wgsl:432`, `pass.rs:645` | web measured -2.6 ms (24 %) at 4 M. Ours: 45.7 M -> 5.1 M vertices, 15.2 M -> 2.5 M triangles; est. 0.5-1.5 ms of the 3-5 ms | Low-medium: second VS entry, args vertex count per band, one more pipeline |
| 4 | Point tier below ~2 px | `tf_far_compute.wgsl:28-66`, `tf_far_cull.wgsl:54-83` | none (rule at line 881) | Web 0.5-1 ms for 1.3-2.9 M plants; replaces a row + box + 6-13 depth reads for each. Would also draw the 2.2 M now dropped for ~0.5 ms | High, and needs your decision on the "no extra tiers" rule |
| 5 | Static, Morton-ordered instances: node ranges, no per-plant cull | `tz_forest.rs:201-293` | `stored_cull.wgsl:141-218` | removes `cs_instances` (0.15-2.4 ms in the readings of lines 447 and 878) | Medium; needs #1 |
| 6 | One atlas array binding, one draw per band | `march.wgsl:15-18` | `pass.rs:920-927` | CPU 0.2 ms measured at line 458 for 336 draws; GPU small | Medium |
| 7 | Cheaper hit path: 4 targets, no per-fragment dissolve row read | `shared.wgsl:49-54`, `march.wgsl:305-310` | `impostor_gbuffer.wgsl:152-162,111-146` | small, est. 0.1-0.4 ms | Low |
| 8 | Handover by hash band per plant | `tf_far_core.wgsl:249` | `stored_cull.wgsl:185-191` (switch_pixels + dissolve) | already equivalent for near/far; none | none |

### 7. Top 3 "why we are heavier"

1. **We spend a per-frame GPU data pipeline the references do not have, and then discard 64 % of its output.** Both references keep the plants static (web 24 B vertex records drawn in node
   ranges, native a BVH). We list 3.49 M plants every frame (cull + 16 B list + 3 re-reads + binary searches), build 212 B rows for 1.27 M and drop 2.22 M. Evidence: `stored_expand.wgsl:487`,
   `settings.rs:76` (256 MB budget), the 2-3 ms of `StoredFoliageExpand` you measured, and the web's 0 ms for the same stage (`tz_forest.rs:565` is the whole upload).
   This is also why the aerial view looks thinner than the references: they draw every tree, we draw 36 %.
2. **Boxes with 36 vertices for plants that are a few pixels across.** The web measured that switching to a 4-vertex rectangle beyond 192 m is worth 2.6 ms of 10.7 (24 %) at 4 M. We draw 45.7 M vertices
   (1.27 M x 36) with a 4x4 matrix product per vertex. Early depth already orders the fragments (8 bands), so the fragment side is not the gap: per drawn plant our G-buffer is only 1.2-2x the web's.
3. **No tier below the marched impostor.** The web hands crowns under 2 px to an 8 B point rasteriser (0.5-1 ms for 1.3-2.9 M trees) and the march session shows what it avoids: marching all
   plants at 16 M costs 17 ms against 7.8 ms. We chose "no extra tiers" (line 881), so every sub-pixel plant must be a row and a box, and the budget cuts the rest. Not a bug, a decision to confirm.

### 8. Unverified, and what would settle it

- Resolution and view layout of the 8.8-10 ms readings ("4 views"): not known here, so ms-per-plant comparisons are within a factor of ~1.8 (1080p vs 1440p).
- Whether `SHADER_EARLY_DEPTH_TEST` is really on the editor's adapter and effective with `discard` in the shader: needs a fragments-shaded counter (`impostor_cull_debug` views exist) or a PIX/Nsight capture.
- How much of expand's 2-3 ms is the same-address atomics (`stored_cull.wgsl:198,211`: ~7 M per frame; worst case ~3.5 ms if the driver does not warp-aggregate, ~0.1 ms if it does) versus the list re-reads: a timestamp per expand stage would settle it (not split today).
- The estimate for rectangles (0.5-1.5 ms) is scaled from a web measurement on a different renderer; our fragment share is unknown.
- The web numbers are single-browser, single-GPU (README, "What was tested where"); native 6.2 M numbers are DLSS-reconstructed at 1708x960.

## Line-for-line: memory and frame cost (2026-12-09)

Resources analyst (read-only; no engine code or live editor touched). Read in full: native `README.md`, `src/atlas.rs`, the
memory/cluster/atlas/G-buffer parts of `src/renderer.rs` (300-470, 1140-1230, 1750-1930); web `README.md`, `RESULTS.md`,
`RESULTS-combined.md`, `HARNESS.md` (pack format), `harness/src/atlas.rs`, the format lists of `tz_forest.rs`. Not read line
by line: the web `RESULTS-{far,march,near,shadows,splats,canopy}.md` and the WGSL of both references (frame cost comes from
their own tables, not from the shaders). Ours: the files named below, the project's `.pulsar/project/*.toml`, the 46 atlas files
on disk (headers decoded), the newest `engine.log` runs. No run of ours was measured by me: every "ours" number is from a file,
a header, a log or arithmetic, and says so.

### GPU memory (4M-tree forest)

| Item | Native reference (6.2M plants) | Web reference (4.0M trees) | Ours (4.16M stored plants) |
|---|---|---|---|
| Impostor atlases | 62 variants loaded, 1.8 GB (`README.md:233-235`); formats BC3 albedo, BC5 normal, BC5 depth, BC3 half-res visibility (`renderer.rs:332-335`), 12x12 views, frames cropped, 5.5 cm texels, cap 448 (`main.rs:161`). Avg 29 MB | 8 variants, 715 MB resident (arrays padded to the largest, `harness/src/atlas.rs:58-66`; raw files 295 MB, `HARNESS.md:277`), same formats and 144 views, full levels (`atlas_skip_levels: 0`, `tz_forest.rs:39`) | 42 atlases x 40,882,176 B = **1.72 GB**. Arithmetic: 12 x 256 = 3072 square; texels over 6 levels = 12,579,840; three maps at 1 B/texel (BC7 colour, BC5 depth, BC5 normal) = 37,739,520; surface map BC7 from level 1 = 3,142,656 (`impostor_host.rs:482-525`, `lib.rs` `compressed_first_level`). Matches the 1.7 GB measured |
| Impostor data per plant | 52 B record + 4 B state (`renderer.rs:3687-3700, 1817`), 6.2M = 347 MB; BLAS boxes extra | 24 B + 4 B for all plants = 117 MB; shadow grid 103 MB; far records 8 B + per-pixel = 36 MB (`RESULTS-combined.md:203-207`) | stored file 16 B x 4.16M = 66.6 MB (`stored.rs` `#[gpu] instances`, mirror Once) + cells; **plus per-frame rows 212 B each, budget 256 MiB = 1.27M plants** (`feature/place/src/settings.rs:76`), **plus shadow rows 256 MiB budget** (plan lines 633) |
| G-buffer | 4 formats at render res: RGBA16F colour 8 + R32 depth 4 + 2x RGBA16F history 16 + R32 4 + RG16F 4 + RGBA16F 8 + RGBA8 4 + RGBA8 4 = 52 B/px (`renderer.rs:1917-1928`); 3.69M px at 1440p DLAA = 192 MB | Rgba16F x3 + Rg32Uint = 32 B/px (`tz_forest.rs:45`); G-buffer + depth copy + history at 1080p = 130 MB | 8 targets, 52 B/px (`helio-frame-api/src/gbuffer.rs:50-57`: 4+8+4+8+4+8+8+8). Project `render_scale = 0.75`, TSR balanced (`rendering.toml`): 1920x1080 internal if the window is 1440p (window size not verified) = 108 MB; at 2560x1440 = 192 MB. **Same as native: not a difference** |
| Near meshes and materials | meshes 1.9 GB -> 0.7 GB compacted BLAS (`README.md:907`); textures BC7/BC5/BC4 | 773 MB (meshes + BC7 materials, `RESULTS-combined.md:204`) | not measured. `streaming.toml`: `texture_vram_budget_mb = 0` (**no limit**), `max_texture_size = 2048`; derived cache holds 268 entries of 22.37 MB (= 2048^2 RGBA8 + mips, 6.0 GB) in `.pulsar/cache/derived/texture`. Whether the GPU copy is BC7 (5.6 MB) or RGBA8 (22 MB) per texture is **not verified** |
| GI / lighting buffers | none (one traced shadow ray + one AO ray per pixel, DLSS-RR) | none (one light pass over the G-buffer) | radiance cache 2^18 slots = 40.5 MiB (`gi/feature/src/settings.rs:250`), ray scene BLAS 18 MB (plan 513), shadow memory 160 MB (`shadows.toml`), probes: size not read |
| Canopy / terrain data | terrain in BLAS | canopy maps 18 MB, terrain 78 MB | canopy cover grid ~1 MB (plan 898) |
| **Total** | **4.2 GB** (measured, `README.md:144`) | **2.0 GB** (sum of allocated sizes, not read from the driver, `README.md:184`) | **about 6 GB** (user's reading). Known parts add to about 2.7 GB (atlases 1.72, G-buffer 0.2, rows 0.5, stored 0.07, radiance 0.04, shadows 0.16, BLAS 0.02); the other ~3 GB I cannot attribute without the VRAM Map: unlimited texture budget and the other plugins' passes are the candidates |

### CPU memory

| Item | Native | Web | Ours |
|---|---|---|---|
| Plant list on CPU | `TreeInstance` ~80 B (Affine3A 48 + Vec3 12 + tags, `world.rs:34-43`) x 6.2M = ~0.5 GB, + `rec_of`/`tree_of` 50 MB; transient AABB and record Vecs ~0.5 GB at build (`renderer.rs:1774-1775`). Computed, no RSS published | none published (WASM) | stored records 66.6 MB Arc (+ 1-2 transient copies of the decode, `stored.rs`, `helio_foliage_api::stored` `copy_pod`) = small |
| Atlas path | cache file BC blocks read straight into a mapped upload buffer by a loader thread (`atlas.rs:163-199`), no CPU copy | file bytes `write_texture`d, done | stored file is **raw RGBA8**, 201,277,564 B each (46 files, 9.26 GB, all identical), decoded to `Vec<[u8;4]>` (another ~201 MB), then BC-encoded per map and `concat()`ed (`impostor_host.rs:401, 482-525, 529-583`): ~0.5 GB peak per load, up to 8 loads at once (log: `editor-task-long-0..7`), the 41 MB result held by `Arc<AtlasTexels>` until uploaded at `atlas_upload_mb = 4` per frame (`impostors.toml`). Reload loop: 1,814 "Load impostor" in the newest run, 9,721 in the 22:29 run |
| Driver / staging | one upload at startup (~1 s from cache) | one upload | **~18 GB** in 32 MiB blocks (user's number). `MAX_WRITE_BYTES = 32 << 20` (`feature/impostor/src/lib.rs:289`): every slice is its own `queue.write_texture`, i.e. a 32 MiB staging buffer; the code comment at `lib.rs:280-283` already records "1.7 GB of uploads ... and driver memory that did not come back". A full upload is 1.72 GB, so 10 re-uploads is the 18 GB. The match of block size to that constant is strong circumstantial evidence, not a measurement |
| Renderers | one | one | 12 "Renderer ready" events in 7 minutes in the newest run (`Initialize Helio renderer` task); each rebuilds targets and pipelines, and atlas textures are kept only `RETAIN_IDLE` = 60 s (`lib.rs:284`) |

### Per-frame fixed cost (what runs whatever the plant count)

| | Native | Web | Ours |
|---|---|---|---|
| Passes | primary+shadow+AO ray gen (one trace), DLSS-RR, resolve, sharpen (`README.md:121-123`); CPU LOD ~0.1 ms overlapped | environment 0.19-0.37, meshes (<=50 m), march, far (cull+2 atomic passes+resolve) 0.15-0.9, one light pass 2.3-6.8, temporal 0.10-0.14 ms; **7 passes, 9-10 ms at 4M, CPU 0.2 ms** (`RESULTS-combined.md:46-70`) | Deferred graph of **at least 175 pass nodes** (names up to `pass 175` in the log's routing warnings): G-buffer, foliage G-buffer, impostor G-buffer, `StoredFoliageCull/Expand/Vg`, HiZ, occlusion cull, light cull, ~10 VG passes x 3 runs (early/late/foliage/secondary), radiance cache + fold, mesh rays gi, a Reference chain d0..d5 (ReferenceBegin, MeshRays, MeshHitSurfaces, ReferenceShade, ReferenceShadow, passes 88-150), deferred light, fog, atmosphere, water (12 pipelines), transparent OIT, TSR, bloom, motion blur, lens. Several are reported as writing results that never reach the output (`VgBvh`, `VgRasterLateFoliage`, `VgInputsFoliage`, `StoredFoliageExpand` writes `foliage_stored_impostor_args`) |
| Measured | 4M worst 9.9 ms, path p95 15.6 ms (1080p) | same | editor aerial 42.2 ms GPU, `FoliageGBuffer+ImpostorGBuffer` 15.15, expand 0.88, cull 0.15; **taken with `gpu_pass_stepping = true`** (`rendering.toml`; the setting submits and waits per segment, plan `MESH_IMPOSTOR_PLAN.md` ~1496-1500): pessimistic. Per-pass breakdown of the other ~26 ms was not in the numbers I was given |
| Frame work of the trees | far trees under 2 px: **compute point rasteriser, 8 B records, 16M points in 0.77 ms** (`RESULTS-combined.md` README 83-86); march only above 2 px | same | up to 1.27M box proxies, each pixel marched by ~9.6 box fragments x >= 6 depth steps (plan 450-453), 15 ms; the rest of the 2.68M listed plants are dropped (`foliage.stored.overflow`) |

### Ranked differences

| # | Difference | Reference file:line | Ours file:line | Saving | Port effort |
|---|---|---|---|---|---|
| 1 | Atlas upload through many 32 MiB `write_texture` calls, repeated on every load/renderer; driver keeps the blocks | native `atlas.rs:163-199` (read into one persistent mapped buffer), web `harness/src/atlas.rs:97-119` (once) | `feature/impostor/src/lib.rs:289, 515-540` | most of the ~18 GB system RAM | low (stop the reload loop: in progress; then one persistent staging ring and `copy_buffer_to_texture`) |
| 2 | Atlas on disk and in the load path is raw RGBA8 (192 MiB each, 9.26 GB) that is decoded and BC-encoded at every load; refs store BC blocks | native `atlas.rs:9-10, 143-153`; web `HARNESS.md:205-215` (blocks, brotli to a fifth) | `impostor_host.rs:401, 482-525`; `impostor/format/src/file.rs` | ~0.5 GB heap per concurrent load (up to ~4 GB at 8 workers), most of the 11 GB heap with the loop; load time from seconds-minutes to ~1 s | medium (format version, store compressed levels beside the raw) |
| 3 | No crop and no size-scaled frames: project has `bake_texel_cm = 0` so every mesh is a 256 square; at 256 the crop step is `4 << (6-1)` = 128 and the minimum is two steps, so `cropped_side` always returns 256. All 46 headers read: grid 12, frame 256x256, square 256, mips 6 | native `renderer.rs:442-456, 1159-1162`; `main.rs:161` (5.5 cm, cap 448) | `.pulsar/project/impostors.toml`; `impostor/bake/src/atlas.rs:65-76, 93-95`; `impostor/format/src/lib.rs:79-100` | the 26 small plants (grass, ferns, shrubs) each cost 40.9 MB where a size-scaled frame of ~64-96 texels is ~3-6 MB: roughly 0.8-1 GB of the 1.72 GB (estimate; needs the meshes' radii). Trees would be sharper (448 vs 256) at ~125 MB uncropped, ~37 MB cropped in the references | low to try (setting; trade-off: bake time, changes picture, user decides); crop at 256 needs a smaller step (fewer mips) |
| 4 | Per drawn plant a 212 B instance row (plus visible entry) and a marched box; refs: 28 B per plant resident, 8 B points for sub-2-px trees | web `RESULTS-combined.md:203-206`, far field README 83-86 | `place/src/settings.rs:76`; plan 441-444 (compact record not built) | 512 MiB of rows (instance + shadow) to ~30 MB; and the 15 ms march of far boxes | high |
| 5 | Texture budget unlimited, 2048 max, in the project | web: near materials 773 MB, `RESULTS-combined.md:204` | `.pulsar/project/streaming.toml` (`texture_vram_budget_mb = 0`) | unknown, up to ~3 GB of the 6 GB (not attributed) | low (setting; quality trade-off) |
| 6 | Frame structure: a 175-node graph with dead-end passes and a 6-deep Reference chain vs 7 passes; `gpu_pass_stepping` on | web `tz_forest.rs` pass list, `RESULTS-combined.md:279-287` | routing warnings in the newest `engine.log`; `rendering.toml` | fixed encode/CPU cost per pass, unknown ms; stepping is a large part of the 42 ms | medium: verify the Reference chain and VG foliage passes are gated off when unused |
| 7 | Many renderers rebuilt (12 in 7 min) | one renderer | `engine.log` `Initialize Helio renderer` | repeated targets, pipelines, atlas reloads | medium |
| 8 | Atlas size parity: 1.72 GB ours vs 1.8 GB native (62 variants) vs 0.72 GB web (8 variants) | | | not a gap | none |

### Top 5 reasons we are heavier

1. **System-RAM driver memory is upload churn, not resident data.** Atlases go up as 32 MiB `write_texture` slices; each full
   upload is 1.72 GB and the loop repeats it (`lib.rs:289` and its own comment). The references upload once.
2. **Our atlases are stored raw (192 MiB x 46) and encoded at every load**; the references ship BC blocks and read them
   straight in. This is the heap (11 GB) and the load time.
3. **Atlas size is not scaled to the plant and the crop cannot act**: texel size 0 in the project, 256 squares for grass and
   trees alike, crop quantum 128 equals the whole frame. Same 40.9 MB for a fern and an alder; the native reference spans 0.6-125 MB.
4. **Per-plant draw data and per-pixel marching**: 212 B rows capped at 1.27M plants and a march per box vs 8 B points and a
   0.8 ms compute rasteriser. This is the frame-time gap more than the memory gap.
5. **The frame is a whole engine, not a forest renderer**: 175 graph nodes (some dead-end), 8-target G-buffer, GI, ray scene,
   VG, water, plus unlimited textures and `gpu_pass_stepping` in the bench project, against 7 passes and 2.0 GB.

### Not verified

No per-pass GPU breakdown of the 42 ms; no VRAM Map reading of the other ~3 GB; the 32 MiB-block cause is inferred from the
constant and a comment; window size (so the internal resolution) assumed from `render_scale`; whether the Reference chain and
the VG foliage passes execute or are only present in the graph; texture GPU format; native and web CPU RAM figures are
computed (the references publish none); the web's 2.0 GB is a sum of allocations, not a driver reading. I did not read the
reference shaders or the web per-technique result files line by line.

## A/B against the references (2026-12-09)

Method, and what could not be matched (read this before the pictures). Images and sheets are in
`<bench folder>\review\ab\` (`ours_N.png` 2560x1440, `ref_native_N.png`, `ref_web_N.jpg`,
`sheet_N.png` = ours | native | web). Five views, N = 1 floor, 2 canopy, 3 ridge, 4 aerial, 5 high: the web
reference's own benchmark stations (`bench/protocol.json`: x, height above ground, z, yaw, pitch; fov 60 vertical),
reused for ours by x, z, yaw, pitch and height above ground.

* **native**: NOT run. The checkout has no plant assets (they need a separate export and converters, no Python on PATH) and
  no build. `ref_native_N` are the author's own stored renders of the same stations from the web repo
  (`refsrc/reference/temperate8/4m/`): 1080p, converged over 64 frames, their GPU. Published: about 10 ms per frame at 1440p
  with DLSS Ray Reconstruction Quality, 15-20 ms with DLAA, on an RTX 5080 (native README, top). We timed nothing of it.
* **web**: run in the Browser pane on the live demo (4,007,012 trees, 4,181,643 plants). The pane's WebGPU adapter is an AMD
  integrated GPU (RDNA 2), not the 4090, and it was drawing a few frames a second. Its pictures are valid; its timings are not
  comparable. Pictures are pane screenshots at 800x450 (the pane returns nothing larger and cannot write files), settled by
  letting the page run several seconds before freezing its animation frame loop. The pack is in the browser cache only.
* **ours**: forest_full_10km_v2, 4,079,431 stored plants over 10 km, our scene and terrain, the editor's own sky and lighting.
  The editor viewport's vertical fov is a fixed 45 degrees (`renderer/frame_steps.rs:168`, no setting; no engine change was
  allowed), the references use 60. So ours is zoomed in about 1.3x: same pose, narrower frame. The ground under (x, z) is
  known only along the bench walk (floor, canopy); for ridge, aerial and high the terrain height was assumed 5 m, so
  "ridge" is a canopy-level view on our higher terrain there, not a ridge view. Scene content differs (their forest is 15 km
  wide with clearings, rivers and mountains; ours is 10 km, 2.25 times denser, with no clearings in these views), so
  density and silhouette differences below are partly content, not renderer.
* **Settling**: ours via the plain screenshot (its own settling frames), keep_rendering on. The web: plain average of its
  frames once still (`near/temporal.wgsl:11-14`); native: exact progressive average when still (`shaders/taa.comp:10`).
* **Timing**: not simultaneous. Our numbers are from `show_performance` (timestamp queries) 40 s after the camera move. The
  editor went away (restart) before the sweep for views 2-5 had been saved, so only the floor was recorded; see the table.

| view | ours GPU ms | web GPU ms (iGPU, NOT comparable) | published (5080, 1080p, author) | ours plants | web plants |
|---|---|---|---|---|---|
| 1 floor | 25.3 (FoliageGBuffer+ImpostorGBuffer 9.0, SunRays 4.5, StoredFoliageExpand 3.1, MeshHitSurfaces gi 2.6) | 538-545 | 12.3 at 16 M, floor worst case there; 4 M worst 9.66 (high) | 1,007,610 listed (all as impostors, 0 near meshes), 84,091 grass blades, 428,194 shadow plants | 4,181,643 total; per-view count not shown |
| 2 canopy | not saved (editor restarted) | 599-621 | within 9.66 | pending | same |
| 3 ridge | not saved | 595-616 | within 9.66 | pending | same |
| 4 aerial | not saved | 733 | within 9.66 | pending | same |
| 5 high | not saved | 786 | 9.66 (worst of six, 4 M) | pending | same |

Our earlier aerial reading (this document, "Cost savers", 38.4 ms with 3.49 M listed) is the only other number we have.
The floor figure confirms plant counts follow the camera (1.0 M listed at the floor against 3.49 M at the aerial). The web's
HUD GPU figure is a mean of timestamp spans on an iGPU at a few frames a second and also reads high for views that should be
cheap, so treat it as unreliable even as a ratio.

### Ranked differences (what shows, the mechanism in the reference, what to port)

1. **Near trees are smeared impostors; the references draw real meshes inside about 50 m** (floor, canopy; the most visible
   gap, `sheet_1`). Ours at the floor: `foliage.stored.near` = 0, so a tree 3 m away is an atlas lookup, magnified into
   stretched, smeared texels and speckle. References: mesh within 44-50 m x the plant's size scale, dissolve over 12 m
   (native README section 6; web `forest/near.rs:460-474`, `mesh.wgsl:77-80`, `shared.wgsl:56-64`), reduced levels and
   per-part culling (`near.rs:483-506`). Port: the near drawer on by default for stored plants (it exists, virtual geometry is
   opt-in; the classic near drawer plan is above), distance by size scale; until then raise the impostor atlas level close in.
2. **Ground cover and ground light at eye level** (floor, `sheet_1`). The references show a continuous grass carpet with
   bare-soil patches in bright sky light; ours shows sparse small blades on dark flat ground that reads as unlit. Mechanisms:
   native real grass cards near plus grass impostors (README section 5), ground sky light from traced AO and baked per-texel sky
   visibility (README section 9); web a geometric-optical canopy gap fraction giving the ground's sky light
   (`t5_canopy_shade.wgsl:265-298`) and near meshes for the grass (`near.rs`). Port: grass density and cards (the grass
   instancing work), and an analytic canopy sky-light term for the ground (already listed as a gap in the lighting section above).
3. **Shadow shapes** (aerial, high, canopy). Ours: hard polygonal dark patches and wedges, dark blobs across the aerial and high
   canopy (the known dark parallelograms / volume-box edges, above), plus a large hard shadow band in the canopy view.
   References: soft per-crown shadows because each shadow ray marches the plant's own impostor layers with a fresh coverage test
   (native `impostor.rint:128, 232`, README section 4; web the 2.5D grid trace, `ts_shadows` and `forest/light.wgsl:203-259`,
   with the canopy model's sunlit share far away). Port: crown porosity in our shadow draw and the sun_volume_shadows finding;
   verify against the dark patches before anything else.
4. **Colour and haze** (aerial, high, canopy). Ours: uniform saturated green, a pale beige-grey sky and a milky green fog at
   distance; the references: warm yellow-green sunlit crowns against dark shaded gaps and a blue-grey aerial perspective that
   grows with distance. Mechanisms: leaf transmission lobe and shortened mean normal in the impostor shade
   (`impostor.rchit:64-79`; our impostor still draws the spread normal at random, `impostor_march.wgsl:79,158`), tonemap and haze
   (`shaders/common.wgsl:93-150`: haze, exposure, ACES, gamma). Part of the difference is sky and exposure (ours has its own
   clouds and sun), not foliage. Port: transmission and mean normal (see "Lighting and shadow of far plants" above), then compare
   exposure and haze with the references' numbers.
5. **Crown tone and density at mid distance** (canopy, ridge). Ours: a flat, dense, uniformly lit carpet with little depth;
   the references' crowns have lit tops and dark undersides with visible gaps between trees. Partly scene content (ours is 2.25
   times denser per area and has no clearings here), partly the missing sky occlusion between crowns (item 2/4 terms).
6. **Grain** (floor, canopy). Ours: salt-and-pepper speckle on crowns and trunks from the stochastic view/coverage/normal-spread
   draws, only partly averaged by the settling frames (`impostor_gbuffer.wgsl:86-100`: stratified view and threshold, random
   spread). The references average the same stochastic choices with a plain running average when still
   (`temporal.wgsl:11-14`, `taa.comp:10`); native in motion also uses DLSS-RR. Port: longer plain averaging when the camera is
   still for stills and captures, and the mean normal instead of the random spread.
7. **Hand-over popping** (not visible in stills; mechanism only). Ours: a static 16x16 Bayer mask keyed by the plant's sphere
   (`representation.wgsl:97-115`), shared by every drawer. Web: a hash of pixel, frame, plant, channel
   (`shared.wgsl:56-58`), measured 27 levels per frame without the temporal pass and 0.84 with it (`RESULTS-near.md`); far
   field handover by crown pixel size with a per-plant random band (`shared.wgsl:71`, `tf_far_core.wgsl:249`). Port: frame-varying
   hash when the near drawer lands.
8. **Silhouette at the horizon** (ridge, aerial). Ours has a flat canopy edge; the references show terrain relief (mountains,
   hills) and distinct tree-top silhouettes down to 2 px. Mechanism: far points under 2 px (`tf_far_core.wgsl:175`) and real
   terrain; ours has a smaller far terrain. Content as much as renderer.

Not different in kind: the impostor technique itself (stochastic view choice, coverage test, shell) is the same as the native
one (`impostor.rint:147`, ours `impostor_views.wgsl:85`); the gaps are what surrounds it (near meshes, ground light, shadow
softness, transmission), not the march.

Open for the next pass: the sweep of ours for views 2-5 (GPU ms and plant counts) needs the editor back; the per-view
reference timings need the 4090 (pane adapter) or the author's stated figures; fov 60 for ours needs a viewport setting.

## Near geometry, as built (near agent, 2026-12-09)

Slices (b), (c) and (d), against the line-for-line table above.

**(b) Provider, no entity.** `OwnedGeometryHost` (`meshes/component/src/owned_geometry_host.rs`): an owner puts
`OwnedGeometryWants` (a mesh and its materials each) on its own entity; the host keeps one hidden holder entity a
distinct mesh (a `StaticMeshComponent::unplaced`, which no object places, so the scene join writes nothing for it and
nothing draws it). The world binds the mesh into the shared pools and its materials into the materials' table, as for
any mesh; the host reads the holder's pool ranges and material rows and writes the section templates
(`StaticObjectRow`: pool ranges, material row, shading key) into `OWNED_GEOMETRY_SECTIONS`, the rows into
`OWNED_GEOMETRY` (sorted by key, `asset_slot` stays not-ready: virtual geometry is a separate publication). A row is
published only when every section's geometry and material are resident. The same table, by row, is handed to the
drawers on the renderer's config (`OwnedGeometryLink`).

**(c) Foliage side.** `stored_host` puts `OwnedGeometryWants` on each stored layer while `near_geometry` is on. The cull
(`stored_cull.wgsl`) lists a plant near where the meshes hold its type's sections: with virtual geometry for a layer
that asked for it, else for the classic drawer. `StoredNearPass` (`stored_near.rs`, `stored_near.wgsl`) is a counting
sort of the near plants into one indirect draw a section row (count, lay out, fill; the reference's near drawer), writes
`GpuInstanceData` rows and `visible`, and offers them through `ClassicSources`; the shared classic G-buffer drawer draws
them with the object batch's pipelines. Per-instance data is the 208 byte row, paid for the capped near set only. Settings:
`.agents/SETTINGS.md`, "Stored foliage near geometry". Leaf cut-outs use hashed alpha (`MESH_HASHED_ALPHA` in
`gbuffer.wgsl`) where `near_leaf_alpha` is hashed.

**Hand-over.** The rows carry the impostor's bounding sphere and, where the type's atlas is resident,
`INSTANCE_FLAG_IMPOSTOR_READY`: the classic vertex stage computes the ratio, level and key the impostor drawer computes
(`mesh_dissolve_level`, `mesh_dissolve_key`), and the two keep complementary pixels by construction
(`mesh_dissolve_keeps_geometry` against `mesh_dissolve_keeps_impostor`, tested in `meshes/api/src/representation.rs`).
Where the atlas is not resident the geometry keeps every pixel. The hand-over distance is the shared pixel-width switch,
not a metre value (see the settings note).

**(d) Shadows: not built for real geometry.** Near plants keep casting the sun's shadows through their impostor
proxies (`stored_shadow.wgsl` lists them as far). A geometry shadow caster needs a shadow-pass instance source that
does not exist; it is the next step, not part of this slice.

**Tests.** `foliage/feature/place/tests/stored_near_gpu.rs` (software adapter, `--test-threads=1`): selection and no
plant drawn twice or dropped (each section's draw holds the right plants once), the sections' draw arguments, the
hand-over flags and the impostor's sphere, the row budget, a virtual-geometry layer drawing none here, and the frame
origin step. Provider tests are in `owned_geometry_host.rs`; the segments and hashed-alpha marking in `stored_near.rs`.

**Not done, and why.**
- Reduced levels (`near_pixel_error`): needs authored or generated levels of the mesh.
- Plane cards seen from behind (`plane_cards_double_sided`): needs a normal flip in the shader.
- Sections of blended or forward-only materials draw nothing here (the classic drawer draws opaque materials).
- Not verified live: the look, GPU time, and the editor load (no live editor was used).

## Divergences in the cull, expand and point work, with their justification (foliage agent, 2026-12-09)

Policy: what differs from the references without a reason is switched to the reference's way. Entries: ours, reference (file:line), verdict.
- **Thinning share by size octave middle, not the exact width.** Reference: `thin_levels` / `thin_keep` (`tf_far_core.wgsl:161-202`, SCHED 1) from the plant's exact crown width. Ours: `stored_size_share(octave)` (`stored_visible.wgsl`), the octave is 4 bits in `StoredVisible.kind_class`. No justification beyond the bit budget: the width error is up to +-41 % inside an octave (+-9 % at a quarter octave, 6 bits: bits 30-31 of `kind_class` are free). **To switch**: quarter-octave steps, the expand's histogram keeps octaves (`step >> 2`). Not done yet.
- **Cap of one in sixteen kept.** Reference: none. Removed (a guard against a zero share only, 1/4096).
- **Keep test by a hash of the plant's index, not a rank inside a 256 m tile.** Reference: tile records stored in a thinning order, thinning is a prefix of the tile (`thin_keep` `tf_far_core.wgsl:190-199`) and the tile cull sizes the prefix (`prefix_count`, `tf_far_cull.wgsl:14-22`), so thinned plants are never read. Ours reads every plant of a surviving cell to hash it. Justified only as a stand-in: the stored files are in cell order, not thinning order. **Better, matching the reference**: have the converter write each cell's plants in hash-rank order (rank = the same hash) and test a prefix per cell in `cs_cells`: thinned plants are then not read at all. Candidate, not built.
- **Points: one mean look per atlas slot, not per view.** Reference `colour_mean` (`tf_far_core.wgsl:361-376`) reads a mean per (variant, view cell); its measured picture difference to the full texel read is 0.31 levels (RESULTS-far.md table "e_mean"). Ours publishes one row per slot (`ImpostorMeanRow`). Not justified visually: **to switch** to a row per view cell (the same 4-vec table the reference uses) when the host publishes the mean.
- **Points: sample at the pixel centre, no per-frame jitter.** Reference `far.jitter.xy` (`tf_far_core.wgsl:~220`). Justified: our projection already carries the temporal resolve's jitter (`Camera.jitter_frame`), the rectangle moves by it; adding a second jitter would double it.
- **Points: rectangle is a square of the sphere reach, coverage is the atlas's mean foliage share.** Reference: the crown frame's own width and height and the texel's coverage (`eval_sample`, `tf_far_core.wgsl:388-421`). Justification: no atlas read (`impostor_mean` carries one share); the rectangle's area times the share is the covered area the reference converges to. A frame of the real width and height needs the type's frame extents in the row.
- **Points: plant tint is a hash brightness of +-10 %.** Reference `tree_tint(seed, 1.0)` (colour_table, `tf_far_core.wgsl:~394`). Not justified: **to switch** to the same tint function the near and impostor paths use.
- **Points: a per-plant depth (the centre's), no depth from the rectangle's plane.** Reference `zc`/`za`/`zb`/`zh` (`tf_far_core.wgsl:290-296`): depth varies over the rectangle and by the texel's height. Same justification as the colour: no depth in the mean; a sub-2-pixel plant's depth varies under a pixel's depth precision.
- **Points: no tile cull and no thin prefix.** Reference `cs_cull` (`tf_far_cull.wgsl:54-83`). Ours culls cells (`cs_cells`) and plants (`cs_instances`) with one list; the points are written by the same pass. Justified for now (6000 cells, 5375 pass at the aerial camera so a tile frustum test saves nothing there); revisit with the cell-order idea above.

### Deviations from the references, each justified or switched (near agent)

Policy: a difference in look or cost from the references is justified, or the reference's way is used.

| Item | Reference | Ours | Verdict |
|---|---|---|---|
| Per-part frustum culling | a sphere test per (tree, part), 17.0 to 6.6 ms (`near.rs`) | switched to the reference's: each section has its own bounding sphere (found once from the vertices it indexes, `owned_geometry_host.rs`), `stored_near.wgsl` tests it against the view's five planes before a row and a draw are made (`section_visible`, the same function in the count and the fill); test `a_section_the_view_does_not_reach_costs_no_row_and_no_draw` | same as the reference |
| Plants past the cap | `near.rs:472`: no more trees are taken once `MAX_TREES` (8192) are, in grid order, no demotion | rows past the capacity are dropped and counted in grid/list order; capacity 4 rows a plant of `near_max_plants` (8192 default) | same behaviour; the capacity is in rows because our section is a row, the reference's part is a draw record |
| Hand-over distance | metres: `far * lod_scale + 2 * radius * scale + 2` (`near.rs:472`) for the mesh, and the far field's own crown-pixel rule (`shared.wgsl:71`) | the engine's one pixel-width rule for every kind (`impostors.switch_pixels`), which scales with the plant's size like the reference's metre rule | kept, justified: the impostor drawer, the object batch and virtual geometry already switch by it, and the geometry and the impostor must use the same rule or they leave a gap or draw twice; the reference's far field also switches by pixel size. Where the reference constant is wanted, set `switch_pixels` |
| Dissolve | a hash of pixel, frame, plant (`shared.wgsl:56-64`), complementary by `mesh_wins` | the shared 16x16 Bayer by plant key, complementary by construction | kept, justified: static dither is the existing shared rule of every drawer; the reference's frame-varying hash needs the temporal pass to hide it and its measure (27 levels a frame without it) says it is noisier when the temporal pass is off. Not ported: a frame-varying hash is a shared-drawer change (`representation.wgsl`), listed as the next step |
| Reduced levels | per-part level by projected size | none | not done, cannot be justified as equal: far plants are the impostor's, near plants draw the full mesh; the cost gap is in the mid band and needs levels of the mesh (`.agents/LOD.md`) |
| Instance record | 48 B tree + 8 B (tree, part) | 208 B `GpuInstanceData` a (plant, section) | kept, justified: the classic drawer is shared and reads that row; paid for the capped near set only (about 6.6 MB at the default cap) |
| Leaf alpha | hashed (`mesh.wgsl:84-122`) | hashed (default), the Wyman-McGuire form on the texture coordinates | same method; the reference hashes object-space position, ours the UV (no object position in the fragment) |
| Near shadows | the near trees draw into the shadow maps | proxies only | not built (needs a shadow-pass geometry source); a difference in look (shadow shape from the impostor's box) and cost |

## Divergence ledger (2026-12-09)

Policy (user): anything that gives a different picture or a different cost from the two references must be justified; if it
cannot be, the reference's original is used. Native = `the SmartImposter reference checkout`, web = `fab-forest\refsrc\harness\src` (paths
below are relative to those). Ours = this repository. The bench project is `fab-forest\bench\project` (its
`.pulsar/project/*.toml` and `scene/forest_full_10km_v3.level`). No GPU frame was run for this audit: costs are arithmetic from
the code or from the analysts' sections above, and say so. "applied" = changed in this pass; "handed" = the agent named owns the
file and was sent the exact change; "open" = structural, nobody has built it.

Rule used to choose between a plugin default and the bench project: a value that is the impostor technique's own quality
(shell, steps, bake) is the plugin default, because the engine is generic and the technique is what the references define;
a scene-composition or cost trade (dissolve band, post grade of one level) is set in the bench project only.

### Ledger

| # | Parameter | Reference (file:line) | Ours (file:line) | Image effect | Cost effect (arithmetic) | Justification | Verdict | Status |
|---|---|---|---|---|---|---|---|---|
| 1 | Depth shell | 0.12 radii: native `shaders/impostor.rint:86`; web `forest/march.wgsl:176` | 0.3: `feature/impostor/shaders/impostor_views.wgsl:38`, `impostor/bake/src/reference.rs:139`, bench `impostors.toml` | 0.3 fills crowns and smears trunks seen from the side | steps = span / (0.8 x shell): a 2-radius span 8.3 steps at 0.3, 20.8 at 0.12 (cap 40): up to 2.5x march steps at grazing views, none at facing views (unmeasured on a GPU) | only "2 to 5% more coverage at equal or lower coverage error on 3 trees" (`.agents/MESH_IMPOSTOR_PLAN.md:184`): a metric on 3 meshes, not a match to the references' look, cost not measured | REVERT | applied: default 0.12 in WGSL override, `reference.rs`, `settings.rs`, bench toml; setting kept |
| 2 | Most march steps | 40: `impostor.rint:259,291`; web `march.wgsl:207` (clamp 6..40) | 64: `impostor_march.wgsl:46`, `reference.rs:140` | more steps than the reference at oblique rays | cap only; with shell 0.12 the cap binds above a 3.8-radius span, so it bounds the cost of row 1 | none given | REVERT | applied: 40, same four places |
| 3 | Step count formula | depth span only: `impostor.rint:91`, web `march.wgsl:207` | `max(span/(0.8 shell), texels/2)`: `impostor_march.wgsl:121-122`, `reference.rs:221` | none seen; guards against skipping 2 texels sideways | extra steps when a pixel is magnified (near plants) | no measurement that the guard prevents a visible miss | REVERT (code) | applied by perf `a5688fd1faf6767d0` (march + CPU twin), not yet compiled or run |
| 4 | Solid coverage floor | `dz.y > 0.02`: `impostor.rint:58`, web `march.wgsl:182` | `texel.g > 0.0`: `impostor_march.wgsl:74`, `reference.rs:213` | ghost crossings through texels with 0 to 2% coverage (the mip filter's fringe) become hits | extra refinement runs | none given | REVERT (code) | applied by perf `a5688fd1faf6767d0`, not yet compiled or run |
| 5 | Frame size (texel size, cap) | 5.5 cm texel, cap 448, scaled by the plant's lod scale: `main.rs:161`, `renderer.rs:427-430` | bench `bake_texel_cm = 0` (every mesh 256 square); plugin default already 5.5 cm, cap 448 (`settings.rs`) | 16 m tree 448 texels against 256 (sharper near the switch); no crop change for small plants | trees up to 12 x 448 = 5376 square: 5376^2 x 4/3 x 3 B ~ 115 MB + surface map, uncropped; 26 small plants fall from 40.9 MB to under 1 MB (square 32 min: 384^2 x 4/3 x 3 B = 0.6 MB): about -1.0 GB for plants, up to +1.7 GB for ~20 trees uncropped: net up to +0.6 GB (crop lowers it; unmeasured) | the 256 was a memory choice of the bench, no measurement of the picture or of the VRAM | REVERT | applied: bench toml 5.5; atlases re-key by their options (`impostor_host.rs:466-490` `baked_with`) and bake again, no revision bump needed |
| 6 | Frame size, lod-scale divisor | `res_for`: `2R / (texel x max(lod_scale, 0.35))` `renderer.rs:429` | `square_side`: `ceil(2R / texel)` `impostor/bake/src/atlas.rs:65-76`, no lod scale | small plants the references bake finer than we do | memory of small plants (each x2 across = x4) | no per-mesh lod scale exists in our asset | KEEP | nothing to port until a plant has a lod scale; the 32 min covers grass |
| 7 | Baked AO rays | 6, reach `1.5 m x clamp(r/8, 0.2, 1)`: `main.rs:161`, `bake.rgen:130-135`, `renderer.rs:2232` | default 0, bench 4: `settings.rs`, bench toml | no dark inside of crowns: lit top and shaded inside are one value | bake time only: 9 sub-samples x 6 rays = 54 rays a texel against 36 (bench) ; runtime reads the same texel, 0 B | the note "an impostor takes the same light as its mesh" is a reason, not a measurement; the references accept the mismatch and our GI cannot darken a crown's inside (it sees the box, not the leaves) | REVERT | applied: default 6 and bench 6 |
| 8 | AO reach unit | metres scaled by radius (above) | radii | reach differs per size | none | unit of a setting; 0.15 radii is 1.2 to 1.9 m for 8 to 12 m crowns, the reference's 1.5 m | REVERT value, KEEP unit | applied: 0.15 (was 0.25, 3 m on a 12 m crown) |
| 9 | Baked sky visibility (12 rays) and `ao x mix(0.7, 1, skyVis)` | `bake.rgen:140-150`, `impostor.rchit:69-76`, vis atlas BC3 half resolution `impostor.rint:20` | none: no channel (map has spread, roughness, metallic, transmission `impostor_march.wgsl:158-161`) | interior leaves lit as if open sky: flat crowns | +1 map: a quarter-resolution one-byte map about +8% of an atlas (3.1 MB of 40.9 MB) | none (not built) | REVERT (structural) | open: needs a format version and a bake pass; handed to RAM agent `aaaa9e6b94d06c23c` because it owns atlas format and BC storage |
| 10 | Per-tree colour | `treeTint`: `leafT = mix(vec3(0.76,1,0.72), vec3(1.25,1.03,0.55), h1) x mix(0.64, 1.26, h2)` from the plant seed, leaves only (leafiness): `shared.glsl:195-204`, `impostor.rchit:38`; web `common.wgsl:167-173` | none: `StoredInstance` has no seed (`stored_instance.wgsl:5-14`), albedo written as baked (`impostor_gbuffer.wgsl:110`) | every crown the same lime: the largest look gap in the aerial | a few ALU in the G-buffer fragment, 0 B (seed = hash of the plant's record) | none | REVERT (structural) | handed: perf `a5688fd1faf6767d0` (G-buffer albedo: the formula above, `leafiness = smoothstep(0.85, 1, g/r)` of the albedo) and culling `ad5eba89b5a12dfdc` (a seed out of the record, no new data) |
| 11 | Normal shaded | shortened mean normal `n x clamp(spread, 0.2, 1)`, transmission on the unit one: `impostor.rchit:64-70`, `main.rgen:469-471` | a normal drawn per pixel across the spread: `impostor_march.wgsl:79-90,158`, `drawn_leaf_normals` on | grain on trunks and crowns (`w_settle_off.png`); settle hides it near and softens | draw costs ALU; the reference's is less | measured: drawn normals give 0.98 to 1.05 of the triangles' luminance, the unit mean normal 0.74 (`MESH_IMPOSTOR_PLAN.md:186-189`), but that is because the G-buffer normal is unit; Lambert on the shortened normal is the exact mean diffuse and has no noise | REVERT (structural) | open: the spread length must reach the lighting (a G-buffer channel); handed: perf `a5688fd1faf6767d0`. Setting stays on until then |
| 12 | Leaf sheen | Fresnel-only `IMP_SHEEN x F / (8 pi) x E x sh`, independent of the normal: `main.rgen:585-597` | GGX lobe on the drawn normal, roughness from the map | frosty / glittery crowns | ALU | none | REVERT (structural) | applied by lighting `a56de32b1734cd742` (flag `SURFACE_FLAG_CROWN_SHEEN`, Fresnel-only sheen; roughness 0.5 cut-off stands in for the reference's species flag, unchecked on assets); compiles, test `crown_sheen_gpu.rs` not yet run |
| 13 | Leaf transmission | `0.25 x (1 - ndl) x species mean transmission x albedo x E`: `main.rgen:580-581`, `impostor.rchit:79` | `surface.transmission = albedo x map.a`, broad lobe flag: `impostor_gbuffer.wgsl:112-115` | same in kind | same | constants not compared | KEEP | unverified: lighting agent to compare the two numbers on a crown (views 22, 23) |
| 14 | View weights, coverage draw, refinement, mip bias | power 4, `mix(0.03, 0.97, r)`, 6 refinements, -0.75: `impostor.rint:151-165,235,123,229`, web `march.wgsl:23,321` | power 4, `0.03 + 0.94 xi`, 6, -0.75: `impostor_views.wgsl:101-102`, `impostor_march.wgsl:124,47`, `impostor_views.wgsl:40` | none | none | identical | KEEP | checked, same |
| 15 | Grid, supersample, mips | 12 x 12, 3, full chain: `main.rs:161` | 12, 3, 6 levels (`settings.rs`) | none | atlas 1.72 GB against 1.8 GB for 62 variants | identical | KEEP | checked, same |
| 16 | Hand-over distance | mesh under 44 m, both to 56 m for a 16 m plant (`--lod 50`, band 12): native `README.md:432-433,1080` | `switch_pixels` 640 bench, 512 default, a pixel width of the plant's sphere: `representation.wgsl:21-34` | none | arithmetic: 16 m sphere at 44 m is 633 px at 1440 px height (45 degree fov), 475 px at 1080 | one rule shared by geometry, VG and impostors (`## Line-for-line: near geometry` row 2); 640 is the reference's 44 m at 1440 px | KEEP | unverified: the internal height of the bench window |
| 17 | Dissolve band | 12 m on 44 m (27%): `README.md:1080`, `rt.glsl` `bandFade` | `dissolve_band` 0 (no overlap): bench toml, `settings.rs` | popping at the switch | band draws geometry and impostor over 25% more range: near plants cap 8192 (`near_max_plants`), 208 B row each = 1.7 MB a frame at the cap | none for the bench | REVERT in the bench | applied: bench 0.25; the engine default stays 0 (generic, a game may not want the overlap) |
| 18 | Dissolve pattern | hash of (pixel, frame, plant, channel): `rt.glsl:103-106`, web `shared.wgsl:56-58` | static 16x16 Bayer keyed by the sphere: `representation.wgsl:97-115` | static: no flicker, band edges visible as a fixed pattern | none | one function shared by three drawers; the web's 27 levels without temporal pass (`RESULTS-near.md`) is the cost of the other choice | KEEP | revisit when the TSR history is raised (row 33) |
| 19 | Sub-2-px tier and its hand-over | crowns under 2 px as points, edge `x(1 + 0.25(2h-1))`: web `tf_far_core.wgsl:249-252`, `shared.wgsl:71-75` | `far_point_pixels` 2, per-plant jitter: `place/src/settings.rs` (`far_point_pixels: 2`), `stored_cull.wgsl:225` | none | built by the culling agent since the line-for-line | same value, same rule | KEEP | checked, same |
| 20 | Far rectangle beyond 192 m | `tz_forest.rs:174`, `march.wgsl:129-156` | `far_quad_distance` 192: `settings.rs`, `impostor_proxy.wgsl:8-38` | none | same | same value | KEEP | checked, same |
| 21 | Per-plant draw data | 24 B + 4 B static record, no rows: web `tz_forest.rs:201-265`; native 52 B record `renderer.rs:3688` | 212 B row per drawn plant, 256 MiB cap = 1.27M plants: `place/src/settings.rs` (`impostor_row_budget_mb: 256`), `stored_expand.wgsl:487` | the aerial draws 36% of its plants: thinner than the references that draw all 4M | 212 B x 1.27M = 269 MB written and ~270 MB read a frame; 2-3 ms expand; 64% of the cull's output dropped | an architecture constraint of the shared drawer (a second decode path is a private drawer, `## Line-for-line: near geometry` row 4), not a measured benefit | REVERT (structural) | handed: culling `ad5eba89b5a12dfdc` (compact record / static ranges; until then raise the row budget for the bench: +512 MiB per 2.4M plants) |
| 22 | Per-frame cull and list pipeline | none: node ranges on the CPU, 0.005 ms tile cull: `tf_far_cull.wgsl:54-83`, `tz_forest.rs:268-292` | 9 dependent dispatches: `stored_cull.wgsl:141-218`, `stored_expand.wgsl:264-505` | none | 0.15 to 2.4 ms cull + 2-3 ms expand | none | REVERT (structural) | handed: culling `ad5eba89b5a12dfdc`, same message as row 21 |
| 23 | Depth bands and early depth | 4 slabs with a manual depth copy: `tz_forest.rs:955-987` | 8 count-quantile bands, hardware early depth: `place/src/settings.rs` (`impostor_depth_bands: 8`), `pass.rs:608-613` | none | the web's 4 depth copies (~8 MB each) are avoided; whether early depth holds with `discard` is unverified | hardware feature the web does not have | KEEP | unverified (fragments-shaded counter) |
| 24 | G-buffer | 32 B/px web `tz_forest.rs:45`; 52 B/px native `renderer.rs:1917-1928` | 52 B/px, 8 targets: `helio-frame-api/src/gbuffer.rs:50-57` | none | 3.69M px x 52 B = 192 MB at 1440p, the native's | the engine's one deferred layout, equal to the native reference | KEEP | checked |
| 25 | Hit path extras | none | per-fragment dissolve test and switch ratio (`impostor_gbuffer.wgsl:131-141`), motion vector with 16 vec4 compares (`:119-123`) | none | a few ALU a fragment; the dissolve test exits first only while the band is 0, and now runs in the bench | the motion vector feeds TSR; the dissolve test is row 17 | KEEP | handed to perf only as a candidate (move the comparisons to the row) |
| 26 | Sun shadow of plants | traced through every tree's own impostor, layered, `LAYER = 0.12`, 16 cut-outs: `impostor.rint:70-117`, web `light.wgsl` `OPT_NS = 16`; web measured: no shadows 40.6 levels too bright (`RESULTS-combined.md:86`) | `traced_shadows` false in the bench (default true); `traced.rs:3-6` casters are entity instances, stored plants are none; far: cover grid dimming per ~31 m cell `sun_rays.wgsl:77-90` | no crown-on-crown shadow, flat aerial | reference 2.3 ms of 9.9 | stored plants have no entity: not a choice but a missing caster list | REVERT (structural) | handed: lighting `a56de32b1734cd742` (stored plants as traced casters) and culling `ad5eba89b5a12dfdc` (the list) |
| 27 | Sun rays per pixel | 1 shadow ray a pixel a frame, averaged by plain mean while still: `main.rgen` shadow, `taa.comp:10` | `sun_ray_samples` 4, `sun_ray_cut_outs` 16 (same as 16): bench `shadows.toml`, `lights/api/src/settings.rs:108-121` | less noise in one frame | 4.5 ms SunRays at the floor / 4 = ~1.1 ms a ray; 1 ray would save ~3.4 ms | pairs with row 33: 4 rays x 4 history frames = 16 samples, the reference has ~10 frames of one | KEEP | unverified; lighting agent to A/B 2 and 4 at equal grain |
| 28 | Tonemap and exposure | ACES of `hdr x 2.2`, gamma 2.2, sun 4.6: `resolve.comp:18-23`, `main.rs:794,1455` | the level's post volume: `tonemap_operator "Aces"`, `tonemap_exposure 1`, sun intensity 10 (`forest_full_10km_v3.level`); the engine default AgX Punchy (`helio-pass-postprocess/src/gpu_types.rs:215`) is overridden by the level | none: 4.6 x 2.2 = 10.1 against 10 x 1 = 10 | 0 | same product at the same operator; the line-for-line's "AgX at exposure 1" does not hold for this level | KEEP | unverified: our output curve (sRGB) against `pow(1/2.2)` |
| 29 | Colour grade | none | `color_saturation [1.1, 1.1, 1.1]` | more saturated greens | 0 | none | REVERT | applied: `[1, 1, 1]` in the v3 level |
| 30 | Bloom | none | `bloom_enabled true`, intensity 0.35, threshold 1.5 | glow on sun-lit leaves, sky | a mip chain, ~0.2 ms (not measured) | none | REVERT | applied: `false` in the v3 level |
| 31 | Local exposure | none | `override_local_exposure true`, highlight contrast 0.85 | compressed highlights | a pass | none | REVERT | applied: highlight contrast 1 (neutral) in the v3 level |
| 32 | Ambient | fixed hemisphere `skyUp (0.13,0.20,0.36)`, `ground (0.05,0.06,0.035)`, `col = direct + alb x (amb x ao + fill)`: `main.rgen:709-721,811` | GI probes, radiance cache 2^18 slots = 40.5 MiB (`gi/feature/src/settings.rs:250`), `gi.toml quality probes`; `surface_ambient` | different shade-side colour and value | ~40 MiB and the probe passes against none | the engine's lighting model; replacing it with a constant is not a value | KEEP | unverified: lighting agent to dump views 22 and 23 on a crown and compare to ~5:1 lit to fill |
| 33 | Temporal accumulation | 10% blend moving, plain mean when still, clip 1.25: `taa.comp:1-15` | moving cap 4 frames, still 64, variance clip 1 and 2: `tsr_main.wgsl:116-125` | more grain in motion | 0 | engine-wide TSR with upscaling and rejection; changing it moves every scene | KEEP | unverified: measure moving grain at 4 and 8 on the forest |
| 34 | Resolution | native 1080p, or 0.667 reconstruction; web native 1080p | `render_scale` 0.75, TSR balanced: bench `rendering.toml` | softer than native, close to 0.667 | 0.75^2 = 56% of the pixels | an upscaled reference reading is the same kind | KEEP | checked |
| 35 | Haze and sky | analytic haze `beta = (5.8e-6, 13.5e-6, 33.1e-6) + 2e-6`: web `common.wgsl:131-141`; sky 0.47 0.58 0.72 | Helio atmosphere, fog, clouds on (coverage 0.3) | blue-grey perspective differs | engine passes | scene content and the engine's sky | KEEP | unverified |
| 36 | Motion blur, grain, vignette | none | all off in the level; `motion_blur_quality high` in `rendering.toml` is the tier, not the switch | none | none | off | KEEP | checked |
| 37 | Atlas on disk and upload | BC blocks, one mapped upload: native `atlas.rs:163-199`, web `atlas.rs:97-119` | raw RGBA8 192 MiB x 46, BC-encoded per load, 32 MiB `write_texture` slices: `impostor_host.rs:401,482-525`, `lib.rs:289` | none | ~0.5 GB heap a load, ~18 GB driver blocks | none | REVERT (structural) | handed: RAM `aaaa9e6b94d06c23c` |
| 38 | Texture streaming | near materials 773 MB web | `texture_vram_budget_mb 0`, `max_texture_size 2048`: bench `streaming.toml` | none | unattributed up to ~3 GB | a quality choice | KEEP | unverified (VRAM Map) |
| 39 | Frame structure | 7 passes | ~175 graph nodes, `gpu_pass_stepping` now false: bench `rendering.toml` | none | fixed cost per pass | the engine | KEEP | unverified (which passes run) |
| 41 | Leaf / blade light through | `trans = albedo x transTint x mask` (mean 2.64 x albedo, `TRANS_GAIN` 8: `renderer.rs:30,1065`), lit `trans x 2/pi x E x max(-ndl,0)` on a mesh leaf (`main.rgen:580`), the broad lobe on an impostor | `material_transmission` share was capped at 1 x albedo; now up to 8, bounded by energy (`surface_transmission_bound`: albedo + through <= 1); bench grass 1, leaves 0.4 | back-lit grass at most a fifth of the reference's glow | none (a clamp) | the cap was not physics; the bench's 2.64 measured net worse (all-foliage audit, y3) | KEEP (bench), engine bound REVERT to physics | applied (engine); bench data unchanged |
| 42 | Near plants on uneven ground | a flat disc tilted to the slope, root 3 cm under (`tools/grass_to_mtree.py`) | the same, plus the ground under a 3 x 3 grid lifting each near vertex (`foliage.near_ground_conform`, `stored_near_ground.wgsl`) | patch edges no longer float or sink | nine rays a near row | the user's report (grass floating / unshadowed at its base) | DEVIATE (quality) | built, verification below |
| 43 | Contact shadow under the traced sun | every hit traces its own shadow ray (blades included) | traced visibility alone (no contact march) -> now `min(traced, contact)` on opaque receivers, when the light casts contact shadows | clumps grounded by a crisp base shadow | +0.3 ms at 0.9 MP (contact march, measured on all receivers) | blade-height occluders are below the atlas's scale | REVERT toward the reference | built; bench sun's `cast_contact_shadows` is false (data) |

Rows: 39. REVERT 19 (rows 1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 17, 21, 22, 26, 29, 30, 31, 37), KEEP 20 (rows 6, 13, 14, 15, 16, 18, 19, 20, 23, 24, 25, 27, 28, 32, 33, 34, 35, 36, 38, 39).

### What was applied

- `plugins/vendor/meshes/feature/impostor/src/settings.rs`: `depth_shell` 0.12, `max_march_steps` 40, `bake_occlusion_rays` 6, `bake_occlusion_range` 0.15, texts and tests updated (the "every key changes its value" case now moves them the other way).
- `feature/impostor/shaders/impostor_views.wgsl` (`IMPOSTOR_SHELL`), `impostor_march.wgsl` (`IMPOSTOR_MAX_STEPS`), `impostor/bake/src/reference.rs` (`SHELL`, `MAX_STEPS`): the same defaults; the parity test compares the shader's text to `SHELL`.
- Bench project: `impostors.toml` (shell 0.12, steps 40, texel 5.5 cm, occlusion 6 rays reach 0.15, dissolve band 0.25) and `scene/forest_full_10km_v3.level` (saturation 1, bloom off, local-exposure highlight 1). Backups of both are in the session scratchpad.
- Cook revision: not bumped. The shell and steps are pipeline constants, not baked. The bake options (texel, rays, reach) are part of the stored identity (`baked_with`, `impostor_host.rs`), so atlases bake again by themselves with the new options and the old files are orphans the atlas cache cap removes. `BakeOptions::default()` is unchanged on purpose: it is the key of atlases stored before the settings existed.
- Not changed: `BAKE_REVISION` (owned by the RAM agent's file).

### Checked and identical (no row)

View power 4, coverage threshold range, 6 refinements, mip bias -0.75, 12 x 12 views, 3 x 3 sub-samples, 6 mip levels, sub-2-px tier edge (2 px, plus or minus 25%), far rectangle distance 192 m, cut-out tests 16.

### Not verified

No GPU frame, no timing, no software-adapter render was compared: costs above are arithmetic. The internal render height of the bench window; our output curve against gamma 2.2; whether SHADER_EARLY_DEPTH_TEST holds with `discard`; the sun/ambient numbers of a crown (views 22 and 23); the real VRAM change of row 5; the bench copy under Downloads is the one edited, if the editor opens another copy its toml and level need the same lines.

## Reference layout A/B (2026-12-09)

Goal: the same stations show the same plants in the same places in both renderers. Result: the layout and the terrain are
the reference's own; two species are the same assets, the rest are stand-ins. Nothing in the engine was changed; everything
below is data and tools in `<bench folder>\` (no repository file but this section).

### 1. Where the reference's scene comes from (read, not guessed)

* The forest is not procedural in the web harness. The desktop reference grows it (`world.rs`, seed dispersal and
  succession on an eroded terrain) and the export tool writes the result: `scene_4m.bin` (24-byte upright records and 32-byte
  tilted ones: x, y, z, scale, yaw radians, `data` = variant in bits 0..8, tint seed 8..21), `plants.bin` (8 variants),
  `terrain.bin`, `pack.json` (`docs/HARNESS.md` of the web reference, "The pack format"). So the layout is data we can
  take: the live site serves the pack (`.../packs/temperate8/`, brotli parts listed in `files.json`). Only the four files we
  need were fetched (about 114 MB, not the 420-730 MB with atlases and meshes) into
  `fab-forest\refsrc_pack\` (`pack.json`, `plants.bin`, `terrain.bin`, `scene_4m.bin`, plus the `.bro` parts). The Browser
  pane was not needed: plain HTTPS from the shell worked.
* Species: eight variants, one per species (the pack is "temperate8", not the desktop's 62): Baltic Pine 01_C (14.6 m),
  Common Hazel 01_B (3.5 m), English Oak Forest 01_A (17.8 m), European Beech 01_B (20.8 m), Norway Spruce 01_A (28.8 m),
  Silver Birch 01_A (15.6 m), Heather 01_A (0.61 m shrub), Wild Grass Patch A (0.51 m, 3 m patch). Counts in the 4m scene:
  pine 690,204; hazel 1,483,155; oak 134,769; beech 1,225,850; spruce 25,141; birch 447,893 (trees 4,007,012);
  heather 27,099; grass patches 147,532. Scale is uniform 0.85..1.15 for trees, 0.7..1.3 for heather and grass.
* Terrain: a plain heightfield, `terrain.bin` (2271 x 2271 grid lines, 3 m cells within 2048 m of the origin growing to 200 m
  at 60 km, the Earth's curvature in the heights, plus a water depth and a water-nearness layer). Plant bases stand on it:
  110 to 1065 m above the datum. Their `height_at` is the interpolation on two triangles per cell split from (i+1,j) to
  (i,j+1).
* Light of the stored pictures (`pack.json` "light"): sun azimuth 35 deg, elevation 38 deg (toward the sun:
  `(cos el sin az, sin el, -cos el cos az)`), intensity 4.6, exposure 2.2, haze 1; `--clouds off`; 1920x1080, 64 accumulated
  frames, TAA (no DLSS flag in `reference.json`). Fov 60 deg vertical.
* Stations (x, height above ground, z, yaw, pitch; resolved camera y in `bench\cameras\forest_ref_layout.json`): floor
  (6, 1.8, 10, 25, 4; y 163.75); canopy (140, 38, 90, 300, -10; y 192.59); ridge (-900, 160, 500, 75, -9; y 329.07); aerial
  (1500, 700, -1200, 215, -24; y 888.64); high (0, 3000, 2500, 0, -38; y 3205.33); far (-2500, 420, 3500, 140, -5; y 578.08).
  The three scenes (1m 3650 m, 4m 7450 m, 16m 14900 m radius) share terrain and stations.

### 2. Are our meshes the same models?

* Same source: our `Tree_European_Beech_01_B` / `Tree_Common_Hazel_01_B` USDs (Quixel Clade, in
  `fab-forest\beech`, `common_hazel`) are the reference's variants (names identical; the reference's 62-variant list in the
  native README includes beech, alder, aspen, hazel). Our measured bounds: hazel_B 3.63 m high, radius 1.77 (reference box
  3.52 m, about +-1.8): within 3 percent. beech_B 23.7 m high, 6.2 radius (reference 20.76 m, +-5.9): width within 5 percent
  but 14 percent taller. Cause unknown (a different cut of the same asset, or stray geometry in our flatten); not verified.
  Triangles differ in kind: the reference counts 27.4 M (beech) after expanding instances, ours is a 2.0 M-triangle flattened
  mesh. Atlas headers were not compared (our atlases are our own bake; the reference's are in the 295 MB pack part we did
  not fetch).
* Wild grass: ours `wild_0/1/2` are 3 m patches (+-1.7 m, 0.43 m high) against the reference's Wild_Grass_Patch_A (+-1.5 m,
  0.51 m high): the same Megascans family. wild_0 is used for all.
* Gaps (we lack them; need to be obtained): English Oak, Silver Birch, Norway Spruce, Baltic Pine (the native
  `docs/QUIXEL_DOWNLOADS.md` lists them as Clade to export through the vendor engine tools, or "not on Fab as free models" for
  the spruce and pine saplings) and Heather (native README: "already in the project"; ours has none).
* Stand-ins chosen by the tool (radius after scaling to the reference's height nearest, each used once): pine -> aspen_A,
  oak -> aspen_B (x1.64), spruce -> beech_A (x1.08), birch -> alder_C (x1.07). They keep each species' height, count and place;
  they do not look like them. Heather (27,099) is dropped. `--exact-only` places only beech, hazel and grass (2.86 M trees).

### 3. What was built

* `bench\tools\ref_layout\ref_layout.rs` (std only; `rustc -O --edition 2021 -o ref_layout.exe ref_layout.rs`, no cargo, no
  Cargo.lock, no target directory). It reimplements the version 1 file of `helio_foliage_api::stored` and:
  * `convert <pack dir> <out prefix> [--exact-only]`: scene -> `<prefix>_trees|_shrubs|_ground_cover.foliage`. Positions
    keep the reference's y (its terrain), yaw radians -> degrees, scale x the stand-in factor, the tint seed goes in
    `variant`; tilted grass records turn the up vector into our two tilts (`ux = -sin tz`, `uz = cos tz sin tx`). Worst
    packing error 1.5 mm. Memory: one 118 MB file read, 4 M records of 56 bytes: about 0.6 GB, under the 6 GB guard (the
    tool streams nothing because it never needs more).
  * `terrain <pack dir> <out .mesh> [--half 12000]`: the heightfield as a PMSH v5 mesh (3.2 M vertices, 6.39 M triangles,
    205 MB, +-11.9 km), normals from the grid, uv = metres / 2.5, same material as the project's ground.
  * `verify <file>...`: checks magic, version, checksum, contiguous cells, type indices; prints per-type counts.
* Outputs in `bench\project\`: `scene\forest_ref_layout.level` (the v2 level without river, far land and undergrowth; ground is
  `assets/fab/ground_ref/terrain_ref.mesh`; sky light rotated to elevation 38), `scene\forest_ref_layout_trees.foliage`
  (4,007,012 plants, 6 types), `..._ground_cover.foliage` (147,532 patches), `..._shrubs.foliage` (empty; the level has the
  component), `assets\fab\ground_ref\terrain_ref.mesh`. `verify` passed on all three foliage files.
* `bench\cameras\forest_ref_layout.json`: the six stations with `set_camera` (x, y, z, yaw, pitch in radians) ready to send.
  Our viewport camera uses the same forward vector as the reference (`ui_level_editor/src/ui/viewport/build.rs:40`), so
  yaw and pitch carry over unchanged.
* `bench\tools\imgdiff.ps1`: the diff (below). Tested on two reference pictures.

### 4. What cannot match, and why

* Species: four of eight are stand-ins, heather is missing (assets).
* Terrain: height and shape match (their heightfield), not its look: the reference's ground texturing, rivers and water
  (depth layers in `terrain.bin` not used), the 60 km beyond +-12 km, and their far mountains. Our ground material is the project's
  terrain material on the new mesh; its mask layers were authored for the old 600 m mesh, so the ground paint is
  unverified (could show one blend everywhere).
* The terrain mesh is new data in a hand-written PMSH (content id is an FNV hash, not xxh3-128; metadata copied from the
  project's own terrain mesh). Not loaded by an editor yet: unverified until the level is opened.
* Sky, sun and exposure: the reference draws its own sky and haze (sun 4.6, exposure 2.2) with its own tonemap; ours is the
  atmosphere and ACES post process. Sun direction here is set by the level's Sky rotation [-38, 215, 0] by reasoning
  (travel heading = azimuth + 180), not measured: check the shadows point away from azimuth 35 (toward north-east is the
  sun) in the floor view and adjust yaw. Match brightness with `-Exposure` of the diff script, never by changing the engine.
* Field of view: ours is fixed 45 deg vertical (`renderer/frame_steps.rs:169`, `fov_y: FRAC_PI_4`; the task note said :168).
  Proposal (not changed): a project setting `rendering.camera_fov_y_degrees` (default 45) read there; set to 60 for this A/B.
  Until then `imgdiff.ps1` crops the reference to our field (tan 22.5 / tan 30 = 0.717 of width and height): same camera, so
  the centre of the reference is the same picture.
* Grass: the reference draws only its patches; our level's procedural undergrowth was removed to match, but the
  editor's own ground-cover placement near the camera may still add blades.
* Plant sizes: beech_B 14 percent taller than the reference's; the reference's per-instance scale is kept as is.
* 1m and 16m scenes: the tool takes `--scene scene_1m.bin` etc.; the 16 M pack's scene is 346 MB on the wire and not fetched.

### 5. The A/B procedure

1. Open `scene\forest_ref_layout.level` in the editor (project `bench\project`). Loading 4 M plants and a 205 MB terrain
   takes a while; watch the memory guard (`bench\tools\memguard.ps1`). Do not open it while another run is using the editor.
2. Per station in `bench\cameras\forest_ref_layout.json`: `level_editor_set_camera {x, y, z, yaw, pitch}` (the file's
   `set_camera` object, radians), wait for settling (a still camera accumulates; same as the earlier A/B: 40 s), then
   `viewport_screenshot {"path": "C:/.../bench/results/ab/ours_<name>.png", "width": 1920, "height": 1080}`
   (`.agents/MCP.md`, "Screenshots"). Use 1920x1080 so no scaling is needed; the viewport's 45 deg fov is the only
   framing difference.
3. Reference pictures: the stored ones, `refsrc\reference\temperate8\4m\<name>.png` (1920x1080, 64 frames, debug views in
   `debug1..5` subfolders for albedo/AO/sun visibility/normal). To make fresh web ones: `python tools\run_bench.py
   --technique forest --scene 4m` in the web repo (needs Python, not on this PATH), or the Browser pane on the live demo
   (`?scene=4m&station=N`, 800x450 only, iGPU).
4. Diff, per station:
   `pwsh -NoProfile -File bench\tools\imgdiff.ps1 -Ours bench\results\ab\ours_floor.png -Ref refsrc\reference\temperate8\4m\floor.png -Out bench\results\ab\floor -RefFovDeg 60 -OurFovDeg 45`
   It prints mean absolute difference per channel (8-bit levels), the share of pixels off by more than 16 levels and the
   two mean luminances, and writes `floor_side.png` (ours | reference | diff x4). Read the luminance ratio first; if it is
   off, repeat with `-Exposure <ratio>` (gain in linear light) to compare structure rather than brightness.
5. What to expect: silhouettes and the tree positions should line up at floor and canopy for beech and hazel
   (about 68 percent of the trees: 2.71 M of 4.01 M); stand-in trees differ in crown shape and colour; high and far differ most (terrain
   paint, sky, haze). Use the `debug3` albedo and `debug2` normal reference pictures against our debug views for
   exposure-free comparison.

### 6. What is needed from the user

* The Clade Norway Spruce, Baltic Pine, English Oak, Silver Birch and Heather exported as the beech and hazel
  were (USD zips from the Fab library into `fab-forest\`), to replace the stand-ins.
* Agreement on a project setting for the viewport's vertical fov (proposal above).
* The lead to open the level when the editor is idle (not done here; the editor was not touched).

## Parity scoreboard (2026-12-10)

Same map (`forest_ref_layout.level`, 4,007,012 trees, 147,532 grass patches), the reference's six stations, ours at
1920x1080, fov 60 (`rendering.camera_fov_y_degrees` = 60 in the bench project), after 25-30 s of settling, against the
reference's own stored render of the station (`bench\tools\imgdiff.ps1`, cropped to the same field). "diff" is the mean
absolute difference over the three channels in 8-bit levels (lower is closer; the stand-in species, the reference's grass
and water keep it far from 0 whatever the engine does). GPU ms is the viewport's `gpu` figure of `show_performance` read
right after the capture (target 8.3): it moves by about 3 ms between runs on the same view, so read it as a range.
Scripts: `station.ps1` and `mcp.ps1` in the session scratchpad (not in the repository); pictures in
`bench\results\parity\<tag>\`.

| Station | A: tint on, far points 2 px (diff / GPU ms) | B: far points 6 px (diff / GPU ms) | Luminance ours / reference |
|---|---|---|---|
| floor | 67.1 / 16.4 | 67.4 / 11.1 | 0.83 |
| canopy | 37.5 / 19.7 | 38.1 / 12.8 | 1.10 |
| ridge | 41.8 / 17.6 | 41.7 / 11.4 | 1.05 |
| aerial | 31.7 / 16.5 | 31.7 / 13.3 (9.8 and 10.4 in two other readings) | 1.08 |
| high | 28.7 / 16.4 | 28.6 / 8.4 | 1.12 |
| far | 33.1 / 10.5 | 33.2 / 8.4 | 0.92 |

Before A (no tint, old editor, fov 45) there is no number: that editor had four level tabs open and its viewport would not
screenshot (hidden tabs draw nothing); the first usable one is A.

What changed, and what each did:

* Per-tree tint (ledger row 10). The expansion writes the record's variant (the reference layout stores the tint seed
  there; 0 = none) into the impostor row's `material_id` and sets `INSTANCE_FLAG_TINT_SEED` (`helio_mesh_api`, bit 17,
  mirrored in `draw_rows.wgsl`); `impostor_gbuffer.wgsl` applies the reference's `treeTint` to the leaves (green over
  red of the albedo, the reference's `smoothstep(0.85, 1)`). Crowns now differ in hue and brightness (visible in the
  floor picture). No new data, a few ALU in the G-buffer fragment. A level whose records have variant 0 is untouched.
  Not done: the near geometry and the far points do not take the seed (points use their own per-plant brightness).
* Far points 6 px in the bench (`foliage.toml: far_point_pixels = 6`; plugin default stays 2, the web reference's value).
  Measured on the aerial: the impostor G-buffer pass 6.8 -> 1.8 ms, the expansion 2.1 -> 0.24 ms, the plants drawn as
  impostors 359k -> 47k, with the image difference unchanged (31.67 -> 31.58 -> 31.53 at 10 px). That is the justification
  for diverging from the reference's 2: equal picture, 6 to 7 ms less. 10 px was not better than 6.
* Viewport field of view setting (below).
* The reference-layout level's post volume got the ledger's rows 29 to 31 (bloom off, saturation 1, local exposure
  neutral) as the v3 level did.

Still open, in order of size (nothing below is built; costs from the aerial pass list at points 2 px: ImpostorGBuffer 6.8,
MeshHitSurfaces gi 3.1, expansion 2.1, cull 0.45; at points 6 px the GI hit surfaces at 3.0 ms and the cull at 1.1 ms lead):
1. Sun shadows between trees (row 26): stored plants are not traced casters; with `sun_mode = rays` only the canopy
   volumes shadow the ground. Needs the stored plants in the ray scene's caster list (lights plugin and the foliage
   cull's list). Not started.
2. GI hit surfaces on impostors, 3 ms: the engine's GI (row 32), not a reference feature; a GI quality choice or a
   cheaper hit program for far impostors is the lever.
3. Mean normal and shortened mean normal (row 11): needs a G-buffer channel.
4. Sky-visibility map in the bake (row 9): needs an atlas format version.
5. The reference's grass: the floor view is the worst (67): ours draws far fewer grass blades near the camera.
6. Row cap: not the limit at these stations (aerial lists 359k plants against 1.27M rows); the 212-byte row remains
   the structural cost (rows 21, 22).
7. Tonemap: luminance ratios are 0.83 to 1.12; the operator and exposure of the level are the ledger's row 28 (same product).

## Structural parity pass (2026-12-10, night)

### How GPU time is measured now (read before comparing numbers)

The scoreboard above read `show_performance`'s `gpu` of the editor viewport and called it 1920x1080. It is not: the
viewport is 1861 x 1074 (the editor window's panel, logged by `[HELIO] Renderer initialized`), and with TSR on the
internal size is the TSR preset's (`rendering.render_scale` applies only with TSR off): the bench's `balanced` is
0.67, so 1247 x 720, 0.9 MP, under half of what 2560 x 1440 at the same preset renders (1715 x 965, 1.65 MP). The
editor also runs at 6 to 8 frames a second (UI-bound), so the GPU clocks down between frames and single readings
swing by 2 to 3 ms. Numbers here are the mean of the per-pass timestamp times over a 6 s recording
(`profile_start` + `profile_gpu`, top-level passes summed, sub-scopes `X: y` and `__graph_*` left out), at the
stated internal size.

### Findings (measured, aerial station, before any change)

* GI's hit surfaces (`MeshHitSurfaces gi`, 3.0 to 3.7 ms at every station) are not impostors: the ray scene holds
  one instance, the reference terrain mesh, and the probes' ~178k rays a frame evaluate its material graph at the
  hits: 37 `sample_texture` nodes (11 layers, 4 masks), most of them read even at `SurfaceDetail::Diffuse`. The
  references have no GI (a fixed sky/ground hemisphere, ledger row 32). GI off: -2.85 ms, image difference
  31.67 -> 31.58 (no measurable change on this map).
* Texture feedback (`GBufferFeedback` 0.6 to 1.6 ms, `GBufferClassicSourcesFeedback` 0.2 to 0.7 ms): the
  feedback passes draw the 6.4 M-triangle terrain again (vertex bound at 1/4 resolution). The references stream
  nothing (every texture resident).
* Clouds: the level drew volumetric clouds (CloudTrace 0.26 to 0.73 ms, plus their shadow map) and their shadows
  are the large dark blotches on the forest in the aerial; the reference pictures were made with `--clouds off`.
* The stored cull (0.8 to 3.3 ms) took one global atomic a far point on one counter (millions a frame at the
  aerial): serialised in the L2.

### Changes (code)

* **Stored cull, one atomic a workgroup round** (`feature/place/shaders/stored_cull.wgsl`): `cs_instances` decides
  each plant in `stored_decide` (unchanged rule), then each round of 64 plants reserves its points (from the list's
  end) and its listed plants (from the front) with one global `atomicAdd` each by lane 0, the plants' places in the
  round from workgroup atomics; the near/far/tested counters add once a workgroup. Same lists (order inside a round
  differs; nothing reads it), same overflow rule (points stop at the front the round's listed plants reach). The
  references do no per-plant work for the far points at all (static ranges, ledger row 22); this is the per-plant
  cost made cheap, not removed. Tests: `stored_cull_expand_gpu` 5/5, `stored_cull_gpu` 2/2 (one test was stale since
  the classic near drawer: a layer without the virtual geometry flag draws its near plants with the classic drawer,
  not far; renamed and fixed), shader validation (naga and reserved words).
* **Stored plants as traced sun casters** (ledger row 26), the reference's own shadow: every tree's atlas marched
  along each pixel's ray to the sun, layered (`TRACED_LAYER` 0.12), 16 thresholds a march (`.agents/MESH_IMPOSTOR_PLAN.md`
  4f, "Placed casters"). The impostor feature's tracer existed for entity impostors only; its grid now takes
  `helio_mesh_api::TracedCasterSource` casters with their own placement, and the stored foliage offers its plants
  (`stored_traced.rs`, `stored_traced.wgsl`). Cost bound: the grid is rebuilt only when the 4 km window across the sun
  moves (every 512 m of eye travel), the sun turns, or the plants or atlases change; the per-pixel trace is the
  existing `ImpostorTrace` (one ray a pixel, 16-frame history; `impostors.traced_shadow_block` 2 halves it).
  `shadows.sun_far_cover_from` (1800 m) moves the cover stand-in past the traced reach (the web reference
  cross-fades the same way: traced near, the canopy stand-in far).
* **Mean normal** (ledger row 11): with `impostors.drawn_leaf_normals` off the impostor writes the texel's unit mean
  normal and its length (`ImpostorHit::spread`, the atlas's surface map red) into the crown's `subsurface_radius`
  (`surface_with_crown_spread`, a field a crown, `SURFACE_FLAG_BROAD_TRANSMISSION`, did not use); the frame's one
  BSDF takes the front's Lambert times it (`surface_crown_spread`, 1 on every other surface), the light through on
  the unit normal: the reference's `n x clamp(spread, 0.2, 1)`. No new G-buffer channel (the SSS target's alpha).
* **Bench data**: clouds off in `forest_ref_layout.level` (the reference renders `--clouds off`); the v3 level's
  procedural grass layer (`undergrowth`, three blade layers) added back (the reference pictures are the desktop's,
  which draws a lawn layer and blades at the floor: web `RESULTS-combined.md`, "Grass and lawn at the floor");
  `impostors.traced_shadows` on.
* **Test fixed**: `stored_points_gpu::the_nearest_of_two_plants_on_a_pixel_wins` checked one frame of two plants
  1.4 km away whose random half-covered rectangles (2 px) could miss each other; now 390 and 470 m away, the
  invariant checked frame by frame until they share pixels.
* **Traced sun read from the lights' primary sun** (`meshes/feature/impostor`, `traced_grid.wgsl`): the grid picked the
  brightest light of the light list with a shadow index; a ray-traced sun (`shadows.sun_mode = rays`, the bench's
  and the default) has none (its shadow intent is a flag), so the tracer never ran in rays mode, entity impostors
  included. It now reads `helio_light_api::DIRECTIONAL_LIGHTS` row 0 (the lights' own pick; no grid when its
  radiance w says it casts no shadow), as `sun_rays` does. Three entry points and the light-list snippet are gone.
* **Cells past 8 192 were never culled** (`helio_foliage_api::MAX_CELLS_PER_LAYER`): the reference layout's trees
  file has about 13 500 cells of 128 m (15 km), and the cull's first pass dispatches a lane a cell up to the
  constant, so the last third of the forest was never drawn (the `far` station had no tree at all, in every
  earlier picture). The constant is 32 768 now (23 km of 128 m cells; the surviving-cell lists `CELL_CAPACITY`
  65 536), and a file with more cells fails to load with that reason (`foliage_component::stored::load`) instead of
  losing them in silence.

### Bench settings (reference parity, bench project only)

`gi.enabled = false` (the references have a fixed sky/ground ambient and no GI; measured -2.9 ms, image unchanged),
`texture_feedback.enabled = false` (the references keep every texture resident; -0.9 to -2 ms), level
`clouds_enabled = false` (`--clouds off` of the reference pictures; their shadows were the dark blotches),
`impostors.traced_shadows = true`, `impostors.drawn_leaf_normals = false` (the reference's mean normal; measured
neutral: canopy 50.70 -> 51.16, ridge 44.99 -> 43.95, aerial 33.40 -> 33.34). Plugin defaults unchanged except
the new settings below.

### Scoreboard (2026-12-10 night; same map, the reference's stations, captures 1920x1080 at fov 60)

GPU ms: the sum of the top-level passes' timestamp means over 6 s, the viewport at 1861 x 1074 with TSR `balanced`
(internal 1247 x 720, 0.9 MP). For 2560 x 1440 at the same preset (1.65 MP) the pixel-bound passes take about 1.8
times this; the culls, the grid and the far points do not scale with pixels. The b0 column ran at 8 frames a second
(the GPU clocked down; every pass reads slow), the others at 100 to 146.

| Station | b0 start (diff / ms) | s3: traced plants, sun fix, all cells (diff / ms) | s5: + bench GI and feedback off (diff / ms) | Luminance s5 | Reference GPU ms (web, RTX 5080, native 1080p) |
|---|---|---|---|---|---|
| floor | 67.3 / 12.5 | 76.2 / 8.8 | 76.6 / 4.4 | 0.75 | 9.00 |
| canopy | 38.0 / 12.5 | 50.2 / 9.3 | 50.7 / 5.3 | 1.07 | 8.67 |
| ridge | 41.8 / 11.9 | 45.0 / 8.9 | 45.0 / 4.6 | 1.03 | 8.28 |
| aerial | 31.8 / 11.3 | 33.4 / 8.8 | 33.4 / 4.5 | 1.13 | 9.63 |
| high | 28.0 / (no reading) | 27.6 / 6.8 | 27.6 / 2.4 | 1.13 | 9.86 |
| far | 33.1 / 10.3 | 38.6 / 8.1 | 38.6 / 3.7 | 1.00 | 6.80 |

Why the image numbers rose while the pictures moved toward the reference: b0's far view had no forest (the cell
cut-off) and the sky of every station had our volumetric clouds where the reference's sky has painted clouds;
removing ours (the reference ran without its volumetric ones) left a clear blue sky against the reference's
cloudy one, which dominates the canopy and far numbers. The ground is the largest remaining difference at floor,
canopy and ridge: ours is the project's 11-layer terrain material on a mesh its masks were not authored for
(pale dirt), the reference's a lawn layer (green). With the cover stand-in now past 1.8 km, the traced crowns
shade the ground tree by tree (canopy picture: shadows under every tree, crowns darker on their shaded side).

Costs at the aerial, s5 (ms): ImpostorGBuffer 1.8 to 2.1, StoredFoliageCull 0.18 (was 0.76 to 3.3 before the
workgroup atomics), ImpostorTrace 0.3 to 0.4 (the reference's shadow trace: 2.3 to 5.5 ms), ImpostorTraceGrid 0.02 to
0.08 (rebuilds only), StoredFoliageExpand 0.3, TSR 0.3 to 0.5.

### Far points 6 px against 2 px (the look)

At 6 px the mid distance (1.5 to 5 km) is whitish-pale where the reference is dark green; at 2 px it is green like the
reference (`s4_pts2`), but the aerial costs 13.6 ms against 8.8 (the impostor march takes the 2 to 6 px trees).
Cause: a far point is one mean colour of the whole atlas, its normal pulled up toward the sky by its shortness and
no baked occlusion, so it is lit like a sunlit roof; the reference's far point samples the atlas texel of the view
facing the eye at its point (albedo with occlusion, its normal, its visibility; web `far_gbuf.wgsl`,
`tf_far_core.wgsl` `COL 1` uses the view's mean texel). Not fixed tonight: it needs per-view means (or atlas
sampling) in the points pass. The bench keeps 6 px for cost; the whitish band is this, not the "white speckles".

### Remaining, in order

1. Far points as the reference shades them (above).
2. The ground's paint on the reference terrain (data: a lawn material or masks for this mesh).
3. Trace reach: the grid window is 4 km across the sun (reach 1.8 km); the aerial, high and far stations see
   mostly farther ground, which takes the cover stand-in. A wider window (1024 cells) traces 3.8 km for about 4 times
   the casters (64 bytes each).
4. Sky-visibility bake channel (ledger row 9) and the reference's tonemap (row 28): not started.
5. A transient: the first capture right after an impostor setting changed showed no traced shadows (once); a
   capture 40 s later did. Not investigated.
6. The viewport field of view: picking and the selection drag still assume 45 degrees
   (`helio_renderer/renderer.rs`, `FRAC_PI_4` near lines 1533 and 1686) while `rendering.camera_fov_y_degrees` draws at
   another; clicks miss at 60.
7. `rendering.tsr_quality = native` in the session made the viewport's frame panic ("drawing a frame panicked",
   no message in the log). Not investigated.

### Ledger rows changed by this pass

* Row 11 (mean normal): built (`surface_with_crown_spread`); bench on, plugin default still the drawn normals.
* Row 22 (per-frame cull): the per-plant work remains (structural), its atomics cut 4 to 18 times.
* Row 26 (sun shadow of plants): built, the reference's own trace (stored plants as placed casters of the impostor
  tracer, which now runs in rays mode).
* Row 32 (ambient/GI): REVERT for the bench (GI off, the references' fixed ambient has no GI); the engine default
  stays on. The GI's hit cost on this map was the terrain's 37-texture graph, not impostors.
* New: clouds (REVERT in the bench, reference `--clouds off`), texture feedback (REVERT in the bench, the references
  stream nothing), the cover stand-in's start (`shadows.sun_far_cover_from`, follows the web reference's
  traced-near, stand-in-far split).

## Second structural parity pass (2026-12-10, late night)

Same map, stations, capture size and GPU-time method as the pass above (1861 x 1074 viewport, TSR `balanced`,
internal 1247 x 720; pass sums over 6 s). The diff tool now also takes the reference's `debug1` picture as a
mask (`imgdiff.ps1 -Mask`): it prints the difference without the sky, on the plants alone, on the ground alone, and
an 8 x 8 block mean without the sky (the references' own structure measure; it ignores per-pixel noise).
Captures: `bench\results\parity\s7*`.

### 1. Far points shaded as the reference's (built, measured)

Replaced 2026-12-21: a point reads a texel of its view's 16 x 16 thumb instead of blending the views' means
(`MESH_IMPOSTOR_PLAN.md`, "Points are drawn from thumbs"). The rows and the view mapping below stay.

The reference's far point (web `tf_far_core.wgsl`, COL 1) is the mean texel of the atlas view facing the eye: albedo
with occlusion, the normal, the visibility. Ours was one mean of the whole atlas, its normal pulled up toward the
sky by its shortness. Now:

* `impostor_mean` holds, after the `IMPOSTOR_MAX_SLOTS` slot rows, one row a view of each resident atlas (the
  coarsest level of that view's frame, averaged over its covered texels): albedo and the foliage share, mean normal
  and baked occlusion, spread, roughness, metallic and transmission (`helio_mesh_api::ImpostorMeanRow`, 64 bytes;
  the slot row names its first view row, grid and mapping). Reducer and publisher: `meshes_component`,
  `impostor_mean_reduce.rs` (`reduce_mean` -> `AtlasMean`, `mean_rows`). About 9 KB an atlas at 12 x 12 views.
* The view mapping (`impostor_oct_encode`/`_decode`, `impostor_view_blend`: the three views round a direction and
  their sharpened weights) moved from the impostor feature's `impostor_views.wgsl` to the meshes api
  (`shaders/impostor_view_mapping.wgsl`, snippet `mesh_impostor_view_mapping`); the march puts the same file in front
  of itself. The per-tree tint (`impostor_tree_tint`) moved to the `mesh_impostor_mean` snippet, so the impostor and
  the far points take one function.
* `stored_points.wgsl`: each point blends the three views' rows round the eye's direction in the plant's space
  (the expected look of the reference's one view picked by chance, without its noise), covers with those views'
  foliage share, takes the record's tint seed, and packs roughness, occlusion, spread and transmission;
  `points_resolve.wgsl` writes them as the impostor writes a texel (`surface.ao`, transmission, crown,
  `surface_with_crown_spread`). The normal faces the eye (the reference's `n_dir`). No metallic (the reference's
  plant shading has none).

| Station | before (s6, diff / no-sky 8x8 / GPU ms) | view means, points 6 px (s7a) | view means, points 2 px (s7b) |
|---|---|---|---|
| ridge | 43.95 / 31.19 / 4.6 | 43.79 / 30.59 / 4.6 | |
| aerial | 33.34 / 24.07 / 4.5 | 31.89 / 21.60 / 4.5 | 31.99 / 21.95 / 10.2 |
| high | 27.57 / 20.79 / 2.4 | 25.70 / 18.00 / 2.4 | |
| far | 38.60 / 25.77 / 3.7 | 36.33 / 21.26 / 3.8 | 36.23 / 21.13 / 7.2 |

The 2 px look at the 6 px cost: points at 6 px now measure as 2 px do (aerial 31.89 against 31.99, far 36.33
against 36.23) at 4.5 ms against 10.2. Floor and canopy have no far points (unchanged). The bench keeps 6 px.

**The white speckles on far hills** remain and are not the points' shading: in the albedo debug view (4) the far
plants' brightness varies 2.5 times as much pixel to pixel as the reference's albedo (luminance deviation 17 against
7 levels on its plant pixels at `far`): single pale pixels are whole stand-in trees (aspen_A for the 690k pines,
aspen_B for oak, alder_C for birch; light deciduous greens where the reference has dark conifers) with the tint's
brightness up to 1.26. Asset gap (`Reference layout A/B`, section 4), not an engine change.

### 2. Ground and sky (bench data, measured: neutral)

* Bench lawn material `assets\fab\ground_ref\lawn.material` (the project's grass/moss layer 0 over its forest-floor
  layer 8 in ragged patches of two value noises, 2.5 m tiles like the reference terrain's uv, layer 0/8 normals and
  ORM), assigned in `forest_ref_layout.level`'s ground slot (file edit, not an editor save). Generator:
  `make_lawn.ps1` in the session scratchpad. Its albedo matches the reference's ground albedo (`debug3`, ground
  pixels at `canopy`: ours 93 102 53 against 84 83 48, sRGB levels). Engine defaults unchanged.
* Result (s7f against s7a): canopy 51.15 -> 49.47 (ground 66.8 -> 63.3), ridge 43.79 -> 43.92, high 25.70 -> 26.91,
  far 36.33 -> 36.42, aerial 31.89 -> 31.88, floor 76.61 -> 77.67. Sum of the six no-sky numbers 274.97 -> 275.40,
  ground-only 281.7 -> 280.0: neutral. Near it is closer (canopy), far it is greener than the reference's far ground
  (painted by moisture, slope and height on the desktop, which neither material reproduces). Kept in the bench as
  the reference's near ground; the ground's paint does not drive the remaining difference.
* Sky: the reference's sky has painted clouds; ours is clear (the bench's clouds are off as the reference's
  volumetric ones were). No daytime painted-cloud layer exists (the sky texture panorama fades out by day,
  `.agents/SKY.md`), and any cloud picture would put its own clouds in other places, so the sky is measured out
  instead: every number above has a no-sky form. Sky alone differs by 15 (aerial) to 79 (floor) levels.

### 3. Tonemap and exposure (measured: keep)

The level's operator is the reference's (ACES fitted, `postprocess.wgsl` `tonemap_aces`, the same constants as
`resolve.comp`); sun x exposure is 10 x 1 against 4.6 x 2.2. Sweep of `tonemap_exposure` (no-sky diff / 8x8):

| exposure | canopy | aerial |
|---|---|---|
| 0.8 | 51.09 / 40.72 | 34.68 / 22.35 |
| 0.9 | 53.92 / 43.91 | 33.70 / 21.47 |
| 1.0 | 56.75 / 47.09 | 33.69 / 22.26 |

Canopy wants 0.8, aerial 0.9 to 1.0, and the floor is already too dark (luminance 0.74): no single exposure closes
it, so the gap is how light is split (sun against ambient, the crowns' inside), not the exposure. Kept at 1 (ledger
row 28 stands). Our output is sRGB-encoded, the reference's `pow(1/2.2)`: a few levels in the darks only. The
aerial's dark foreground band is not the tonemap: it is the edge of the traced sun (item 6).

### 6. Bugs found and fixed

* **Traced shadows vanished after a station jump** (the "first capture after a setting change" transient, here
  persistent: debug view 74 black, no traced shadow anywhere). The grid holds casters in the frame's space; its key
  had no world origin, so when the origin moved with the eye the window could come out the same and nothing rebuilt.
  The origin now folds into the grid's revision (`traced.rs`). The canopy numbers in `s6_meannormal` (64.86) and
  `s7c` were captured in that state; `s5`/`s7a`/`s7f` were not.
* **The traced reach stopped at 1400 m** whenever a shadow cull left instance casters out of the faces (the
  bench, the default): `traced_reach` returned the last cascade's end, while the cover stand-in starts at 1800 m.
  Receivers from 1.4 to 1.8 km read no traced and no cover shadow: the light band round the eye at `aerial` (the
  dark ring is the traced region). The reach is now the grid window always (`traced_reach(cell)`).
* **Traced reach as a setting**: `impostors.traced_cell_metres` (default 8 m: reach 1792 m; 16 m: 3584 m; rebuilds
  the renderer). With 16 m and the reach still capped at 1400 m (before the fix above), the far numbers got worse
  (aerial 33.55 -> 36.36: the cover moved out to 3584 m and nothing replaced it); to be measured again with the fix.
  `foliage.stored_traced_casters_k` must hold the window's plants: 16 m cells list 2.17M plants on this map (the
  default 1024k drops half).
* **`rendering.tsr_quality = native` panicked the frame**: `wgpu` "Attachments have differing sizes" (depth 1861 x
  1074, colour 1247 x 720). A TSR preset change rebuilds the graph off the frame thread, and `apply_resize_now` left
  the old graph unresized while it kept drawing against the depth made at the new internal size. The old graph now
  resizes unless a blocking rebuild replaces it the same frame (Helio `renderer/resize.rs`).
* **Picking and the gizmo assumed 45 degrees**: `HelioRenderer` keeps the field of view the last frame drew with
  (`drawn_fov_y`, from `rendering.camera_fov_y_degrees`); `pointer_ray`, the gizmo's projection and the context
  menu's ground placement (`ui_level_editor` `viewport/build.rs`, through `GpuRenderer::editor_fov_y`) use it.

After both fixes (s7i, 8 m cells, reach 1792 m): aerial 31.88 -> 30.91 (no-sky 33.55 -> 32.48, 8x8 21.93 ->
19.82), far 36.42 -> 35.98 (8x8 21.68 -> 20.58), others within 0.2; GPU +0.1 ms at the aerial (ImpostorTrace
0.3 -> 0.45 ms: receivers from 1.4 to 1.8 km now trace). **16 m cells with the fix** (s7j, cover from 3584 m,
`stored_traced_casters_k` 3072 for the 2.17M plants): aerial 32.48 -> 33.34, far 35.01 -> 35.46, ridge and high
within 0.3, +0.2 to 0.3 ms (ImpostorTrace 0.52 to 0.68 ms). Wider reach is worse than the cover stand-in past
1.8 km on this map: the bench and the default stay at 8 m. Measured and closed.

### 4. Sky-visibility bake channel (not built; estimate)

The reference takes ambient x `ao x mix(0.7, 1, skyVis)`. On the far plants at `far` our indirect light is about
40% of the plants' light (debug views 22 and 23, plant pixels, linear): a typical sky visibility of 0.5 would take
15% off that, 6% off the plants, 2 to 4 levels, in the direction of the measured excess (plant luminance 1.05 to
1.10 at canopy, aerial and high). It needs an atlas format version, a bake pass (12 rays a texel) and a map in the
march and in the view means: structural, not started in this pass. It is the next lighting item, with the split of
sun and ambient (item 3's sweep).

### 5. Floor grass (the reference's approach, not built)

The reference's grass is not geometry: `src/lawn.rs` and `shaders/lawn.glsl` of the native reference bake one
small square of real blades like a plant impostor, into views spaced evenly in azimuth and geometrically in slope
(low angles, where a standing eye sees a lawn), wrapping so the square tiles; the terrain's hit shader marches a ray
through that height field in the slab one blade high above the ground, each copy of the tile shifted by its own
random amount with ragged borders; far lawn is a coarser mip of the same atlas; only within a small radius of the
camera are the same blades drawn as geometry, shrinking into the ground as the layer fades in. Cost: one atlas and
a march in the ground's shading, nothing in the acceleration structures. Ours re-adding three blade layers cost ~9
ms and looked sparse (earlier pass). The match is a ground-layer parallax feature in the grass/foliage plugin (a
G-buffer contributor over the terrain's pixels, the impostor bake reused for the tile): several days, not built
here. The floor station's difference (77 levels, the worst) stays until then; its no-sky 8x8 is 62.9.

### 7. GPU time at 2560 x 1440 (estimate from two measured sizes)

The editor viewport cannot be 2560 x 1440 on this 3440 x 1440 monitor (the panel is 1861 x 1074). Measured at two
internal sizes (pass sums, the fixes in): TSR `balanced` (1247 x 720, 0.9 MP) and TSR `native` (1861 x 1074, 2.0
MP, now that `native` no longer panics; s7k). A straight line through the two gives each station's fixed and
per-megapixel part; 2560 x 1440 `balanced` renders 1.65 MP internally, and its output-resolution passes (TSR
resolve, post, lens, about 0.5 ms at 2.0 MP) grow 1.84 times.

| Station | balanced 0.9 MP (ms) | native 2.0 MP (ms) | 2560 x 1440 balanced (ms, estimate) | no-sky diff (native) |
|---|---|---|---|---|
| floor | 4.25 | 8.74 | 7.7 | 76.94 |
| canopy | 5.05 | 9.35 | 8.4 | 55.45 |
| ridge | 4.39 | 9.08 | 8.0 | 46.10 |
| aerial | 4.30 | 9.18 | 8.0 | 32.26 |
| high | 2.16 | 3.76 | 3.6 | 26.68 |
| far | 3.60 | 7.30 | 6.5 | 35.66 |

At native the largest pass is `ImpostorGBuffer` (2.6 to 4.6 ms), then `SunRays` (0.1 to 1.0), `ImpostorTrace`
(0.6 to 0.7), `GBufferClassicSources` (1.6 at the floor). The canopy is at the 8.3 ms target, the others under it;
the reference measured 6.8 to 9.9 ms (web, RTX 5080, native 1080p, 2.07 MP). Not measured: a real 2560 x 1440
frame (a packaged game window would give it).

### Settings (bench project unless named; defaults quality-first)

* New plugin setting `impostors.traced_cell_metres` (default 8; bench 8).
* Bench level: ground slot `assets/fab/ground_ref/lawn.material` (engine default material untouched).
* Unchanged and measured: `foliage.far_point_pixels` 6 (bench; plugin default 2), `tonemap_exposure` 1,
  `shadows.sun_far_cover_from` 1800, `foliage.stored_traced_casters_k` 1024.

### Scoreboard (2026-12-10 late night: s7i, 1861 x 1074, TSR balanced; diff / no-sky / no-sky 8x8 / GPU ms)

| Station | s5 (previous pass) | s7i (this pass) | Luminance s7i |
|---|---|---|---|
| floor | 76.6 / 75.9 / 61.2 / 4.4 | 77.7 / 77.3 / 62.9 / 4.3 | 0.74 |
| canopy | 50.7 / 58.4 / 48.3 / 5.3 | 49.4 / 55.8 / 45.9 / 5.1 | 1.09 |
| ridge | 45.0 / 46.1 / 31.2 / 4.6 | 43.9 / 46.0 / 30.8 / 4.4 | 1.01 |
| aerial | 33.4 / 35.2 / 24.1 / 4.5 | 30.9 / 32.5 / 19.8 / 4.3 | 1.07 |
| high | 27.6 / 27.6 / 20.8 / 2.4 | 26.9 / 26.9 / 19.8 / 2.2 | 1.10 |
| far | 38.6 / 38.9 / 25.8 / 3.7 | 36.0 / 35.0 / 20.6 / 3.6 | 0.96 |

(s5's masked columns are its own stored captures, masked afterwards, and `s6_meannormal`'s for ridge and aerial; floor
and canopy (no far points, so the same state) from s7a. The `s6_meannormal` canopy (64.9) was a no-traced-shadow capture.) What is left, by size: the floor's grass (item 5), the light split of sun and ambient
and the crowns' inside (items 3 and 4: canopy and aerial 7 to 10% too bright, floor 26% too dark), the stand-in
species (the far speckles), the sky's painted clouds (measured out).

### Ledger rows changed by this pass

* Row 19 (sub-2-px tier): the points' look is now the reference's COL 1 (view means) instead of one mean an atlas;
  the bench's 6 px stays justified by measurement (equal picture to 2 px, 5.7 ms less at the aerial).
* Row 26 (sun shadow of plants): the receivers' reach is the grid window whatever the cull (was 1400 m with one);
  the grid rebuilds when the world origin moves.
* Row 28 (tonemap): KEEP confirmed by an exposure sweep (no single exposure closes it).
* Row 9 (sky visibility): still open; estimated 2 to 4 levels on far plants.
* Row 35 (haze and sky): the sky is measured out (`imgdiff.ps1 -Mask`); the reference's painted clouds have no
  daytime counterpart in the engine.

### 8. Tests run (release, shared target, `--test-threads=1`, software adapter only)

Passed: shader validation (`shaders_validate`, now including `stored_points.wgsl` and `points_resolve.wgsl`, which
it did not cover), `wgsl_rows` (new `the_impostor_mean_row_matches_the_rust`), `stored_points_gpu` 4/4 (new
`a_point_takes_the_look_of_the_views_facing_the_eye`), `stored_expand_gpu` 11/11, the impostor mean reducer 5/5
(new: per-view means, slot rows naming their views), the impostor feature's naga/fxc shader tests and settings tests
(new setting), `reach_tests`, `canopy_cover` 4/4, the deferred lighting tests (`crown_sheen_gpu`,
`broad_transmission_gpu`, globals and layout), `cargo test -p one_owner` (2/2: the view mapping and the tint moved,
not copied). Not run: `mesh_rays_gpu` (needs ray queries: real GPU only), the impostor `traced` test (real GPU;
it compiles), clippy (stops at `engine_state/src/settings.rs`: `std::fs` calls the workspace's clippy config
disallows, an uncommitted change that is not this pass's), `just arch` (no Python on the shell's PATH).

## Third parity pass (2026-12-10, morning)

Same map, stations and capture size as the two passes above. Captures: `bench\results\parity\u*` (u0 the
starting state, u4 albedo, u5 haze sweep, u7 final, u8 haze re-sweep). No engine code changed in this pass: every
cause found was bench data.

### How the reference's debug pictures are encoded (read before comparing to them)

The desktop reference writes its debug views without the tonemap and without a gamma (`resolve.comp`: `tonemap`
0 for debug views, `clamp(hdr, 0, 1)` into an RGBA8 UNORM image), and its albedo view is `sqrt(alb) x 1.4`
(`main.rgen`, `dbg == 3`). So `debug3` decodes as `alb = (v / 255 / 1.4)^2` and `debug5` (sun visibility) as `v /
255`. The earlier passes read `debug3` as sRGB-encoded albedo: every "albedo matches the reference" statement
above (the lawn's 93 102 53 against 84 83 48, section 2 of the second pass) compared the wrong numbers. Decoded
correctly, our leaf albedo was 1.6 to 1.9 times the reference's and our ground's 2 times.

### 1. The light split, line by line (measured)

Tools (session scratchpad, not in the repository): `lightfactor.ps1` inverts both tonemaps per pixel (ours: sRGB
decode then ACES fitted; the reference's: `pow 2.2` then the same ACES, exposure folded in) and divides the
radiance by the decoded albedo per class of the reference's `debug1` mask; `split.ps1` reads our direct (22) and
indirect (23) views over our albedo (4); `simsplit.ps1` rebuilds our picture as `ACES(ka (direct + kb indirect))` to
test an albedo or ambient change before making it.

The reference's lighting of a plant or the ground (`main.rgen` 487-811, forest scenes, no globe): `direct = alb/pi
E max(ndl,0) sh` with `E = (1, 0.92, 0.80) x 4.6`; leaf transmission `trans 2/pi E transW sh` (`transW = 0.25 (1 -
ndl)` on an impostor hit, `max(-ndl, 0)` on a mesh leaf); a Fresnel-only sheen on impostors; ambient `alb x
mix(ground (0.05, 0.06, 0.035), skyUp (0.13, 0.20, 0.36), n.y/2 + 1/2) x ao` (no 1/pi: the hemisphere constants
are radiance); 30 m AO rays on the ground; then exposure 2.2 and ACES. Ours: the frame's BSDF on the light's
radiance (sun 10, colour (1, 0.95, 0.88)), the atmosphere's cosine-convolved sky (`surface_ambient`,
`sky_table_eval`) as ambient, exposure 1 and the same ACES.

What was measured, per class (canopy, before any change): light over albedo on the crowns 1.33 ours against 1.45
reference, on the ground 1.44 against 0.99; albedo on the crowns 0.140 against 0.082, ground 0.125 against 0.061.
So the crowns took the same light and were too bright by their albedo, not by the light split. At the floor
the lawn took 0.94 against 4.6: most of it under a shadow the reference does not have (below).

Three structural causes, in order of size, all bench data:

* **The sun came from the wrong side.** The level's sky rotation `[-38, 215, 0]` was chosen as "travel heading =
  azimuth + 180" with a clockwise heading; object yaw is counter-clockwise about +y (right-handed), so the sun
  stood at azimuth 145 (south-east) instead of the reference's 35 (north-east). Measured from shadows (top-down
  and side views of an isolated tree, debug view 72): shadows fell to the north-west. Every station was lit from
  the mirrored side: the floor looks into the sun in the reference (back-lit grass and crowns) and had the sun
  behind it in ours, with a stand of beeches to the right throwing a shadow over half the lawn (the large dark
  shape of every earlier floor picture). Fixed in `forest_ref_layout.level`: `[-38, 145, 0]`. Note the two
  conventions: `level_editor_set_camera` takes a clockwise yaw (forward `(sin, -cos)`), an object's rotation a
  counter-clockwise one.
* **Albedo.** The reference normalises every species' foliage texture to a mean linear luminance of 0.09 (grass
  0.085) and multiplies it by the species' material tint `mix(1, 2 tint, 0.6)` (`textures.rs`
  `FOLIAGE_LUMINANCE`, `tri.rchit` `ueTint`; tints from `plants.bin`). Our rendered leaf albedo, measured per
  species on an isolated tree of each (`findtrees.ps1`, debug view 4, near mesh and impostor agree), was 0.13 to
  0.17; the reference's targets 0.071 to 0.090. The textures cannot tell it: ours carry no alpha (the reference's
  have the leaf mask), so their unmasked means mislead (alder 0.067, rendered 0.13). Grass does match the
  reference's texture (0.212 against 0.213), so its gain is the reference's own (0.40). Per-variant gains in
  calibrated copies of the leaf materials (`assets/fab/calib/*.material`, a `color_multiply` before
  `base_color`), assigned per type through the foliage file's material slots (`bench\tools\ref_layout\retype.exe`:
  `forest_ref_layout_trees_cal.foliage`, `..._ground_cover_cal.foliage`; the atlases re-key by their materials
  and bake again, 10 s each): aspen_A (pine) 0.52, hazel_B 0.64, aspen_B (oak) 0.46, beech_B 0.56, beech_A (spruce)
  0.68, alder_C (birch) 0.56, wild_0 0.40. Bark unchanged (the reference does not normalise bark).
* **Ground albedo (item 4).** Our lawn 0.125 to 0.157 against the reference's 0.061 to 0.079: `lawn_cal.material`,
  gain 0.5.
* **Ambient and haze.** Our up-facing ambient over albedo was 0.165 against the reference's 0.43 (exposed), and our
  sky 4.8 times darker than the reference's painted sky. The reference's haze is a uniform extinction of Rayleigh
  plus 2e-6 per metre with a bright in-scatter colour (`main.rgen` `hazeColor`, 1180-1184). The generic knob that
  raises sky, ambient and aerial perspective together is the atmosphere's Mie scattering: swept 0.004 (Earth
  default), 0.012, 0.02, 0.03, 0.045 per km in the bench level; 0.02 is best on the no-sky 8 x 8 sum (still a clear
  day: about 110 km visibility). Engine default unchanged. A live edit of the ground's material slot made the
  editor rebuild the terrain's 6.4 M-triangle BLAS and lose its device (TDR), once; material changes are made in
  the files and the editor started again since.

After all four, more ambient no longer helps (rebuilding canopy from its direct and indirect views at ambient x1.5,
x2, x2.6 is worse each time), so no engine change to the ambient: the haze brought it up with the sky. Our
crowns' light over albedo at `canopy` is now 1.08 against 1.45 (the sun behind the eye in both), within what the
per-species albedo sampling can tell. What still separates the floor is the lawn: light over albedo 1.6 against
4.6, the reference's blades back-lit and transmitting (`trans = albedo x 2` on a blade) where ours is a flat
textured ground (item 2).

| Station | s7i (start) | u4: albedo calibrated (leaves, grass, ground) | u5: + haze 0.02 | u7: + sun at azimuth 35 (final) | GPU ms u7 |
|---|---|---|---|---|---|
| floor | 77.7 / 77.3 / 62.9 | 81.8 / 82.3 / 69.6 | 79.8 / 81.8 / 69.1 | 66.5 / 64.4 / 44.2 | 4.2 |
| canopy | 49.4 / 55.8 / 45.9 | 44.1 / 48.1 / 37.4 | 42.7 / 47.9 / 37.5 | 40.4 / 45.5 / 35.7 | 4.9 |
| ridge | 43.9 / 46.0 / 30.8 | 41.6 / 42.8 / 28.2 | | 42.5 / 44.6 / 31.0 | 4.2 |
| aerial | 30.9 / 32.5 / 19.8 | 30.5 / 32.1 / 18.8 | 27.6 / 29.1 / 16.7 | 26.8 / 28.7 / 16.0 | 4.1 |
| high | 26.9 / 26.9 / 19.8 | 25.5 / 25.5 / 16.3 | | 24.1 / 24.1 / 15.7 | 2.2 |
| far | 36.0 / 35.0 / 20.6 | 35.5 / 34.2 / 20.6 | 31.1 / 32.6 / 19.7 | 36.4 / 33.9 / 21.3 | 3.5 |

(diff / no-sky / no-sky 8x8; 1861 x 1074, TSR balanced, internal 1247 x 720; GPU ms is the sum of the top-level
passes of `show_performance` over 5 s, twice, with `level_editor_set_keep_rendering` on (145 fps): the profiler
recorded no GPU events this session. Luminance ours / reference at u7: floor 0.85, canopy 0.93, ridge 1.02,
aerial 1.04, high 1.05, far 0.93. Haze re-swept with the sun fixed: 0.012, 0.02, 0.03 give 8 x 8 sums 164.1,
163.8, 166.6; 0.02 kept.) The sun fix moved ridge and far back by one to two levels: with the sun now behind-left
at `far` (yaw 140) the clear sky away from the sun is darker than the reference's painted, cloud-lit one (sky
alone 28 -> 41), and both stations' plants are lit from the reference's side, which leaves the stand-in species
and the ground's paint as what differs. The cost is unchanged (data only): GPU 2.2 to 4.9 ms at 0.9 MP, about
8 ms at 2560 x 1440 by the second pass's straight line.

### 2. Floor grass (not built; design kept, blocked by this session's scope)

Not started: the reference's lawn is a tiling impostor of a small square of real blades marched in the ground's
shading, plus real blades within a small radius (`src/lawn.rs`, `shaders/lawn.glsl`, `lawnh.glsl`, the lawn branch
of `tri.rchit` 520-556: blade albedo modulated by the ground layer under it, transmission `albedo x 2`, its own AO
rays). It is the largest remaining difference (floor no-sky 64.4; lawn light over albedo 1.6 against 4.6). The
owner is the foliage plugin (a ground-layer G-buffer contributor over the pixels of a mesh marked
`foliage_ground`, the tile baked by the impostor bake with a wrapping view set); the editor in this session could
only be driven with data changes (a running editor I had not started, then one I had to start again after the
TDR), and a feature of this size needs its own build, tests and a GPU A/B. Not blocked by a decision.

### 3. Sky-visibility bake channel (not built)

Unchanged from the second pass's estimate (2 to 4 levels on far plants). Needs the atlas format version 4 with a
visibility map (the reference's 12 rays a texel, half resolution), the bake pass, the march and the view means
reading it, and a rebake of every atlas (old version-3 atlases then fail to decode and bake again, which the store
already does for a version mismatch). Not started this session.

### 4. Ground colour (done, above)

`lawn_cal.material`, gain 0.5 over the second pass's lawn: ground albedo 0.075 against the reference's 0.061 at
`canopy` (was 0.125).

### 5. Stand-in species (recorded: the Clade gap)

Nothing for pine, spruce, oak, birch or heather exists under `fab-forest` (its `zips` hold the black alder, hazel,
aspen and beech USDs and grass/ground scans only), under `refsrc` (the web reference ships no meshes in the source,
its pack's meshes part was not fetched and is the reference's own export) or under the native reference (only a
biome picture). The low-poly `BirchTree_*` meshes under `fab-forest\fix` are another art style. The far speckles stay
until the Clade Norway Spruce, Baltic Pine, English Oak, Silver Birch and Heather are exported; the stand-ins'
leaf albedo is now the species' (the gains above), so what remains is their shape and hue, not their brightness.

### Settings and data changed (bench project only; engine defaults untouched)

* `forest_ref_layout.level`: sky rotation `[-38, 145, 0]` (was 215: the sun at azimuth 145); atmosphere
  `mie_scattering` 0.02 (was 0.004); trees file `forest_ref_layout_trees_cal.foliage`, ground cover
  `forest_ref_layout_ground_cover_cal.foliage`, ground slot `assets/fab/ground_ref/lawn_cal.material`. The original
  files are kept beside them.
* New bench assets: `assets/fab/calib/*.material` (seven calibrated copies), `assets/fab/ground_ref/lawn_cal.material`.
* New bench tool: `bench\tools\ref_layout\retype.rs` (material slots of a stored foliage file's types).

### Ledger rows changed by this pass

* Row 28 (tonemap/exposure): KEEP stands; the gap the exposure sweep could not close was the sun's side, the albedo
  and the haze.
* Row 32 (ambient): the measured ambient gap (0.165 against 0.43 over albedo, up-facing) is closed by the
  atmosphere's haze in the bench, not by a constant hemisphere; engine unchanged.
* Row 35 (haze and sky): REVERT in the bench to the reference's brighter haze (Mie 0.02); the engine default stays
  the clear-day Earth value.
* Row 10 (per-tree colour): the species' own tint and luminance normalisation (the reference's `ueTint`,
  `FOLIAGE_LUMINANCE`) are now applied as bench material gains; the per-tree tint seed was already there.
* New: the sun's azimuth of the reference-layout level (a data bug since the layout pass: every earlier pass
  compared against the mirrored sun).

### What is left, and whether a real improvement remains

Yes. In order of size: the floor's lawn (item 2: floor no-sky 64, the worst station by 20 levels), the stand-in
species (the Clade gap), the reference's painted sky (measured out), the sky-visibility channel (2 to 4 levels
on far plants). None of them is a tuning of what exists.

## Fourth parity pass (2026-12-10, day)

Same map, stations, capture size and GPU method as the third pass (1861 x 1074, TSR `balanced`, internal 1247 x 720;
pass sums of `show_performance` over 5 s, twice, 145 fps). Captures: `bench\results\parity\v*` (v0 the starting
state, v6 after item 1).

### 1. Floor grass: the reference draws no lawn layer (measured, read)

The third pass's design (a tiling lawn impostor marched in the ground's shading) is the native reference's `--lawn`
option, and the stored reference pictures were not made with it: `refsrc\reference\temperate8\4m\reference.json`
lists the capture's arguments (`--species Tree_,Shrub_,Wild_Grass --frames 64 --views ... --radius 7450 --clouds
off`, no `--lawn`), and `ImpostorSettings::lawn` is `false` by default in that engine (`src/main.rs:161`; only
`--park` turns it on). The reference's floor grass is its `Wild_Grass` **patches**, 147,532 of them, real alpha-tested
cards to about 20 m and impostors beyond (debug view 1: the near grass is green, mesh). Building the lawn would add a
look the reference does not have, so it was not built (ledger row 40 below).

What did differ, by size:

* **The patch asset.** The reference builds each patch with `tools/grass_to_mtree.py`: the Megascans asset's eight
  LOD0 clumps on a jittered grid of spacing `0.55 x mean clump footprint` inside a 2.6 m disc with a ragged edge,
  random yaw and scale 0.8 to 1.25, normals bent up (`0.45 n + 0.55 up`). That is 105 clumps, 449k triangles, bounds
  +-1.5 m by 0.51 m, the pack's `Wild_Grass_Patch_A` exactly. Ours (`wild_0`) was 48k triangles of sparser cards. New
  bench tool `bench\tools\ref_layout\grass_patch.js` (the reference's recipe, its own seeded generator: the same
  distribution, not the same clumps) wrote `assets/fab/grass/wild_ref/wild_ref.gltf`, imported through the editor
  (`asset_import_source`, link) into `wild_ref.mesh`. `retype.exe` gained `mesh:<substring>=<path>` and
  `rh:<substring>=<radius>,<height>` rules; `forest_ref_layout_ground_cover_ref2.foliage` is the calibrated ground
  cover with the new mesh (r 1.7, h 0.51). Floor no-sky 8x8 44.1 -> 41.3, GPU +0.3 ms.
* **The grass material**: the reference shades every leaf top glossy (`rough = 0.35`, `tri.rchit` `FLAG_GLOSSY`) and
  transmits `albedo x 16 x tint x mask` (`TRANS_GAIN` 8, about 2.4 times the albedo). Bench copy
  `assets/fab/calib/wild_ref.material`: roughness 0.35, transmission 1 (the engine's bound: a thin surface lets
  through at most its own colour, `material_transmission` clamps to 1). Measured neutral (8x8 40.3 with, 39.9
  without, under the fixed alpha test); kept, being the reference's values.
* **Alpha test of near leaves**: `foliage.near_leaf_alpha` `hashed` (default) keeps a card's average coverage, which
  for the clumps' fine blades reads as a thin wisp; the reference tests a fixed threshold (`tri.rahit`, lowered with
  the mip). Bench `test`: 41.7 -> 40.3 at the floor, no station worse (v6). Plugin default unchanged.
* **The switch distance** (ledger row 16, now measured): the reference draws grass cards to 20 m (`lod_scale.max(0.4)`
  of `--lod 50`) and trees to 50 m x height/16; ours switches by pixel width, and at the bench's internal 720 px and
  60 degrees a 16 m tree switches at about 16 m, grass at about 8 m. `switch_pixels` 200 (trees to ~50 m, grass to
  ~25 m, the reference's distances): floor 8x8 40.3 -> 39.0 for +7 ms (`GBufferClassicSources` 7.6 ms). Rejected:
  1.3 levels are not worth 7 ms on the 8.3 ms budget. KEEP with this measurement.

What remains at the floor is light, not geometry: on the reference's mesh pixels the reference's radiance over
albedo is 4.9 / 5.5 / 7.1 (R/G/B, `chan.ps1`), ours 3.0 / 2.7 / 3.4, and on its bare ground 5.0 against 1.5. The
reference's own direct term (`alb / pi x E x cos x sh`, E 4.6 x (1, 0.92, 0.8), exposure 2.2, ambient `skyUp` 0.2)
reaches at most about 2.3 times the albedo on a sunlit flat surface, so the debug-3 albedo is not what those pixels
are shaded with (their glossy forward lobe on blades seen against the sun is the likely rest: GGX 0.35 at grazing
views adds several albedos); not settled.

| Station | v0 (start, = u7) | v6 (item 1) | GPU ms v6 |
|---|---|---|---|
| floor | 66.5 / 64.4 / 44.1 | 65.0 / 62.4 / 40.3 | 4.5 |
| canopy | 40.4 / 45.5 / 35.7 | 40.1 / 45.1 / 34.8 | 5.5 |
| ridge | 42.5 / 44.6 / 31.0 | 42.2 / 44.3 / 30.1 | 4.4 |
| aerial | 26.8 / 28.7 / 16.0 | 26.6 / 28.5 / 15.4 | 4.3 |
| high | 24.1 / 24.1 / 15.7 | 24.1 / 24.1 / 15.5 | 2.1 |
| far | 36.4 / 33.9 / 21.3 | 36.4 / 33.8 / 20.9 | 3.7 |

(diff / no-sky / no-sky 8x8.)

### 2. Sky-visibility bake channel (ledger row 9, built)

The reference stores a fourth map (a visibility fit, 12 rays a texel over the whole sphere, 2.2 radii) and applies
`ao x mix(0.7, 1, skyVis)` in its hit shader, `skyVis = a + 2/3 b.y`. A rooted plant turns only about up, so `skyVis`
is one number a texel, and the reference's `ao` scales only the sky's light, as our stored occlusion does
(`ao_combined` multiplies the indirect diffuse alone in `deferred_lighting.wgsl`). So the factor is baked into the
existing occlusion channel: no new map, no atlas format version, nothing read at run time (the march, the view means
and the far points read the same texel). Built in the meshes plugin's bake (`bake_trace.wgsl`: visibility rays traced
after the occlusion rays through the same queue, cut-outs passed as for any occlusion ray; `bake_texels` multiplies),
setting `impostors.bake_visibility_rays` (default 12, the reference's; 0 = off), part of the stored identity only when
above 0, so old atlases keep their identity and every atlas bakes again once with it (the bench's eight took about a
minute). `.agents/MESH_IMPOSTOR_PLAN.md`, "As built" of the GPU bake, has the details.

Interleaved A/B in one editor (`bake_visibility_rays` 0 against 12, session setting; no-sky / 8x8):

| Station | 0 | 12 |
|---|---|---|
| floor | 62.8 / 40.8 | 63.1 / 41.3 |
| ridge | 44.8 / 30.8 | 42.6 / 28.8 |
| aerial | 28.5 / 15.4 | 29.0 / 16.4 |
| far | 33.8 / 20.9 | 32.7 / 20.6 |

Ridge 2 levels, far 1 closer; aerial 0.5 to 1 and the floor 0.3 to 0.5 further (darker crowns where ours is already
near the reference's brightness). Net on the four: no-sky -2.5, 8x8 -0.8. Kept (the reference's value, a net gain,
no run-time cost). GPU at the six stations after the rebuild: 4.4 / 4.7 / 3.9 / 4.0 / 2.1 / 3.5 ms (floor, canopy,
ridge, aerial, high, far), not above item 1's.

| Station | v6 (item 1) | v7 (item 2, new editor) | GPU ms v7 |
|---|---|---|---|
| floor | 65.0 / 62.4 / 40.3 | 65.3 / 63.1 / 41.3 | 4.4 |
| canopy | 40.1 / 45.1 / 34.8 | 39.7 / 44.5 / 35.1 | 4.7 |
| ridge | 42.2 / 44.3 / 30.1 | 41.0 / 42.6 / 28.8 | 3.9 |
| aerial | 26.6 / 28.5 / 15.4 | 27.0 / 29.0 / 16.4 | 4.0 |
| high | 24.1 / 24.1 / 15.5 | 23.4 / 23.4 / 15.1 | 2.1 |
| far | 36.4 / 33.8 / 20.9 | 35.6 / 32.7 / 20.6 | 3.5 |

**Which grass file each row used** (so rows compare with the third pass's u7): v0 and the third pass's u7 used
`scene/forest_ref_layout_ground_cover_cal.foliage` (mesh `wild_0`, material `calib/wild_0.material`: albedo gain
0.40, roughness 0.82, no transmission) with `foliage.near_leaf_alpha` hashed. v1 used `..._ground_cover_ref.foliage`
(mesh `wild_ref`, the same `calib/wild_0.material`); v2 and v3 `..._ground_cover_ref2.foliage` (mesh `wild_ref`,
`calib/wild_ref.material`: the same gain 0.40, roughness 0.35, transmission 1), v3 with `near_leaf_alpha` test; v5
`..._ref.foliage` with test (the gloss A/B). v6 onward: `..._ground_cover_ref2.foliage` with test, which the level
file now names (`object_900006`; the old file is kept beside it, the pass-3 level is backed up in the session
scratchpad as `backup/forest_ref_layout.level.pass4`) and `foliage.toml` `near_leaf_alpha = "test"`. The albedo gain
of the grass is 0.40 in every row; only the mesh, the gloss/transmission and the alpha test differ.

### 3. Debug views at ridge and far: what is left, by size (measured)

Per class of the reference's debug-1 mask (`lightfactor.ps1`, `split.ps1`, `classstats.ps1`; v9c captures):

| Station | class (share) | radiance ours / ref | albedo ours / ref | light over albedo ours / ref |
|---|---|---|---|---|
| canopy | plants 56% | 0.84 | 0.083 / 0.082 | 1.20 / 1.45 |
| canopy | ground 10% | 1.58 | 0.060 / 0.061 | 1.59 / 0.99 |
| ridge | plants 53% | 0.89 | 0.105 / 0.081 | 1.42 / 2.10 |
| ridge | ground 17% | 1.49 | 0.089 / 0.053 | 1.74 / 1.96 |
| aerial | ground 25% | 1.17 | 0.206 / 0.070 | 1.27 / 3.19 |
| high | ground 42% | 1.10 | 0.255 / 0.071 | 1.17 / 3.86 |
| far | plants 39% | 0.90 | 0.121 / 0.083 | 1.18 / 1.92 |
| far | ground 27% | 1.00 | 0.139 / 0.080 | 1.38 / 2.41 |

* **The forest floor under the canopy is lit too much by the sky** (canopy and ridge ground 1.5 to 1.6 times the
  reference's radiance, at equal albedo at canopy). Split at canopy: our ground's indirect over albedo 0.43, its
  direct 1.2; the reference's ground takes `skyUp x ao` with `ao` from 30 m rays per ground pixel (`main.rgen`,
  "the canopy overhead blocks most of the sky"), about 0.13 at that sun visibility. With GI off (bench) nothing
  occludes our sky light at that scale (GTAO is screen-space and short). GI on (its rays pass the per-cell canopy
  volumes): canopy 44.7 -> 45.0, ridge 42.2 -> 43.9 no-sky, +1 to 2 ms: rejected again. The fix is a ground sky
  occlusion from the canopy cells without GI (the web reference "uses the canopy only for the ground's sky light"):
  the foliage plugin publishing an indirect-occlusion term (`helio_frame_api::lighting` `indirect_occlusion`, which
  the deferred pass already multiplies) from its cell summary (`foliage_component::canopy`). Not built in this pass;
  it is the next item (estimate 1 to 3 levels at canopy and ridge, nothing elsewhere; one full-screen pass over
  ground pixels reading a small cell texture, well under 0.1 ms).
* **Plants' light over albedo** is 0.6 to 0.8 of the reference's at ridge and far, with albedo 1.3 to 1.5 times
  (the stand-in species, aspen/alder for pine/spruce/birch): radiance 0.9. Not separable while the species are
  stand-ins (Clade gap): left.
* **Far ground albedo** reads 1.7 to 3.6 times the reference's at ridge, aerial, high and far, but its light over
  albedo comes out above the reference's own physical bound (a sunlit flat surface in the reference gets at most
  `(4.6 x 0.93 / pi x sin 38 + 0.2) x 2.2` = 2.3 times its albedo; measured 3.2 at aerial, 3.9 at high, 5.0 at the
  floor): the reference's debug-3 albedo is not what its terrain is shaded with (its ground material mixes layers,
  dryness and water after the debug write, not traced further). Radiance is what matters there: 1.0 to 1.2. Not
  acted on.
* Sun visibility (our traced term, view 72, against debug 5) has no large gap on plants or ground (the encodings
  differ; within the uncertainty of reading view 72 as sRGB or linear).

### Ledger rows changed by this pass

* Row 9 (sky visibility): built, as a factor folded into the baked occlusion (no map, no format version, no run-time
  read; see item 2). Status: applied.
* Row 16 (hand-over distance): measured, no longer "unverified": at the bench's internal 720 px and 60 degrees the
  pixel rule switches a 16 m tree at ~16 m and grass at ~8 m against the reference's 50 m and 20 m; the reference's
  distances (`switch_pixels` 200) gain 1.3 levels at the floor for +7 ms. KEEP, justified by that measurement.
* New row 40 (floor grass): the reference's floor is its `Wild_Grass` patches (no lawn layer; `reference.json` has no
  `--lawn`). Our patch rebuilt with the reference's recipe (data), its material's gloss and transmission set to the
  reference's values (transmission capped at 1 by the engine's energy bound, the reference's is about 2.4: KEEP,
  physical), near leaves alpha-tested at a fixed threshold in the bench (the reference's test; plugin default
  hashed, which keeps coverage and is the better default for a generic engine). The lawn layer is not built: it
  would add a look the reference's pictures do not have.
* Row 32 (ambient): the canopy's sky occlusion on the forest floor is the measured gap (above); GI on does not close
  it on this map; open.

### Scoreboard (end of pass: v7 and the v9c re-captures; diff / no-sky / no-sky 8x8 / GPU ms)

| Station | u7 (third pass) | v7 (this pass) | GPU ms v7 (0.9 MP) |
|---|---|---|---|
| floor | 66.5 / 64.4 / 44.2 / 4.2 | 65.3 / 63.1 / 41.3 | 4.4 |
| canopy | 40.4 / 45.5 / 35.7 / 4.9 | 39.7 / 44.5 / 35.1 | 4.7 |
| ridge | 42.5 / 44.6 / 31.0 / 4.2 | 41.0 / 42.6 / 28.8 (v9c 42.2 / 28.2) | 3.9 |
| aerial | 26.8 / 28.7 / 16.0 / 4.1 | 27.0 / 29.0 / 16.4 | 4.0 |
| high | 24.1 / 24.1 / 15.7 / 2.2 | 23.4 / 23.4 / 15.1 | 2.1 |
| far | 36.4 / 33.9 / 21.3 / 3.5 | 35.6 / 32.7 / 20.6 (v9c 33.7 / 21.2) | 3.5 |

Repeat captures of one state differ by up to 1 level (ridge 42.6 and 42.2, far 32.7 and 33.7): changes under a level
are noise. Sum of the six no-sky numbers 241.2 -> 235.3; 8x8 163.9 -> 157.3. GPU: no station above the third pass's
by more than 0.2 ms at 0.9 MP; by the second pass's straight line, 2560 x 1440 `balanced` stays about 7.5 to 8.0 ms at
the worst station (canopy), within the 8.3 ms target (estimate; no real 2560 x 1440 frame was measured).

### Settings and data changed (bench project unless named)

* Engine (meshes plugin): new setting `impostors.bake_visibility_rays`, default 12 (quality-first, the reference's;
  0 turns it off). Bench: default.
* Bench `foliage.toml`: `near_leaf_alpha = "test"` (plugin default stays `hashed`).
* Bench level `forest_ref_layout.level`: ground cover file `scene/forest_ref_layout_ground_cover_ref2.foliage`.
* New bench assets: `assets/fab/grass/wild_ref/` (the reference-recipe patch, gltf + imported mesh),
  `assets/fab/calib/wild_ref.material` (gain 0.40, roughness 0.35, transmission 1),
  `scene/forest_ref_layout_ground_cover_ref.foliage` and `_ref2.foliage`.
* Bench tools: `bench\tools\ref_layout\grass_patch.js` (new), `retype.rs` (`mesh:` and `rh:` rules).

### What is left, and whether a real improvement remains

Yes, one engine item with a measured cause: the canopy's sky occlusion on the forest floor (canopy and ridge ground
1.5 to 1.6 times too bright; estimated 1 to 3 levels there). After it, what remains is the stand-in species
(assets), the reference's painted sky (measured out) and the floor's back-lit grass brightness, whose reference
values exceed the reference's own lighting formula and are not settled.

## Fifth parity pass (2026-12-10, afternoon)

Same map, stations, capture size and GPU method as the fourth pass. Captures: `bench\results\parity\w*`.

### 1. The canopy's sky occlusion on the forest floor (built)

Line by line against the references (read: native `shaders/main.rgen:613-630, 709-721, 811`; web
`harness/src/techniques/forest/light.wgsl:121-175`, `t5_canopy_shade.wgsl:265-300`, `canopy_go.wgsl:28-45`,
`tz_forest.rs:85, 382-416, 467`):

| Step | Native | Web | Ours |
|---|---|---|---|
| Who is occluded | terrain, lawn and litter hits (30 m rays); other mesh hits 4 m rays (`params.w` 4); impostor hits none (baked) | the ground pass only (`kind == 0`) | every G-buffer surface except a crown (`SURFACE_FLAG_BROAD_TRANSMISSION`: an impostor texel, its occlusion baked) and a remapped (portal) one |
| Range | ground within 600 m of the eye; past it none | inside the forest, any distance | the cover grid (`canopy_cover_radius`, 4 km about the eye) |
| What hides the sky | every instance the ray meets (`0xFF`), cut-outs alpha-tested | the stand map's crown cover index `a_top`, side index `a_side` (per tree, measured from the atlases' covered area) | the cover grid's crowns: the stored cells' discs `count x pi r^2 / edge^2` (r the layer's mean type radius), uncapped, summed per 31 m grid cell |
| Formula | `ao = 1 - mean(hit)` over cosine-weighted rays (1 a frame, accumulated) | `sky = 1/4 sum gap(crossings(tan z_i))`, `u_i = (i + 0.5)/4 = sin^2 z_i`, `crossings = sqrt(a_top^2 + a_side^2 tan^2 z)`, `gap = exp(-x)` (law 0, `opt0.z` 0) | the web's, the same four bands and law, with `a_side = a_top` (crossings `a / cos z`, a layer of crowns) and `a` the crowns above the point: the cell's times its depth in the canopy (all under the bottom, none at the top), bilinear between four cells |
| Applied to | `alb x amb x ao` (sky light only) | `alb x mix(ground, sky_up, n.y) x ao` | the frame's indirect occlusion: multiplies the sky's diffuse and specular (`ao_combined`, `indirect_specular_occlusion`) |
| Cost | 1 ray a pixel a frame (30 m) | a few ALU (map read, 4 exp) | a full-screen draw: depth, normal, extra, surface loads, 4 cell reads, 4 exp |

Deviations, each justified: (1) `a_side = a_top`: our cells have no side index (the type table holds a bounding
radius and height, not the crown's side area); for the bench's broad crowns the web's measured ratio is near one, and
the side index only matters toward the horizon, where the cosine weight is small. (2) The crown area is the bounding
disc, not the measured covered area: an upper bound (darker), cheap and from data the engine has; the measured gap
was the floor being too bright, never too dark. (3) Not only the ground: a trunk, a shrub or a near leaf under the
crowns is under them too; the depth in the canopy makes the crowns' own tops unoccluded (the native gives those 4 m
rays, which inside a crown also block much of the sky). Crowns are left out as both references leave impostors out.
(4) Any distance within the grid, as the web; the native's 600 m is a ray budget, not a look. (5) Off where an
indirect diffuse exists (GI traces the canopy volumes itself): no double darkening.

Progress log (filled in as the pass goes):

* Built: the cover grid's cells carry the crowns (crown cover index, uncapped) beside the cover; a full-screen
  pass in the meshes plugin's rays feature (`helio_pass_mesh_rays::canopy_sky`) multiplies the canopy's sky
  visibility into the frame's indirect occlusion after the screen-space term. Setting
  `ray_tracing.canopy_sky_occlusion` (default 1, 0 off). Measurements follow.
* w0_old (the fourth pass's editor, before the rebuild; no-sky / 8x8): floor 62.2 / 39.9, canopy 44.9 / 34.7, ridge
  43.9 / 29.6, aerial 28.5 / 15.3, high 24.1 / 15.5, far 33.8 / 20.9.
* w1, every receiver but crowns, interleaved A/B in one editor (`canopy_sky_occlusion` 0 / 1; no-sky / 8x8, then
  the ground's radiance ratio ours / reference): floor 62.2 / 39.9 -> 62.3 / 40.9 (ground 0.72 -> 0.67, near
  meshes 0.66 -> 0.58); canopy 45.0 / 34.7 -> 45.9 / 34.9 (ground 1.94 -> 1.81, plants 0.84 -> 0.81); ridge
  43.9 / 29.6 -> 43.5 / 28.5 (ground 1.63 -> 1.54); aerial 28.5 / 15.3 -> 29.0 / 15.7; high 24.1 / 15.4 -> 24.3 /
  15.6; far 33.8 / 20.9 -> 34.1 / 21.1. Combined AO (view 12) over the canopy view's ground: 0.78 -> 0.28 (linear
  mean), so the term is as strong as designed; the ground moves only 7 % because the excess there is mostly the
  sun's (direct 1.2 of the 1.6 light over albedo, the fourth pass's split), not the sky's. Near leaves and grass
  (two-sided, under the crowns by height) went darker where ours was already darker than the reference (floor
  meshes 0.66). Next: w2 leaves out thin two-sided surfaces (the native gives those only 4 m rays).
* w2, thin two-sided surfaces (leaves, blades, crowns) left out, same A/B: floor 62.2 / 39.9 -> 62.0 / 39.5 (ground
  0.72 -> 0.69, near meshes 0.66 -> 0.64); canopy 45.0 / 34.7 -> 45.9 / 34.9 (ground 1.94 -> 1.81); ridge 43.9 /
  29.6 -> 43.5 / 28.4 (ground 1.63 -> 1.54); aerial 28.5 / 15.3 -> 29.0 / 15.7 (ground 1.07 -> 1.03); high 24.1 /
  15.5 -> 24.3 / 15.6 (1.11 -> 1.10); far 33.8 / 20.9 -> 34.2 / 21.2 (0.97 -> 0.93). Sums of the six: no-sky
  237.4 -> 238.9, 8x8 155.8 -> 155.2: within the one-level noise per station. Kept as built (w2).
* GPU: `CanopySkyPass` 0.01 ms at the canopy station (0.9 MP), 0.04 ms on the first frames after load; pass sums
  interleaved 0 / 1 / 0 / 1: 5.03 / 4.99 / 5.35 / 5.00 ms (noise). About 0.02 ms at 2560 x 1440.

**Outcome.** The term is as strong as designed (combined AO over the canopy view's ground 0.78 -> 0.28) and moves
the forest floor's brightness toward the reference at canopy (1.94 -> 1.81 times the reference's), ridge (1.63 ->
1.54), aerial and high, for 0.01 to 0.02 ms. It does not close the gap, and the estimate of 1 to 3 levels was wrong:
the fourth pass's split puts 1.2 of the floor's 1.6 light over albedo in the direct (sun) term, so even a black sky
would leave the canopy floor about 1.4 times the reference's. The picture difference is neutral within noise. Kept
on (default 1): both references darken the floor's sky light under the canopy and ours now does, physically and
nearly free; what remains on the floor is the sun's term (below).

Settings: `ray_tracing.canopy_sky_occlusion` (engine default 1, quality-first; 0 off; up to 2). Bench: default. The
level uses `scene/forest_ref_layout_ground_cover_ref2.foliage` (unchanged from the fourth pass's v6 onward).

Limits (not built, with the reason): the cover grid lives in the ray-traced scene, so without hardware ray tracing
(or with `canopy_cover_radius` 0) there is no grid and no canopy sky occlusion; moving the grid out of the ray
scene into the meshes' frame publication is the follow-up that lifts it (a payload outside `SceneRays`). Slopes: a
cell's canopy bottom and top are world heights over a 31 m grid cell, so ground on the high side of a sloping cell
reads as inside the canopy and is occluded less (`deep < 1`); a per-cell ground height would fix it. Surfaces drawn
through a portal are left unoccluded.

### 2. Is any other real improvement left? (measured)

No single cheap item with a clear cause remains. What is left, by size: (1) the canopy and ridge floor's direct
(sun) term, 1.2 times the albedo against the reference's whole 1.0; the fourth pass found no large gap in sun
visibility between the two (view 72 against debug 5, encodings differ), so its cause is not settled; (2) the
stand-in species (Clade gap: plants' light over albedo 0.6 to 0.8 of the reference's with 1.3 to 1.5 times the
albedo); (3) the reference's painted sky (measured out); (4) the floor's back-lit grass brightness, above the
reference's own lighting formula. None is a cheap engine change with a known cause.

### Ledger rows changed by this pass

* Row 32 (ambient): the canopy's sky occlusion on the floor is built without GI (`helio_pass_mesh_rays::canopy_sky`,
  the web reference's gap model on our cover grid; deviations in the table above). Status: applied; the floor's
  remaining excess is the direct term (open, cause not settled).

### Scoreboard (end of pass, w2 with the occlusion on; diff / no-sky / no-sky 8x8 / GPU ms at 0.9 MP)

| Station | v7 (fourth pass) | w2 (this pass) | GPU ms |
|---|---|---|---|
| floor | 65.3 / 63.1 / 41.3 / 4.4 | 64.7 / 62.0 / 39.5 | 4.5 |
| canopy | 39.7 / 44.5 / 35.1 / 4.7 | 40.7 / 45.9 / 34.9 | 4.9 |
| ridge | 41.0 / 42.6 / 28.8 / 3.9 | 41.7 / 43.5 / 28.4 | 4.3 |
| aerial | 27.0 / 29.0 / 16.4 / 4.0 | 27.0 / 29.0 / 15.7 | 4.3 |
| high | 23.4 / 23.4 / 15.1 / 2.1 | 24.3 / 24.3 / 15.6 | 2.1 |
| far | 35.6 / 32.7 / 20.6 / 3.5 | 36.6 / 34.2 / 21.2 | 3.7 |

The w2 row's own "off" captures (same editor, same minutes) are the fair comparison above (item 1); against v7, which
was another editor run, the rows differ by about a level either way (repeat-capture noise, and the w0_old captures of
the v7 editor this morning read floor 62.2, canopy 44.9, ridge 43.9, far 33.8 no-sky). GPU at 0.9 MP is within
0.4 ms of v7 at every station (the pass is 0.01 ms; the rest is run-to-run), so 2560 x 1440 `balanced` stays the
second pass's estimate of 7.5 to 8.0 ms at the worst station, within 8.3 (estimate; no real 2560 x 1440 frame was
measured). Pictures: `bench\results\parity\w0_old` (before), `w1\v0|v1` and `w2\v0|v1` (A/B, ours | reference | diff
in each `*_side.png`), `w1_dbg` (view 12 with the term on and off).

## Water and distance pass (2026-12-10, late morning)

Two gaps against the references at the aerial, high, far and ridge stations: the reference's rivers and lakes
(clearly visible from the air) were missing in ours, and our distant mountains were softer, flatter and hazier.
Same map, stations, capture size and GPU method as the passes above (1861 x 1074, TSR `balanced`, internal 1247 x
720; GPU ms = pass sums of `show_performance` over 5 s, twice). Captures: `bench\results\parity\x*` (x0 the start).

### What the reference draws (read, not guessed)

* **Water** (native `shaders/tri.rchit` 416-436, `main.rgen` 632-702 and 854-1121, `src/world.rs` 1261-1335): no water
  object. The terrain mesh carries the water in its uv channel per vertex: `u` the water's depth over the bed (m),
  `v` bank nearness (`terrain.bin` has both layers: f32 depth, u8 nearness). Where the interpolated depth exceeds
  1 cm the hit is the bed (albedo x 0.55); the ray generation puts the surface `depth` above it and shades
  water there: refraction of the lit bed with Beer-Lambert absorption `SIGMA (0.42, 0.10, 0.075)` per metre over the
  view path, in-scatter `body (0.012, 0.035, 0.032) x (E L.y 0.5 (0.35 + 0.65 sh) + skyUp 2)`, three octaves of
  flowing value-noise ripples (0.022/0.009/0.004 m), shallow foam where depth < 0.14 m, a ray-traced reflection by
  Schlick Fresnel (F0 0.02) and a sun glint `pow(N.H, 900) x 120`. The web harness's terrain does the same in
  raster (`env.wgsl` `vs_terrain`: the vertex is lifted by the depth; dark water plus sky mirrored by Fresnel).
  `terrain.bin` within the bench's +-11.9 km: 26 893 wet nodes, depth 0.49 m mean (1.2 max), surface from 86 to
  409 m: a river falling 300 m along its course, not a lake at one level. In the whole 60 km: 38 512 wet nodes.
* **Why ours showed none**: the layout pass wrote only the bed heights into `terrain_ref.mesh` (`ref_layout.rs
  terrain`, "depth layers in `terrain.bin` not used"); the old v2 level's `river_0.mesh` was a textured mesh of the
  previous map, not the reference's. Nothing in the level was water. Our water plugin had no way to draw a surface
  that falls along a river: a volume's surface is one flat rest height (an ocean grid or a box), at most 8 volumes.
* **Mountains** (native `world.rs` 1261-1290, `tri.rchit` 110-324, `main.rgen` 199-202 and 1179-1184): the terrain
  is the same graded grid to **+-60 km** (3 m cells within 2 km, growing to 200 m); ours stopped at +-11.9 km, so
  at aerial, ridge, high and far the skyline was the cut edge of our mesh (the reference's highest peaks, 1.2 to
  2.0 km, are 14 to 40 km out). Its ground material changes with true altitude and slope: rock cliff (triplanar,
  macro sample and strata) where too steep for soil (0.3, alpine 0.2) or above 1600-1800 m, scree in the alpine
  zone (1250-1450 m), snow above 1650-1780 m, plus fbm relief normals of 2-20 m; ours was the calibrated lawn on
  everything. Its haze is one uniform extinction `(5.8, 13.5, 33.1) x 1e-6 + 2e-6` per metre (Rayleigh at sea level
  plus 0.002 per km of aerosol) toward a constant colour; it traces the sun to 10 km over everything, terrain
  included.

## All-foliage lighting audit (2026-12-10, midday)

The trees look right; the ground cover (grass patches, painted grass, flowers, shrubs) did not. This audit reads, kind by
kind and tier by tier, which of the trees' lighting techniques each drawer gives its pixels, from the code, and
closes the gaps that apply. Captures: `bench\results\parity\y*`.

### Tiers and who draws them

* **Stored near geometry** (trees, shrubs, grass patches, flowers, rocks inside the switch): the meshes' classic
  G-buffer program (`meshes/feature/gbuffer/shaders/gbuffer.wgsl`), rows written by `foliage/feature/place/shaders/
  stored_near.wgsl`; the surface is the material's (`materials/api/templates/foliage.wgsl` for a leaf, the default
  template with `GRAPH_TRANSMISSION_BODY` for a graph with a `transmission` property).
* **Stored impostor** (every stored type past the switch): `meshes/feature/impostor/shaders/impostor_gbuffer.wgsl`,
  rows from `stored_expand.wgsl`.
* **Stored far point** (under `far_point_pixels`): `foliage/feature/place/shaders/stored_points.wgsl` (pack) and
  `foliage/feature/gbuffer/shaders/points_resolve.wgsl` (G-buffer).
* **Painted foliage** (`FoliageComponent` blades, flowers as tip colour, blocky shapes):
  `foliage/feature/gbuffer/shaders/foliage_gbuffer.wgsl`, tagged `GBUFFER_TAG_OWN_OCCLUSION`.
* **Hard surfaces** (barns, buildings, rocks without leaves, terrain): the classic program with an opaque material.

There is no per-kind branch anywhere in the lighting: a kind gets a technique by what its drawer writes into the
frame's surface (`SURFACE_FLAG_*`, `subsurface_color`, `ao`, normal), and `deferred_lighting.wgsl` lights every pixel
the same way. So a shrub, a flower and a grass patch are the same row of this table: they differ only in their
material data.

### The table (before this pass; file:line as read)

| Technique | Near geometry (any stored kind) | Impostor (any stored kind) | Far point | Painted blades / flowers | Hard surfaces |
|---|---|---|---|---|---|
| (a) two-sided transmission (`SURFACE_FLAG_TWO_SIDED`, back light by the leaf's cosine) | yes, from the material: `foliage.wgsl:14`, graph `template.rs:295`; share capped at 1 x albedo | yes, `impostor_gbuffer.wgsl:176` (baked share, atlas alpha, capped at 1) | yes, `points_resolve.wgsl:61` (capped at 1) | **no**: `foliage_gbuffer.wgsl:1128` writes a plain opaque surface; a back-lit blade got no light at all | n.a. (opaque) |
| (a) broad crown lobe (`SURFACE_FLAG_BROAD_TRANSMISSION`, `leaf_transmission_lobe`) | n.a. (a real leaf: its own cosine, as the reference's mesh leaves `max(-ndl, 0)`) | yes, `impostor_gbuffer.wgsl:179` | yes, `points_resolve.wgsl:62` | n.a. (real blades) | n.a. |
| (b) crown sheen (Fresnel only, roughness < 0.5) | n.a. (real leaves: GGX on their own normal, as the reference's mesh leaves) | yes, `surface_as_crown` | yes | n.a. | n.a. |
| (b) mean / shortened crown normal | n.a. | yes when `drawn_normals` 0, `impostor_gbuffer.wgsl:183` | yes, `points_resolve.wgsl:64` | n.a. | n.a. |
| (c) baked occlusion + sky-visibility bake (`impostors.bake_visibility_rays`) | n.a. (screen-space AO, `GBUFFER_TAG_PLAIN`) | yes, `hit.occlusion` | yes, `look.y` | own height AO `foliage_gbuffer.wgsl:1113` (no SSAO by tag) | screen-space AO |
| (c) canopy sky occlusion (`ray_tracing.canopy_sky_occlusion`) | trunks, bark, rocks yes; thin two-sided leaves and blades skipped (`canopy_sky.wgsl:93`) | skipped (broad) | skipped (broad) | yes (opaque surface) -> now skipped once blades transmit | yes |
| (d) traced sun shadow, receiver | yes (screen-space traced visibility, every pixel) | yes | yes | yes | yes |
| (d) traced sun shadow, caster | every stored layer with a resident atlas, grass patches included (`stored_traced.wgsl:180-236`) | same | same | no (`casts_shadow` default off; painted blades have no atlas) | meshes with impostors: impostor tracer; others: shadow maps / ray-traced sun |
| (e) per-plant tint seed (`impostor_tree_tint`, brightness 0.64-1.26) | **no**: `stored_near.wgsl` wrote no seed, so near plants were the species' mean shade while their impostor and far point were tinted: a colour pop at the switch and identical near grass patches | yes, `material_id` held the seed (`stored_expand.wgsl:245`) | yes, `stored_points.wgsl:332` | per-blade tint `foliage_gbuffer.wgsl:1094` (own scheme) | n.a. |
| (e) species calibration (albedo gains) | bench material data (`assets/fab/calib/*.material`) | baked from the same materials | same | type colour | n.a. |
| (e) hashed vs test alpha | `foliage.near_leaf_alpha` (bench `test`) | n.a. (march threshold) | n.a. | n.a. (no cut-out) | n.a. |

### The grass's brightness, line by line in the references (the open item of the fourth pass)

The fourth pass found the reference's back-lit grass at 4.9 / 5.5 / 7.1 times its albedo (R/G/B), above what its
direct Lambert term allows (2.3), and did not settle why. It is the transmission:

* The reference's `Wild_Grass` patches are mesh leaves (`MAT_LEAF`, textured branch of `tri.rchit:591-604`):
  `trans = albedo x transTint.rgb x (mask x transTint.w)`, with `transTint = 2 x TRANS_GAIN x translucency_tint`
  (`renderer.rs:1065-1071`, `TRANS_GAIN = 8`, a neutral tint 0.5) and the mask normalised to a mean of 0.33: a
  mean `trans` of 2.64 times the albedo.
* `main.rgen:580-582` lights it as `trans x 2 / pi x E x max(-ndl, 0) x sh` (a mesh leaf), the normal turned toward
  the eye first (`main.rgen:452-461`, `tri.rchit:615`). So a back-lit blade gives `5.3 x albedo / pi x E x cos`:
  five times a front-lit Lambert surface of the same colour.
* Its impostor texels take `trans = albedo x 0.33 x transTint` (`impostor.rchit:79`, 2.64 times) on the broad lobe
  `0.25 (1 - ndl) x 2 / pi`, which is our `surface_as_crown` lobe exactly.
* Ours: `subsurface_color / pi x cos` with `subsurface_color = albedo x transmission`, and `transmission` was capped
  at 1 (`material_transmission`, `graph::transmission`, `MaterialRow::foliage`: "a thin surface lets through at most
  its own colour"). The bench grass had the cap (1), its leaves 0.4. So back-lit grass got at most a fifth of the
  reference's light through, which is the measured gap.

The cap was not physics: a thin leaf's energy bound is reflectance plus transmittance at most one, by colour, not
transmittance at most reflectance. The reference's leaf colours are normalised dark (mean luminance 0.09), so its
light through is several times its colour and still inside the bound (0.09 + 0.48).

### Changes

1. **Transmission up to the energy bound** (materials and the frame's surface). `helio_mats::TRANSMISSION_MAX` = 8
   (the reference's `TRANS_GAIN`; WGSL `MATERIAL_TRANSMISSION_MAX`), read by `material_transmission`, the graph
   property and `MaterialRow::foliage`. The bound is the frame's: `surface_transmission_bound` (helio-frame-api
   `gbuffer_surface.wgsl`) clamps what a surface lets through to `1 - albedo` by colour, in `surface_with_transmission`
   (every drawer: foliage template, impostor, far point, VG shade, voxel, painted blades) and in the graph body.
   Existing materials (share at most 1) are unchanged unless their colour is above 0.5.
2. **Impostor atlases carry it**: the surface map's alpha is the transmission over
   `helio_impostor_format::TRANSMISSION_SCALE` (8; WGSL `IMPOSTOR_TRANSMISSION_SCALE` in `mesh_impostor_mean`), the
   atlas `FORMAT_VERSION` 3 -> 4 (every atlas bakes once again), the mean rows hold the decoded value, the far
   points pack it over the same scale.
3. **Near geometry takes the plant's tint seed**: `INSTANCE_FLAG_TINT_SEED` now means `GpuInstanceData::mesh_id`
   holds the seed (a stored plant has no mesh-instance entity; `mesh_id` is otherwise read only with
   `INSTANCE_FLAG_SKINNED`), on impostor rows and near rows alike; the classic program applies
   `impostor_tree_tint` (`mesh_tinted`, light through tinted by the same ratio). One tint path for every tier.
4. **Painted blades transmit**: `foliage.blade_transmission` (default 1: a real blade passes about what it reflects;
   0 opaque), written through `surface_with_transmission`; blocky shapes stay solid. Blades are then thin two-sided
   surfaces for the canopy sky occlusion too (skipped like the stored grass, as the reference gives blades only short
   rays).

Hard surfaces: nothing added. They share the contract: the sun split (direct by `bsdf_eval`, the sky by
`surface_ambient`), the traced sun visibility as receivers (the stored plants' atlases marched to the sun, the
canopy cover past `sun_far_cover_from`), shadow maps or the ray-traced sun as casters, and the canopy sky occlusion
(a barn under crowns is darkened by their depth, a roof above them is not). No double shadow: the traced
visibility replaces the sun's maps where it holds (`deferred_lighting.wgsl:887-910`).

### Measurements

Same map and stations; captures 1920 x 1080, fov 60, diff against the reference's stored renders with its debug-1
mask (diff / no-sky / no-sky 8x8). The level changed between y0 and the rest (the water agent's 60 km terrain,
river and haze C), so each comparison below is within one editor and minutes, interleaved.

* **y0** (the morning build, before this pass, `forest_ref_layout` before the water changes): floor 64.7 / 62.0 /
  39.5, canopy 40.7 / 45.9 / 34.9; GPU 4.6-5.0 and 5.4-5.9 ms. Light over albedo by class at the floor
  (`lightfactor.ps1`): near meshes (the grass) radiance 0.43 of the reference's (1.68 against 4.61 times the
  albedo), the ground 0.46, the far impostors 1.56.
* **y3, grass transmission** (this pass's build; the ground cover component's file swapped live between copies of
  the ground cover whose grass material differs only in `transmission`: `calib/wild_ref*.material`;
  `scene/forest_ref_layout_ground_cover_k264.foliage`, `_k53.foliage`), order k1, 2.64, 5.3, k1, 2.64:

  | | k 1 | k 2.64 | k 5.3 | k 1 (again) | k 2.64 (again) |
  |---|---|---|---|---|---|
  | floor no-sky / 8x8 | 61.75 / 39.13 | 61.30 / - | 62.30 / - | 61.77 / - | 61.26 / - |
  | floor luminance ours / ref | 0.850 | 0.886 | 0.923 | 0.850 | 0.885 |
  | canopy no-sky | 46.17 | 47.38 | 49.42 | 46.20 | 47.36 |
  | GPU floor / canopy (ms) | 12.8 / 9.6 | | 12.8-13.9 / 9.5 | | |

  The reference's 2.64 brings the floor's brightness half way to the reference's and its no-sky down half a level;
  at canopy (grass mostly impostors in the crowns' shadow) it adds 1.2 levels. Net over the two stations it is
  worse, so the bench keeps 1 (the material files are left as they were). The engine's change stays: it lifts a
  cap that was not physics, and changes nothing for existing data. What still separates the floor's grass from the
  reference's is its hue (ours 154 / 152 / 68 against 157 / 164 / 82 on the near grass, R / G / B, k 2.64): the
  grass albedo is yellower; the per-plant tint (the reference's `treeTint`, now also on near plants) lowers blue a
  further 10 % (y0 68.6 -> 61.0 at k 1). Not lighting; recorded for the species calibration.
* **Cost of the floor (not from this pass)**: the bench's `impostors.toml` was rewritten at 11:41 with
  `switch_pixels = 320`; at the floor 83 grass patches (449k triangles each) draw as near geometry,
  `GBufferClassicSources` 5.75 ms against 0.34 ms in y0. Every row above carries it equally.

### Grass shadows near the ground (the user's report)

A clump that stands up casts a traced shadow, blobby and a little off its base; low or sparse blades cast
none. Causes, read: (1) under the traced sun the lighting took the traced visibility alone (`deferred_lighting.wgsl`,
`sun_is_traced`), so the screen-space contact march (`many_lights.contact_shadow_distance`, 0.5 m), which the
shadow-map path applies, never ran; (2) the traced march starts 5 cm plus a quarter pixel off the receiver and
skips one texel of the atlas (`traced_core.wgsl` `traced_local`), and a patch's atlas holds its blades as partial
coverage, so the blades within a blade's height of the ground are below its scale; (3) the bench's sun has
`cast_contact_shadows` false (the light component's default), which turns the contact march off for that light
everywhere.

Fix: under the traced sun the contact march's visibility is taken with the traced one (`min`, the nearer occluder,
never both), on receivers that are not thin two-sided surfaces. Measured (y5, the sun's `cast_contact_shadows`
toggled live, interleaved twice; the first build applied it to every receiver): every clump grounded with a crisp
shadow at its base, but the blades shaded each other through the depth buffer (it has no thickness), floor no-sky
61.75 -> 64.26 and the grass olive; `DeferredLight` +0.3 ms. Hence the two-sided skip (blades and leaves keep
the traced term; the ground, bark, rocks and buildings take the contact march). Verification of that build:
below.

### Near plants follow the ground (built; a deliberate deviation from the reference)

A stored plant stands on one plane through its root (the record's position, tilt and turn); the reference's grass
patch is a flat 3 m disc tilted to the slope, rooted 3 cm under the surface (the water agent measured ours: every
patch exactly 3.0 cm under, as the reference's), so on uneven ground the disc's edge floats or sinks by a few
centimetres. Ours now goes further than the reference (ledger: new row, DEVIATE, quality):

* `stored_near_ground.wgsl` (foliage place; setting `foliage.near_ground_conform`, default on): after the near
  drawer writes its rows, one workgroup a section draw traces nine short rays a row down through a 3 x 3 grid across
  the row's bounding radius about its root, against the traced scene's ground (`mesh_ground_hit` of the new meshes
  api snippet `mesh_ray_ground`: the rows flagged `foliage_ground`, the one ground test the meshes' answer to
  placement, `mesh_ground.wgsl`, now uses too), and writes the heights relative to the grid's centre (the root keeps
  its authored depth), clamped to 0.5 m, into the row's `prev_model` with `INSTANCE_FLAG_GROUND_CONFORM` (1 << 18;
  a placed plant never moves, so its previous transform is its transform: `instance_prev_model`).
* The classic vertex stage (`gbuffer.wgsl`) lifts each vertex by the bilinear height under it
  (`mesh_ground_conform` of `mesh_draw_rows`), fading out from the root to the plant's height or a metre, so roots
  follow the ground and tips stay where they were.
* Cost: nine rays a near row (83 grass patches at the floor: about 750 short rays a frame), a few ALU a vertex of a
  flagged row. Needs ray queries and a mesh flagged `foliage_ground`; without them the plane, as before.
* Not followed: the impostor and the far point (a texel is larger than the error), the traced shadow (the atlas is
  marched unconformed), virtual-geometry plants (no rows of this drawer).

### Verification (y6: the build with both, one editor, `switch_pixels` 640 the documented bench value, interleaved twice)

| Floor station | no-sky (a / b) | luminance ours / ref | GPU pass sum ms (a / b) |
|---|---|---|---|
| base (sun contact off, conform off) | 61.99 / 62.02 | 0.849 | 3.0-3.4 / 3.0-3.1 |
| contact on (blades skipped) | 63.61 / 63.60 | 0.835 | 3.1 / 3.1-3.6 |
| contact on + ground conform | 63.55 / 63.64 | 0.835 | 3.1 / 3.2-3.5 |
| at 320 (the bench file now): base / both | 61.75 / 63.36 | 0.850 / 0.836 | 3.7-3.9 / 3.6 |

* The contact march grounds every clump with a crisp shadow at its base and on the ground between the blades (close
  views `y6_*\close_down.png`, `close_low.png`); with the blade skip the blades keep their brightness, but the ground
  in a patch now takes its blades' shadows and the patch reads darker: the floor's diff gets 1.6 levels worse
  (the reference's floor is brighter than ours already). Cost within noise (<= 0.1 ms at 0.9 MP). So the engine
  change stays (it only acts for a light that casts contact shadows), and the bench's sun keeps
  `cast_contact_shadows` false; a level that wants grounded grass turns it on for its sun (the user's call: it looks
  more grounded and measures further from this reference).
* Ground conform: no measurable change of the floor's picture or cost (the bench's ground is smooth under 3 m
  patches: the root plane is within a few centimetres everywhere). Kept on (default), cost below noise.
* `GBufferClassicSources` at the floor: 0.17-0.53 ms at 640 and 0.61 ms at 320 in this run (146 fps, continuous
  rendering); the earlier 5.75 ms at 320 (83 near plants, 74 fps) was not reproduced in this editor and is left
  unexplained (another editor state; the Clade writer had changed and restored settings in that session).

### The floor's hue and brightness (read and simulated, no engine change)

* **The grass's colour is not the cause.** Per the reference's pack (`refsrc_pack/pack.json`, `Wild_Grass_Patch_A`)
  its grass leaf tint is neutral (0.5: `ueTint` 1), its albedo is the texture times the luminance gain 0.40
  (ours: the same), a per-leaf hue jitter of a few percent and the plant's `treeTint` (13-bit seed, which our bench
  layout carries as the record's variant: `ref_layout.rs:237`, the same rule as ours). The near grass's albedo over
  the floor's lower third: reference (debug 3, decoded) 0.085 / 0.087 / 0.017, ours (view 4) 0.065 / 0.072 / 0.016:
  ours is not yellower in albedo (G/R 1.11 against 1.03); per class of the reference's mask ours is even brighter
  (0.107 against 0.091). The yellow is in the light.
* **The reference's light through a blade is green.** Its translucency tint for the grass is (0.362, 0.5, 0.325)
  (`impostor_trans` (1.91, 2.64, 1.72) times the albedo): red and blue through a blade 0.72 and 0.65 of green.
  Ours is neutral (a scalar share). Simulated offline (`fl\simtint.ps1`: our transmission is linear in its share, so
  `L(1) + (k tint - 1) T1`, with `T1` from the k 1 and k 5.3 captures, the tonemap inverted per channel; checked
  against the real k 2.64 capture within 0.4 to 0.7 levels): floor no-sky at k 2.64 neutral 61.74, tinted 61.42; at k
  5.3 neutral 63.80, tinted 62.78; canopy 46.69 against 46.26 at 2.64. A green tint is worth about 0.3 to 0.4 levels,
  under the one-level noise between captures: a coloured transmission (the glTF diffuse-transmission colour) would be
  the right material feature, but it is not what separates the floor. Not built (it needs a colour in the material
  row and the impostor atlas, which have no free channel).
* **What does separate it** is the open ground's radiance, 0.46 of the reference's at the floor (y0, `lightfactor`),
  while under the canopy ours is 1.8 times the reference's: the reference's terrain is shaded with layers its debug
  albedo does not show (fourth pass), so neither the sky irradiance nor the ground's albedo can be matched from its
  debug views. No engine cause found; the contact shadows' darker floor is measured against this.
* **The 5.75 ms at 320** is most likely the viewport's size: the switch is in pixels of the internal frame, so the
  near set grows with the viewport's height (the same 320 put 83 patches near in an editor that drew at 74 fps,
  against a few in the 146 fps one); that editor's tabs had been duplicated and its viewport docked differently.
  Not settled: the next run should log `foliage.stored.near` and the viewport size with every GPU reading.
  Measured since (y8, one editor at 140 fps): 320 lists 20 near plants (`GBufferClassicSources` 0.62 ms), 640 lists 7
  (0.17 ms); the 83 at 320 came from a larger internal frame, which supports the viewport-size reading.
* **Contact shadows where our ground is too bright** (y8, the sun's `cast_contact_shadows` off/on interleaved twice,
  `switch_pixels` 640): canopy no-sky 46.18 / 46.19 and 46.17 / 46.18 (8x8 35.07 -> 34.90 both rounds), ridge 43.50 /
  43.46 and 43.45 / 43.44: neutral there, 1.6 levels worse at the floor (y6). The bench sun stays off; turning it on
  is a look choice (grounded clumps), neutral to slightly worse against this reference.

### Scoreboard at the start (x0, the w2 state in the running editor)

| Station | diff / no-sky / no-sky 8x8 | GPU ms (0.9 MP, two readings) |
|---|---|---|
| floor | 64.7 / 62.1 / 39.5 | 4.97 / 4.96 |
| canopy | 40.6 / 45.9 / 34.9 | 5.92 / 5.70 |
| ridge | 41.7 / 43.5 / 28.5 | 4.85 / 5.54 |
| aerial | 27.0 / 29.1 / 15.7 | 4.23 / 5.22 |
| high | 24.3 / 24.3 / 15.6 | 2.20 / 2.97 |
| far | 36.6 / 34.2 / 21.1 | 3.97 / 3.96 |

### 1. Haze against ambient: what the third pass's Mie 0.02 does (measured)

The third pass raised the bench atmosphere's aerosol (`mie_scattering`) from 0.004 to 0.02 per km "to bring the
ambient up with the sky". Split by an A/B in one editor (x1, live component edits, restored after): A 0.02 / scale
height 1.2 km (current), B 0.004 / 1.2 (the Earth default), C 0.004 / 6 km (the same aerosol column as A, a fifth
of it near the ground), D 0.002 / 20 km (the reference's 0.002 per km, nearly uniform). Luminance ours / reference
and no-sky 8x8, then the mountain band alone (`cropstats.ps1`: mean luminance and local contrast, the mean over 8x8
blocks of the luminance's deviation, 8-bit levels):

| Station | A lum / 8x8 | B | C | D |
|---|---|---|---|---|
| floor | 0.863 / 39.5 | 0.849 / 39.1 | 0.851 / 39.4 | 0.829 / 40.0 |
| canopy | 0.905 / 34.9 | 0.882 / 35.6 | 0.886 / 35.1 | 0.865 / 34.6 |
| ridge | 0.997 / 28.4 | 0.965 / 28.0 | 0.963 / 27.6 | 0.936 / 27.1 |
| aerial | 1.008 / 15.7 | 0.938 / 18.8 | 0.934 / 19.0 | 0.894 / 22.1 |
| high | 1.035 / 15.6 | 0.994 / 17.0 | 0.990 / 17.2 | 0.950 / 19.9 |
| far | 0.908 / 21.1 | 0.860 / 24.1 | 0.869 / 24.4 | 0.845 / 26.8 |

| Mountain band (lum / contrast) | reference | A | B | C | D |
|---|---|---|---|---|---|
| aerial (rows 8-22%) | 187.6 / 7.58 | 195.3 / 7.14 | 183.8 / 9.89 | 183.6 / 9.48 | 176.6 / 10.23 |
| far (rows 30-48%) | 170.2 / 14.60 | 169.1 / 9.35 | 160.1 / 11.14 | 160.0 / 10.94 | 154.0 / 11.31 |
| ridge (rows 24-35%) | 199.0 / 8.52 | 194.0 / 5.75 | 189.1 / 7.04 | 187.8 / 6.91 | 182.7 / 7.25 |
| high (rows 0-25%) | 181.8 / 6.77 | 187.2 / 4.02 | 183.0 / 4.62 | 181.7 / 4.47 | 176.1 / 4.73 |

What it says: at the ground stations (floor, canopy), where the air between eye and surface is short, A against C
moves the luminance by 2 % (0.886 -> 0.905 at canopy): that is all the "ambient" Mie 0.02 adds. At the distant
stations it adds 7 to 8 % (aerial 0.934 -> 1.008): a veil of bright aerosol light over every surface 1 to 15 km
away. The whole-picture numbers prefer the veil (it covers our darker mid-distance plants: the stand-in species,
earlier passes' "light over albedo 0.6 to 0.8 of the reference's"), but on the mountains it is the softness the
user saw: the reference's band has 1.3 to 1.7 times our local contrast, and every lower-aerosol variant moves our
contrast toward it (far 9.35 -> 10.9 to 11.3, ridge 5.75 -> 6.9 to 7.3) while the band's brightness stays within
the reference's by 2 to 6 % (C at aerial 183.6 against 187.6, at high 181.7 against 181.8). C keeps A's aerosol
column (the sky overhead) and takes the low veil away. Contrast stays well under the reference's in every variant:
the haze is one cause, not the main one (sections 2 and 3). The choice is made after those, by an interleaved A/C
on the final state.

### 2. Terrain shadows at distance (measured: neutral, kept)

The native reference traces the sun to 10 km over the terrain; ours stops at `shadows.sun_ray_range` (2000 m) and
takes the cover stand-in past it. A/B in one editor (x2r, session setting, 2000 against 0 = every pixel to the
horizon): far, ridge, aerial and high no-sky 34.14 / 43.50 / 29.03 / 24.32 against 34.16 / 43.53 / 29.04 / 24.31
(8x8 within 0.03). The pictures differ by 8 levels at `far`, but only on the near hills (crowns a little darker
in their own traced shadows); the mountains are the same: at the reference's sun (38 degrees up) a slope facing
away is already dark by its cosine and little of this relief casts a shadow onto another. GPU: within the
run-to-run spread (far 3.67 -> 4.03, ridge 4.56 -> 4.31, aerial 4.68 -> 5.08 ms). The 2000 m default stays; the
softness is not the shadows.

### 3. Water: a volume's surface can be a mesh (engine, water plugin; built)

Design note. How others do rivers: a river is a spline-driven "water body" whose surface is a generated mesh
following the course (falling with the bed), shaded by the same water material as lakes and the sea; a terrain
can also carry a water layer (the native reference: depth per terrain vertex, the surface reconstructed in the
hit shader). One flat rest height per body cannot draw a river that falls 300 m. Ours had only that: an ocean
grid centred on the eye (the first volume) and boxes, at most 8 volumes.

Built (`plugins/vendor/water`):
* `helio-water-api::surface`: the `.watersurface` file (`b"PWSF"`, version 1: vertices `[x, y, z, depth]` in the
  owner's space, `u32` triangle indices; decode refuses a damaged file) and the two pool names with their
  `::handles` tables. No dependencies (the api stays a contract).
* `WaterVolumeComponent::surface_file` (project-relative; empty = the flat surface as before). The component is a
  `scene_store` now: the file decodes on a SceneDB worker (`AssetLoaderRegistration`, kind `pulsar.water.surface`,
  registered from the plugin root) and binds into two `#[gpu(mirror = Once, content_id)]` pools
  (`water_surface_vertices`, `water_surface_indices`), as stored foliage does. The volume row marks a mesh surface
  in `world_phase.w`; the row join (`rows_volumes.wgsl`) replaces the mark with the volume's source row + 1, which is
  the index into the pools' handle tables.
* The surface pass draws every mesh surface in **one non-indexed draw over the index pool**: `vs_mesh` pulls index
  i, finds the volume whose range holds it (at most 8 tests), pulls the vertex and places it at the volume's owner
  (the centre of the placed box, frame-relative, so f64 worlds hold). Same `fs_main` (refraction by the depth
  buffer, Beer-Lambert absorption, in-scatter, Fresnel reflection of the sky and SSR, sun glint, contact foam),
  opaque occlusion per fragment as before. The CPU knows nothing of the meshes' sizes (the draw count is the
  pool's length), so nothing is read back and nothing is per-frame.
* A mesh surface has no one plane: no planar capture (the capture schedule skips mesh volumes, so a scene with only
  rivers renders no mirrored view), no crests, no medium the eye can be in (no underwater fog, shafts or caustics:
  `water_volume_contains` is false); it is seen from above. The flat surface now draws the first live volume that
  is not a mesh (nothing when there is none) instead of always volume 0.
* **Aerial perspective on water** (found while building it, an engine bug for the sea too): the water is drawn
  after the sky's composite, so distant water had no haze while the land beside it did. The aerial-perspective
  volume is now a frame contract (`helio_frame_api::lighting::sky::SKY_AERIAL`, with `aerial_perspective_at` in
  `frame_sky.wgsl`); the sky plugin publishes under it (its private `atmosphere_aerial` key is gone) and its
  composite and cloud trace call the shared function (two copies of the slice lookup removed); the water surface
  applies it (`color * a + rgb`), a 1-texel fallback without a sky.

Bench data: `ref_layout.exe water` writes `scene/forest_ref_layout_river.watersurface` from `terrain.bin` over the
whole 60 km: every terrain cell with a corner under water, the terrain's own diagonal, a vertex at `bed + depth -
1 cm` (so the surface rises above the ground exactly where the interpolated depth exceeds 1 cm, the reference's
own test): 97 912 vertices, 132 586 triangles, 3.2 MB. One volume `River` at the origin names it, with the
reference's river optics: absorption `(0.42, 0.10, 0.075)` per metre, medium colour `(0.007, 0.02, 0.02)` (the
reference's `body` lit by its sun and sky, per unit of our sun at exposure 1), Fresnel F0 0.02, its own light wind
1.5 (ripples), no Jacobian foam, SSR on, caustics off.

Cost (expected; measured below): the index pool's vertices (~400k vertex invocations, each up to 8 range tests)
and the water fragments; the ocean FFT runs as for any water.

### 4. The terrain to 60 km and the mountain zones (bench data, measured)

* `ref_layout.exe terrain --half 60000 --hole 11880.6` writes the reference's heightfield beyond our old +-11.9 km
  as a ring (`assets/fab/ground_ref/terrain_ref_far.mesh`: 1.96 M vertices, 3.91 M triangles, 126 MB, heights -547 to
  1982 m with the Earth's curvature): the same grid lines, so it meets the inner mesh without a seam; object `Far
  land` in the level. Both meshes now carry the true altitude in uv1 (`(y + r^2 / 2R + 1000) / 4000`, unorm16 on the
  GPU, 6 cm), the inner one written again as `terrain_ref_alt.mesh` (the old file is kept).
* `assets/fab/ground_ref/terrain_ref_mtn.material` (generator `make_mtn.ps1` in the session scratchpad): the
  calibrated lawn below, and the native reference's mountain zones by its own numbers (`tri.rchit`
  `groundMaterial`): alpine 1250-1450 m, rock where steeper than 0.3 (0.2 alpine) or above 1600-1800 m (pale rock
  layer 10 x 1.4 or dark rock layer 9 x 1.3 by a ~700 m noise), scree 0.1-0.38 slope in the alpine zone (layer 6
  x 1.2), snow 1650-1780 m under 0.45-0.7 slope (albedo 0.85). Every world coordinate in it comes from the mesh
  (uv0 = x / 2.5, uv1 = altitude): the material graph's `world_position` is relative to the frame's origin, which
  moves in 1024 m cells (`helio::camera::WORLD_ORIGIN_CELL`), so an altitude or a noise read from it changes when
  the eye crosses a cell (the lawn's patch noise has that flaw; noted, not changed). 11 texture samples a pixel
  (the lawn had 6).
* Result (x2m against x0, no-sky / 8x8): aerial 29.05 / 15.72 -> 28.79 / 15.51, high 24.32 / 15.56 -> 23.43 / 14.57
  (ground 23.6 -> 21.5), far 34.15 / 21.12 -> 34.04 / 20.96, ridge 43.52 / 28.45 -> 43.89 / 28.95, floor and canopy
  within 0.4 (repeat noise). The skyline at aerial and far is now the reference's (its 1.2 to 2.0 km peaks 14 to 40
  km out, and the far ranges at the right of the aerial view); our mountains stay paler and flatter than the
  reference's warm rock (`wd_aer_mtn_x2m.png`, `wd_far_mtn_x2m.png` in the session scratchpad: x0 | x2m | reference).

### 5. The haze on the new terrain, and the choice (measured)

The same A/C on the final terrain (x3; no-sky, 8x8; mountain band luminance / contrast, reference in brackets):

| Station | A (0.02, 1.2 km) | C (0.004, 6 km) | band A | band C | band reference |
|---|---|---|---|---|---|
| aerial | 28.80 / 15.52 | 32.44 / 19.01 | 192.9 / 7.08 | 180.3 / 9.56 | 187.6 / 7.58 |
| far | 34.00 / 20.95 | 37.33 / 24.38 | 166.5 / 9.72 | 156.7 / 11.45 | 170.2 / 14.60 |
| ridge | 43.94 / 28.98 | 44.09 / 28.13 | 194.0 / 5.82 | 187.8 / 7.04 | 199.0 / 8.52 |
| high | 23.43 / 14.57 | 26.00 / 16.70 | 178.9 / 3.92 | 172.2 / 4.37 | 181.8 / 6.77 |

A wins the whole-picture numbers by 2.6 to 3.6 levels at aerial, far and high because its veil lifts our
mid-distance forest, which is darker than the reference's for another reason (the stand-in species: the earlier
passes' plants at 0.6 to 0.8 of the reference's light over albedo); C is the reference's kind of air (its aerosol is
0.002 per km, A's is 7 to 9 times that near the ground) and gives the mountains 12 to 35 % more of the reference's
local contrast. The reference's parameters decide (the policy: a difference needs a reason, and A's reason is
another gap's symptom): **the bench level takes C** (`mie_scattering` 0.004, `mie_scale_height_km` 6, the third
pass's sky column kept). The lost whole-picture levels are the stand-in species' gap showing, not a haze gain.

### 6. Black frames with the River on (found, fixed at the cause)

Seen first in my editor (aerial and far went black with the River enabled) and by the user in a shared build
(black near the ground and far out). Measured by bisection: black exactly when the eye's height relative to the
frame origin is negative (aerial 888 m with the origin at 1024, 500 m, 950 m, 20 km with the origin at 20 480;
fine at 1100, 1600, 3205 m and at every eye with the River disabled). Cause (pre-existing in the water plugin,
exposed by a scene with only a bounded or mesh volume): the water rows past the placed volumes are zero, and a
zero row read as an unbounded ocean with its surface at the frame origin's height (`water_volume_covers` and
`water_volume_contains` had no test that the row is placed), so the underwater pass (`underwater_fog.wgsl`, which
takes the first volume containing the eye) put every eye under that origin "under water" and drew the whole
picture through the zero row's empty medium: black.

Fix: `water_volume_live` (`water_volume.wgsl`: the row has an extent) gates `water_volume_covers`, so
`water_volume_contains` and every pass that asks them (underwater fog and shafts, the frame's caustics
transmission, the surface) see no water in an unplaced row; the flat surface's pick and the interaction sim's
classification call the same function (two copies of the extent test removed). Guard where the surface leaves its
pass: `water_finite` in `surface.wgsl` turns a non-finite channel into 0 (one dark pixel instead of a value that
the exposure, bloom and the temporal history would spread). Regression test, software adapter
(`force_fallback_adapter`): `plugins/vendor/water/feature/tests/volume_rows_gpu.rs` runs the row tests in a compute
shader for a zero row, a mesh row, a lake and an ocean at an eye below the origin; it fails on the old functions
(the zero row "contains" the eye). Until the fixed build was verified the River was disabled in the bench level on
disk.

### 7. Scoreboard (end of pass: x4, River on, 60 km terrain, mountain zones, haze C; diff / no-sky / no-sky 8x8)

| Station | x0 (start) | x2m (terrain + zones, haze A) | x4 (final) | luminance x4 |
|---|---|---|---|---|
| floor | 64.7 / 62.1 / 39.5 | 65.1 / 62.5 / 40.4 | 65.0 / 61.7 / 39.1 | 0.85 |
| canopy | 40.6 / 45.9 / 34.9 | 40.7 / 45.9 / 34.9 | 41.6 / 46.2 / 35.1 | 0.89 |
| ridge | 41.7 / 43.5 / 28.5 | 42.0 / 43.9 / 29.0 | 42.4 / 43.7 / 27.6 | 0.96 |
| aerial | 27.0 / 29.1 / 15.7 | 26.8 / 28.8 / 15.5 | 30.2 / 32.4 / 18.9 | 0.93 |
| high | 24.3 / 24.3 / 15.6 | 23.4 / 23.4 / 14.6 | 26.0 / 26.0 / 16.7 | 0.97 |
| far | 36.6 / 34.2 / 21.1 | 36.5 / 34.0 / 21.0 | 38.8 / 37.3 / 24.4 | 0.87 |

The terrain and the mountain zones gain everywhere far is seen (x2m); the haze choice (section 5) gives back 3 to
3.5 levels at aerial, far and high in the whole-picture numbers and buys the mountain band's contrast. Pictures
(ours x0 | ours x4 | reference, session scratchpad): `wd_aerial_x0_x4_ref.png`, `wd_far_x0_x4_ref.png`,
`wd_high_x0_x4_ref.png`, mountain bands `wd_aer_mtn_x2m.png`, `wd_far_mtn_x2m.png`.

What the pictures show: the skyline at aerial and far is now the reference's ridges (before: the cut edge of our
mesh), the far ranges appear at the right of the aerial view, and the air between is the reference's kind. The
rivers are drawn (seen clearly from `high`; the acceptance probes over the river) but at the aerial station's
grazing view they are mostly hidden: our crowns close over the 10 to 30 m channels where the reference shows open
water and pale banks (our stand-in species' crowns are wider: oak x1.64, beech_B 14 % taller; and the reference
paints pebble bars and mud by the bank-nearness layer, which our ground has no layer for yet).

### 8. What is left for the mountains (measured cause, not built)

* **The aerial perspective's transmittance is one grey number** (`aerial_kernel` stores the mean of the three
  channels' transmittance in the volume's alpha; the composite blends `scene x a + in-scatter`). Over the 15 to
  60 km the terrain now reaches, that is the largest remaining error: at 30 km and ~0.7 km up with haze C the true
  transmittance is about (0.76, 0.62, 0.36) and the grey one 0.58 for all three, so the distant rock loses 24 % of
  its red and keeps 61 % too much blue: the lavender, flat mountains against the reference's warm brown ones (the
  reference applies `exp(-beta t)` per channel). The fix is per-channel transmittance: a second 32^3 volume (rgb)
  beside the in-scatter, and the composite blending `scene x T_rgb + in-scatter` with dual-source blending
  (`wgpu::Features::DUAL_SOURCE_BLENDING`, which the engine's device does not request today: a core device-feature
  change, with the grey path kept for devices without it), or applied inside the deferred lighting where the lit
  colour is known; the water already composites itself and would take `T_rgb` directly. Cost: one 256 KB volume and
  one more texture read a pixel (well under 0.05 ms). Not built in this pass (it needs the device-feature change
  and its own A/B); the frame contract `SKY_AERIAL` added here is where it lands.
* The aerial volume's 32 slices over the whole range to the horizon (`range` = horizon + shell, 1238 km from 0.9
  km up) put only four slices in the first 15 km; with the sqrt slice mapping the in-scatter at 1 km is read as at
  ~1.3 km (+30 %), at 5 km as at 5.3 km. Smaller than the grey transmittance; a finer near distribution is the
  follow-up.
* Far forest paint: past the grown forest (7.45 km) the reference paints its far forest density on the ground
  (`far_mask`); our far ring is the lawn and rock only (no such map in the pack).

### Settings and data changed (bench project unless named)

* Engine (water plugin): `WaterVolumeComponent::surface_file` (default empty: the flat surface as before). No new
  host setting; a mesh surface's look is the volume's own optics.
* Engine (frame api, sky plugin): `SKY_AERIAL` frame contract and `aerial_perspective_at`; the sky's private
  `atmosphere_aerial` key removed. No setting.
* Bench level `forest_ref_layout.level` (file edits, backups in the session scratchpad `backup\`): ground mesh
  `terrain_ref_alt.mesh` (uv1 altitude) and material `terrain_ref_mtn.material`; new objects `Far land`
  (`terrain_ref_far.mesh`, same material) and `River` (`WaterVolumeComponent`, `surface_file`
  `scene/forest_ref_layout_river.watersurface`, box 120 x 2 x 120 km, absorption (0.42, 0.10, 0.075), medium colour
  (0.007, 0.02, 0.02), own wind 1.5, wave amplitude 0, no caustics, SSR on); atmosphere `mie_scattering` 0.004,
  `mie_scale_height_km` 6 (was 0.02 / 1.2).
* Bench assets: `assets/fab/ground_ref/terrain_ref_alt.mesh`, `terrain_ref_far.mesh`,
  `terrain_ref_mtn.material`, `scene/forest_ref_layout_river.watersurface`.
* Bench tool `bench\tools\ref_layout\ref_layout.rs`: `terrain --hole`, uv1 altitude, `water`.
* Measured and kept: `shadows.sun_ray_range` 2000 (section 2).

### Ledger rows changed by this pass

* Row 35 (haze and sky): REVERT to the reference's kind of air: aerosol near the ground 0.004 per km (the reference's
  0.002) with the third pass's aerosol column kept (scale height 6 km); measured split of haze against ambient in
  section 1.
* New row 41 (terrain extent): the reference's terrain reaches 60 km; ours stopped at 11.9 km. REVERT (data).
* New row 42 (ground's mountain zones): the reference's rock, scree and snow by slope and true altitude. REVERT
  (data, the reference's numbers).
* New row 43 (water): the reference's terrain water layer drawn by the water plugin as a mesh surface with the
  reference's river optics. REVERT (engine + data). Its pale banks (pebbles, mud by bank nearness) are not built.
* New row 44 (aerial perspective transmittance): grey in ours, per channel in the reference. Open (section 8).

### 9. GPU time (partly measured; the editor ran in the background)

This pass's editors ran behind other windows at 8 to 15 frames a second (the earlier passes' 145 fps came from a
foreground viewport), so the GPU was down-clocked and every pass reads 4 to 6 times its full-clock time; two
other agents' editors and builds also shared the GPU part of the time. Read as ratios only:
* River (water surface mesh): interleaved off / on / off / on at the aerial station (profiler, uncapped, 5 s each):
  frame 25.5 / 26.0 / 24.2 / 25.8 ms, `WaterSim` 1.2 ms when on: about 5 % of that frame, so about 0.2 ms at the
  full-clock 4.3 ms aerial frame (estimate; it includes the ocean FFT and interaction steps any water runs).
* Sun ray range 2000 against 0: within the spread (section 2). Terrain ring and mountain material: not isolated
  (toggling the 3.9 M-triangle ring live rebuilds its acceleration structure, which the bench avoids); the ring adds
  3.9 M triangles to the G-buffer and ray scene, the material 5 texture samples a ground pixel.
* Not measured: a full-clock six-station read of the final state, and a real 2560 x 1440 frame. The second pass's
  estimate (7.5 to 8.0 ms at the worst station at 2560 x 1440 balanced) plus about 0.2 ms of water and the ring's
  vertex cost is the expectation, unverified.

### 10. Report (helio-architecture)

**Design.** (1) Water plugin: a volume's surface may be a mesh (`.watersurface`, helio-water-api), decoded on a
SceneDB worker into the component's `#[gpu]` pools, drawn by one non-indexed vertex-pulling draw over the index
pool with the existing surface shading; mesh volumes take no planar capture and hold no medium. (2) Frame contract
`SKY_AERIAL` + `aerial_perspective_at` (helio-frame-api), published by the sky plugin, applied by water (drawn
after the composite). (3) Water rows: `water_volume_live` so unplaced rows hold no water (the black-frame bug),
`water_finite` on the surface's output. (4) Bench data: 60 km terrain ring, altitude in uv1, the reference's
mountain zones in the terrain material, the reference's water layer as the River's surface, haze C. Each lives
with its owner: water in the water plugin and its api, the aerial volume's contract in the frame api (as the sky
view is), data in the bench project.

**AAA comparison.** Rivers in shipped engines are spline or mesh water bodies whose surface follows the course,
shaded like lakes; ours is the same idea with the surface authored as a mesh file (any generator can write it) and
drawn without CPU knowledge of its size (vertex pulling over a pool). It scales with the surfaces' triangles (one
draw for all of them, 8 range tests a vertex) and the water pixels; nothing per frame on the CPU. Aerial
perspective on surfaces drawn after the composite is what engines do for translucency (sampling the same froxel
volume); ours shares the one function. Engines keep the froxel volume's transmittance grey as ours does; at this
map's 60 km it is the remaining error (section 8).

**Deleted.** The sky plugin's private `atmosphere_aerial` key (now the frame's `SKY_AERIAL`); two copies of the
aerial slice lookup (composite and cloud trace, now `aerial_perspective_at`); two copies of the row extent test
(flat-surface pick, sim classification, now `water_volume_live`); the temporary NaN probe used to find the bug.

**Verified.** Release, shared test target, `--test-threads=1`: `helio-water-api` (2, file round trip and damaged
files), `water_component` (9, incl. the surface row mark, serde of `surface_file`, the loader), `helio-pass-water-sim`
lib (9, incl. the capture schedule skipping mesh volumes and the draw count), `water_volume_shaders` (naga, the
surface with the new bindings and `vs_mesh`), `volume_rows_gpu` (new, software adapter: zero, mesh, lake, ocean rows),
`helio-pass-sky` lib and `shaders` (naga: composite and cloud trace with the shared function), `one_owner` (2/2).
Live (editor on the fixed build): the black-frame acceptance (low over and under the river, 70 km out, 20 and 60 km
up, the six stations, history recovery), the six stations' pictures (x2m, x3, x4), the haze and sun-range A/Bs,
grass bases against the terrain (3.0 cm below by the reference's design; terrain heights bit-identical to before).

**Not verified.** Full-clock GPU times (section 9) and a 2560 x 1440 frame; clippy (stops at `engine_state`'s
disallowed `std::fs` calls before reaching the touched crates); `just arch` (no Python; checked by hand: no core or
editor crate changed, the plugins depend only on the frame api and their own api); the water plugin's GPU tests
that request a hardware adapter (`gpu_caustics`, `gpu_local_lights`, `resize_contract`: not run); the
`simulation::tests::gpu_interaction_updates_sparse_slots_and_clears_retired_layers` lib test did run (it is in the
lib suite; its adapter choice was not forced). Rivers at the aerial station are mostly under our crowns (section 7).

## Water and distance pass, part 2 (2026-12-10, afternoon)

### 11. Aerial perspective in colour (built)

The cause of the lavender, flat far mountains (section 8): the sky's composite scaled the scene by one grey
transmittance (the mean of the three channels) in a single blend `dst x alpha + src`. Design, with no device
feature (it must run on Quest, Android and the web, where dual-source blending is not universal):
* The aerial kernel (`atmosphere_luts.wgsl`) also stores the transmittance per channel, a second 32^3 rgba16f
  volume (256 KB) published as the frame contract `helio_frame_api::lighting::sky::SKY_AERIAL_TRANSMITTANCE`, read
  through `aerial_transmittance_at` in `frame_sky.wgsl` (the same slice mapping and near fade as
  `aerial_perspective_at`).
* The composite draws twice with plain blending: `fs_attenuate` with blend `dst x src` writes the per-channel
  transmittance (times the clouds' clearance; 0 on sky pixels, from space the march's own transmittance), then
  `fs_composite_add` with blend `dst + src` adds exactly what the single draw added (the air's light, the clouds,
  the sky where nothing was drawn). The single-draw path is unchanged and stays for the setting's off position.
  Both draws are in the same render pass on the same target; nothing is copied.
* Setting `sky.aerial_colour_transmittance` (Sky group, default on, quality-first). Off: the one grey draw.
* The water surface (drawn after the composite) takes the per-channel transmittance too.
Cost (expected): one more full-screen draw with a 3D texture read, a depth load and a cloud read, plus one read
and one write of the lit target per pixel (rgba16f: 8 + 8 bytes; 1.65 MP at 2560 x 1440 balanced is 26 MB of
traffic, ~0.03 ms of bandwidth on the 4090). Measured below.

Measured (results `parity\x5_on`, `parity\x5_off`, second samples `x5_on_b`, `x5_off_b`; banks in both):

| station | no-sky on | no-sky off | 8x8 on | 8x8 off |
|---|---|---|---|---|
| floor | 61.89 | 61.78 | 39.32 | 39.14 |
| canopy | 46.29 | 46.17 | 35.38 | 35.09 |
| ridge | 43.46 | 43.56 | 27.31 | 27.67 |
| aerial | 32.58 | 32.26 | 19.12 | 19.02 |
| high | 26.08 | 25.99 | 16.91 | 16.78 |
| far | 37.50 (2nd 37.35) | 35.98 | 24.65 (2nd 24.40) | 23.46 |

Far mountains (crop 0.72..1 x 0.31..0.47 of `far`), sRGB means: off (147, 161, 173), on (150, 161, 172), reference
(183, 186, 194). Mid ridge (0.3..0.6 x 0.33..0.40): off (142, 156, 160), on (145, 156, 158), reference (143, 162, 182).
The colour path does what it should (red up, blue down, by 1.5 to 3 levels), but at these distances the air's own
light is most of the pixel, so the change is small. It moves away from the reference by the per-pixel metric at
`far` (+1.4 levels no-sky, reproduced). The reference's far land is brighter (luminance 186 against our 159) and
bluer, so the gap is in the air's light and the land's albedo, not in the transmittance's colour. The reference's
rock-to-snow zones from 1600 m read pink-brown in ours (material stand-ins). Cost: the
`DeferredLight+AtmosphereComposite` scope read 0.32/0.34/0.36 ms off against 0.31/0.37/0.32 ms on (aerial, editor
viewport, 15 fps pacing), so the difference is below the noise (under 0.03 ms). The setting stays on (physically
right, quality-first, no measurable cost). The open item is the far land's brightness and blue (section 8).

### 12. River banks (built, bench data)

The reference shades the land near water from terrain.bin's u8 water-nearness layer (pebble bars over 0.9-0.97,
mud over 0.66-0.86, wet grass over 0.2-0.55, plus darkening of the wet ground above the water line). The bench tool
`ref_layout terrain` now writes that layer into the terrain's uv1.y. New assets: `terrain_ref_bank.mesh` and
`terrain_ref_far_bank.mesh` (the same grids). `terrain_ref_mtn2.material` (115 nodes) adds the three layers with
the reference's thresholds and noise, and the wet darkening (x mix(1, 0.62, smoothstep(0.86, 1, bank))). Pebble and
mud are flat stand-in colours, because there is no scan for either. At `high` the river corridors now read as pale
lines in the forest where before they did not show at all (image `wd_banks_high_x4_x5_ref.png`). The reference's
white water (foam on rapids) is still missing (foam_amount 0 on the River).

### 13. GPU time at full clock: not reachable from the engine MCP

The editor paces a focused viewport whose frames only have wind and water moving at `viewport.ambient_fps`
(15, `render_runtimes/pacing.rs`). Camera nudges over MCP and `profile_start uncap_frame_rate` do not lift that cap,
so the GPU stays at 825-1965 MHz and every reading in this pass is downclocked. That is also why earlier "background"
readings were slow. Full-clock numbers need `ambient_fps = 0` (an editor setting shared with the user's editor:
not changed here) or the standalone game. At 15 fps (two runs per station, ms, pass sums): floor 21.2, canopy
15.3-27.5, ridge 14.5-29.1, aerial 14.1-27.7, high 12.6-12.8, far 13.1-14.8. These are not usable against the 8.3 ms
target.

## Water and distance pass, part 3 (2026-12-10, late afternoon)

### 14. Far land: brightness and colour, cause at the source

Side by side with the reference's code (`main.rgen` 1178-1184 and `hazeColor` 199-202, forest scene):
* The reference's haze is `col * T + hazeColor(dir) * (1 - T)`, with `T = exp(-((5.8, 13.5, 33.1) + 2) e-6 / m x t)`.
  That is Rayleigh at sea level plus 2e-6 / m of aerosol, at constant density, and the aerosol **only scatters**.
  `hazeColor` is a fixed pale blue, 0.95 x (0.47, 0.58, 0.72), plus a forward lobe round the sun. It is close to
  its own horizon sky colour (0.40, 0.56, 0.80) and goes through exposure 2.2 and ACES.
* Ours integrates in-scattering through the atmosphere (`atmosphere_luts.wgsl` aerial_kernel) with the bench's
  aerosol at 0.004 / km scattering and **0.0033 / km absorption** (scale height 6 km). That is a single-scattering
  albedo of 0.55: nearly half of what the aerosol meets is absorbed rather than scattered towards the eye.
* Measured on `far` (sRGB means): mountains / horizon sky is 159.7 / 197.5 = 0.81 in ours and 185.9 / 230.3 = 0.81
  in the reference. The far land sits in the same relation to the horizon sky in both, so the in-scatter
  integration and the per-colour transmittance are not the gap. The gap is the horizon sky itself: ours is darker and
  more saturated (175, 202, 221) than the reference's (221, 232, 241). Zenith: 171 against 227.
* Of the sources listed (in-scatter integration, multiple scattering, irradiance on far terrain, albedo, exposure),
  the measurements leave two. Exposure was settled by the earlier sweep (section "Tonemap and exposure": no single
  exposure closes the near stations). That leaves the aerosol's absorption, a data value, which darkens and
  saturates the horizon and every far haze. The reference has none.
Fix (bench data): `mie_absorption` 0.0033 to 0.00044 / km (single-scattering albedo 0.9, the usual clear-day
continental value; the reference's is 1). Measured below.

Measured (`parity\x6_base` against `parity\x6_abs`, same build, one restart between): mie_absorption 0.0033 to 0.00044.

| station | no-sky before | after | 8x8 before | after | sky before | after |
|---|---|---|---|---|---|---|
| floor | 61.76 | 61.74 | 39.07 | 38.97 | 75.43 | 72.18 |
| canopy | 46.24 | 46.32 | 35.08 | 35.12 | 31.80 | 27.92 |
| ridge | 43.63 | 43.89 | 27.52 | 27.92 | 39.38 | 35.48 |
| aerial | 32.49 | 31.86 | 18.98 | 18.11 | 8.16 | 5.86 |
| high | 26.20 | 25.20 | 16.87 | 15.96 | - | - |
| far | 37.38 | 36.77 | 24.45 | 23.67 | 41.62 | 38.17 |

Far mountains (sRGB means): (150, 161, 172) to (153, 164, 175); reference (183, 186, 194). Horizon sky: (175, 202, 221)
to (180, 206, 224); reference (221, 232, 241). The aerosol fix is right and closes 3-4 of the ~30 levels. Kept. The
rest of the gap is the clear sky's own brightness and whiteness. The reference paints its sky and haze as fixed
colours (`skyColor`, `hazeColor`); ours computes them from the atmosphere at exposure 1. Closing that is an exposure
or sky-model question for the whole picture (the floor is already too dark against the sky), not a haze fix. Images:
`wd_far_absorption_before_after_ref.png` and `wd_aerial_absorption_before_after_ref.png` (session scratchpad).

### 15. River white water (built)

The reference's rule for a river (`main.rgen` 1017): foam = smoothstep(0.14, 0.02, water depth) x lace noise, mixed
at 0.6. Ours: `vs_mesh` passes each vertex's depth (the `.watersurface` w); `fs_above` raises the foam source to
smoothstep(0.14, 0.02, depth) on mesh surfaces, and the existing foam material makes the lace. First look: every
bank turned into a dotted white line from the air. A mesh's edge vertices are at depth 0, and the shallow band, a
metre or two wide, filled whole pixels. Close up it was worse: a solid white zigzag across the river
(showcase `hero_river`). The depth is interpolated per vertex across the river mesh's ~50 m triangles, so a triangle
with a 0-depth edge vertex is "shallow" over tens of metres. **Removed** (vertex output, depth plumbing and foam
term), so `surface.wgsl` is back to its earlier text. Done right, it needs depth per pixel: the surface height minus
the terrain height under that pixel (the scene depth, or a bed heightfield beside the `.watersurface`), as the
reference evaluates it.

Rebuilt that way: `WaterVolumeComponent::shallow_foam_depth` (m, default 0 = off; the reference's rule is 0.14)
rides in `shadow_params.w`. On a mesh surface `fs_above` takes the ground straight behind the pixel from the depth
buffer (`helio_world_from_depth`), and the depth is the surface height minus that ground's height. White water is
smoothstep(depth limit, limit / 7, depth), the reference's 0.14 / 0.02, fed into the existing foam material. No
per-vertex term remains. Validated (water_volume_shaders, volume_rows_gpu, the component tests). Checked by eye: the
zigzag stays (`wd_foam_pp_hero_river.png`). The surface and the terrain share the same 25-50 m triangulation, so
surface minus ground at a pixel is still the vertex depth interpolated linearly across the triangle. The reference
interpolates its depth layer bilinearly per cell. Off: the property defaults to 0 and the bench River does not set it.
To be right it needs a finer river surface, or a bilinear depth texture beside the `.watersurface` that the shader
samples.

### 16. GPU time at full clock (built: `PULSAR_VIEWPORT_AMBIENT_FPS`)

`render_runtimes/pacing.rs` reads `PULSAR_VIEWPORT_AMBIENT_FPS` once at startup: this process's `ambient_fps`,
never persisted, the shared editor setting untouched (`.agents/RENDER_RUNTIMES.md`). With it at 0, my editor ran at
the display's 146 Hz and the GPU at 2670-2700 MHz. Viewport output about 2760 x 1225 (3.4 MP, 92% of 2560 x 1440's
pixels; measured from a window capture). TSR balanced. Pass sums (ms, two 5 s windows; `parity\x6_base\fullclock.txt`):

| station | switch_pixels 640 | 320 |
|---|---|---|
| floor | 8.2 | 13.3 / 13.4 |
| canopy | 9.8 / 9.7 | 10.0 / 10.2 |
| ridge | 9.1 / 9.1 | 8.9 / 9.0 |
| aerial | 7.8 / 8.7 | 9.2 / 8.7 |
| high | 3.8 / 4.1 | 4.1 / 3.7 |
| far | 7.6 / 6.3 | 7.4 / 7.5 |

At 2560 x 1440 (8% more pixels; most passes scale with pixels) add about 5-8%. Against 8.3 ms: high and far pass,
aerial is at the line, ridge and canopy are 0.6-1.7 ms over, and the floor is 5 ms over at 320. That is
`GBufferClassicSources` 6.3 ms: grass patches drawn as near geometry. It is 0.5 ms at 640, which is why the project's
320 costs 5 ms. `ImpostorGBuffer` (2.6-4.7 ms) is the largest pass at canopy, ridge, aerial and far. A pulsar-3 build
ran (nice'd) on the CPU during the first timing pass; GPU pass sums are not affected by it, fps was (90-140).

## Showcase level (2026-12-10, evening)

`scene\forest_showcase.level` in the bench project is the bench level (`forest_ref_layout.level`, never changed by
this work) plus a look, for screenshots and demos. It is not a parity level. It is generated by `make_showcase.js`
(session scratchpad `showcase\`) from the current bench file plus a values file (`values_v3.json` is current), so the
bench's later edits carry over by running it again; the editor never saves it. The look is three extra objects, each
an existing component, so each toggles live for A/B, plus the Sky object's clouds. No project setting is changed.

| Object | Component | Values (v3) and why |
|---|---|---|
| Showcase Post | `PostProcessVolumeComponent`, unbound, priority 10 (beats the bench's priority 0) | Manual exposure as on the bench (auto lifted mids +15 luma and flattened the frame); ACES; contrast 1.14 and saturation 1.12 (bench 1/1 reads flat); local exposure highlight 0.85 (holds the sky), shadow 1.0 (0.65 lifted the black point), detail 1.1; split grade by the wheels: lift (0, 0.002, 0.008) cools shadows, gain (1.035, 1, 0.95) warms sunlight; bloom 0.15, threshold 1; vignette 0.22 (smoothness and roundness 0.6); grain OFF (user's call); motion blur off (stills, editor camera) |
| Showcase Fog | `GlobalFogComponent`, height mode | Extinction 0.0012/m at height 162 (the forest floor), falloff 0.02/m (50 m scale height), albedo 0.92, anisotropy 0.7, emission 0: clear near air, haze building with distance and thinning above the crowns |
| Showcase Lens | `CameraLensComponent`, view 0 | Disabled at the stations: Lens plus LensFlare measured 1.5-3 ms, too much for a vignette. Kept for hero shots: 17.5 mm (matches the 60 degree vertical fov on a 36 mm sensor), f/4, natural vignette element with `shape: FullFrame` |
| Sky (existing) | `AtmosphereComponent` | Clouds on, coverage 0.22 |

**What v1 got wrong (measured).** v1 (auto exposure, local-exposure shadow contrast 0.65, fog emission
0.00022-0.00032 as a sky-light stand-in, ground extinction 0.0005 with a 67 m scale height starting below the
ground) raised the black point (luma p1) from 2-31 to 57-76 at every station and cut mean saturation by
20-50%: added light, not a curve. v2/v3 bring p1 back to 0-29 with saturation above the bench's. Histograms come from
`sc_hist.ps1` (Rec.709 luma percentiles, share below 16 and above 235, mean saturation).

**Lens element default region.** `LensElementProps::default()` uses `LensRegionShape::HalfPlane`. A NaturalVignette
element written without `shape` covers half the frame and draws a vertical seam down the middle. Level authors must
write `shape: FullFrame`; a vignette-type element defaulting to the full frame would be the cleaner API (lens owner).

**Colour-grading wheels were inert (fixed, Helio `helio-pass-postprocess`).** Hue shift and lift/gamma/gain only
reached the image through the grading LUT, which nobody publishes, so they did nothing. `postprocess.wgsl` now applies
them in the uber pass when no LUT is bound (`apply_wheel_grade`, skipped at identity), with the same maths the LUT
bake uses. Tests: `src/grading_wheels_tests.rs` (identity leaves colour untouched; set wheels match the CPU form of
`lut_build.wgsl` within 1e-4 on a WARP adapter). They ran through a temporary harness in the Pulsar workspace,
because Helio's own workspace cannot build at its stale SceneDB pin (f9be685 lacks `pulsar_boundary`).

**God rays: no shafts, and why (open).** The fog's sun in-scatter works, and the fog demands the sun's shadow maps
(`SUN_SHADOW_MAPS`; the residency solve only runs with fog on). But with dense ground fog, fog quality high and the
sun in shadow-map mode (session settings), frames with the light's volumetric shadow on and off are identical, and
the counters read `foliage.stored.shadow_faces` 0, `shadow_plants` 0, `meshes.shadow_draws` 0, impostor shadow
casters 0, and the Shadow pass 0.00 ms. The sun's maps hold no trees in this scene, so the froxels are all lit. The
ground's tree shadows come from the traced sun, which the fog does not read. Froxel resolution and jitter are not the
limit. Next steps: find why stored plants list no sun faces (`foliage/feature/place` stored shadow path); longer term
the fog should take the same sun visibility as the surfaces, one sun shadow source.

**Fog has no sky in-scatter (open).** `cs_inject` sums only the light list; sky light never reaches the medium, so
haze in shade is black-lit. The source exists (`frame_sky` irradiance SH), but under a canopy it needs a sky
visibility term or the fog glows; the emission stand-in was removed for the wash-out above.

**Forest floor in shade is near black (open).** The canopy sky term (`meshes/feature/rays/shaders/canopy_sky.wgsl`)
treats crowns as opaque: the occluded share of the hemisphere contributes zero instead of the crowns' own radiance
(sunlight transmitted and scattered by leaves). With GI off (the project's choice) nothing else lights deep shade.
GI on (session setting) leaves the floor dark and turns trunks bright teal (a GI defect). Fix: in the canopy sky
pass, replace the occluded share by a leaf radiance from the crowns' sun and sky irradiance times leaf albedo and
transmittance.

**Cloud shadows read saturated blue (sky owner, queued).** The aerial-perspective kernel integrates the sun's single
scattering without the clouds' shadow, so air in front of cloud-shadowed land stays sunlit blue.

**Cost (pulsar-2, interleaved 3-round A/B, canopy station, look off/on).** Fog +0.19 ms, fog composite +0.03,
clouds (trace, shadow map, atmosphere) +0.28, post +0.04: about +0.55 ms. The editor frame there was ~18 ms either
way, so the base scene, not the look, is what exceeds 8.3 ms. Lens plus flare, measured with v1 at a hero station,
added 1.5-3.3 ms, which is why the lens is off at stations.

Images: `<bench folder>\bench\results\showcase\` (`sheet_v1.jpg`, `sheet_v2.jpg`,
`sheet_v3.jpg`, experiment sheets `exp1.jpg`, `exp2.jpg`).

**Forest floor in shade: the crowns' returned light (built, 2026-12-10, not yet checked in the editor).** The
occluded share of the floor's hemisphere now sends the crowns' light instead of nothing. The canopy pass
(`meshes/feature/rays`, `canopy_sky.rs` / `.wgsl`) no longer multiplies into the screen-space occlusion; it writes
a new frame contract, `helio_frame_api::lighting::indirect_occlusion::FAR` (rgba16f, internal res: `a` the gap
model's sky visibility, `rgb` the irradiance / pi the crowns return). The deferred lighting multiplies the sky's
light (diffuse and specular) by `a` and adds `rgb` times the diffuse reflectance, occluded by GTAO and the material
AO only (the far visibility is no longer multi-bounced: the returned light is explicit). Each crown passes on the
Kubelka-Munk transmittance of a random-leaf layer; the crown the floor sees at each depth is lit by the sun and
sky through the gaps above it (closed form, five `exp` a pixel), with sun and sky from the frame's sky at the
canopy top. New project settings (`ray_tracing`, rebuild): `canopy_leaf_reflectance` (linear 0.06, 0.12, 0.05),
`canopy_leaf_transmittance` (0.03, 0.09, 0.01), `canopy_crown_leaf_area` (4); the meshes plugin's root now hands
`RayTracingSettings` to the renderer config. Model numbers (sun 50 degrees, sun five times the sky on the top),
floor indirect light over the open sky's, gaps -> gaps + returned (green): 1 crown 0.22 -> 0.28, 2 crowns 0.060 ->
0.088, 3 crowns 0.018 -> 0.029; red and blue get about three quarters of green's return. Against the old output
(which multi-bounced the far visibility with the ground's albedo) the dense-canopy floor gains about 1.3x and turns
green. Not modelled: ground light reflected back to the crowns' undersides, sunlit crown sides, more than four
suns, no-atmosphere ambient. Test: `feature/rays/tests/canopy_sky_gpu.rs` (shader vs CPU quadrature, software
adapter).

**Fog light shafts had no trees in the sun's maps (fixed, 2026-12-10, not yet checked in the editor).** Cause: the
foliage feature offered stored plants to the sun's shadow either through the impostor tracer
(`stored_traced_shadows`, default on) or into the shadow faces, never both (`foliage/feature/gbuffer/src/feature.rs`).
With the tracer on, `StoredShadowSource` was never offered, so even when the fog demanded `SUN_SHADOW_MAPS` and the
sun got faces, no plant reached them (`foliage.stored.shadow_faces` 0); the fog, flare and transparent surfaces,
which read only the maps, saw an empty forest. The either/or protects the surfaces from a double shadow only where
the maps shadow the surfaces; with `shadows.sun_mode = rays` on a ray-query device the primary view's lighting reads
no cascade for the sun. Fix: `helio_pass_foliage_place::stored_sun_shadows(settings, surfaces_traced)` decides; the
plants go to the faces as well when they are traced and rays shadow the surfaces (`SunMode::traces` on the primary
view, the lighting's own test), behind the new setting `foliage.stored_traced_in_maps` (default on, rebuild). With
the maps shadowing the surfaces it stays traced-only. Cost: the faces exist only while a reader demands them, and
the plants are listed into each face's cached static layer, so they are redrawn only when the sun or a cascade's
window moves (the drawer's dirty bits), bounded by `stored_shadow_row_budget_mb` and the drawer's per-frame update
budget. No WGSL or layout changed. Check: `foliage.stored.shadow_faces` / `shadow_plants` non-zero with fog on, the
`Shadow` pass time, shafts at (40, 163, 60), yaw 3.25, pitch 0.25 with ground fog. Open: an entity impostor that is
traced (`impostors.traced_shadows`, cascades from `traced_shadow_first_cascade`) is still left out of the sun's faces
(`mesh_traced_caster` in the caster cull), so fog sees no entity-impostor trees past that cascade; that rule lives in
the meshes' shadow drawer and the same `surfaces_traced` test would apply there.

**Editor check of both fixes (2026-12-10, 18:15-19:30, 4090).** Smoke start is clean (no pipeline error card) on
both exes that carry the two fixes. Fog shafts work: frames with the light's volumetric shadow on and off now differ
strongly, and soft shafts show toward the sun with 0.003/m ground fog (`exp3.jpg`, `exp4.jpg`).
`foliage.stored.shadow_faces` reads 2-3. `shadow_plants` still reads 0 because the counter is read back late;
the shadowing itself is visible. The Shadow pass reads 0.00 ms while the camera and sun are static (cached
layer), and the residency solve takes 0.06 ms. Not measured: the redraw cost when the sun or a cascade window moves,
and the aerial station.

**Shade under the canopy: measured chain (2026-12-10).** The black floor is not a broken sky path.
- Sky: a software-adapter test (`sky/feature/tests/sky_ambient_chain_gpu.rs`) runs the real atmosphere pass with
  the bench atmosphere. At a 38 degree sun, sky irradiance on a level surface is 0.154 of the sun's. The sky table
  reads 4.7% above a CPU hemisphere integral (spherical-harmonic order error). Deferred's ambient on a level
  Lambert surface is 0.142 of its direct light, so pi, units and the basis agree.
- At the pixel, with GI off, the sky path is used: debug view 23 (indirect) is non-zero in all shade.
- Under the canopy, combined occlusion (view 12) is 0.15 linear. Material AO (view 8) is 0.8, and combined
  occlusion is 0.77 with `canopy_sky_occlusion` 0, so the canopy far term removes about 80% of the sky.
- The light the crowns return at leaf area 4 is about 2%. Untonemapped, the floor under the canopy is 1.6% of a
  sunfleck; real understories measure 3-6%.
- The ACES toe crushes it a further ~2.5x: the same pixel reads sRGB 4.6 with ACES and 12.7 with tonemap None.
  AgX and Filmic read the same as ACES there.
- Shaded floor is also textureless: ambient × occlusion lights it uniformly, and only sunflecks show the grass.
- Fix approved, in progress:
  - porous crowns (intercept 1 - exp(-L) per crossing, so leaf area 0 is exactly the open sky; today it returns
    0.45 of the sky plus a warm copy of the sun, reddish)
  - the crown-return light from the whole canopy's two-stream transmittance and reflectance
  - the far term on sky visibility only
  - a directional (from above) return lit with the pixel's normal
  - a setting, if the six-station no-sky parity moves

**GI on turns trunks teal (logged, not fixed).** With `gi.enabled` true (session), the canopy floor lifts to a dim
blue-grey from crown bounce but stays textureless, and lit trunks turn saturated teal (`gi_ab.jpg`). GI on costs
about 1.7 ms on the 4090: MeshRays gi 0.65, MeshHitSurfaces gi 0.54, RadianceCache 0.20, GILight 0.06, the rest
~0.25. The bench keeps GI off (`.pulsar/project/gi.toml`).

**Flat close grass (cause found, bench data).** It was not the look: removing bloom, the wheels, local exposure or
fog one at a time changes grass luma std by at most 1. The bench ground material went mtn2 -> mtn3 (16:53) -> mtn2
-> mtn4 (18:14). Interleaved in one exe (`mtn_ab.jpg`), mtn2 is better at 5 m and 1 m (soil patches, tonal
variation), and mtn4 is a uniform olive wash. The showcase pins its ground to `terrain_ref_mtn2.material`
(`ground_material` in its values file), so it no longer follows bench material experiments.

### 17. Canopy squares at `high` (fixed)

Squares of 128 m in the forest's darkening seen from above (high station): not the plant data (density and the
type mix in 16 m bins change smoothly across cell edges), not a visible-list overflow (`foliage.stored.overflow` 0 at
all six stations), but the canopy cover grid. It splatted one box per stored cell, each with the cell's mean density
(`foliage_component::canopy`), so neighbouring cells of 150 and 900 trees made hard blocks. Now the cover grid reads
finer boxes (`CanopyVolumeSource::fine_volumes_near`, default the traced volumes): 4 x 4 per cell, 32 m, counted from
where the plants stand and grown by the types' mean radius so neighbours feather. The ray scene still traces one box
per cell, so its reach (the nearest 4096 volumes) is unchanged. Cost: the summary reads the 4.0 M records once on the
first ask, 6.1 ms (162,777 fine boxes); the cover grid is rebuilt only when the eye moves a sixteenth of its radius.
Mean luminance (sRGB, lower 60-70% of the frame), before / after: high 141.7 / 139.2, aerial 98.4 / 99.0, far 110.6 /
111.3. Images: `wd_canopy_fine_high.png` (session scratchpad). Tests: foliage `canopy` unit tests (10).

**Whole-canopy return (landed 2026-12-10, 19:18; smoke-started on the 4090).** `meshes/feature/rays`:
- `canopy_sky.wgsl` now treats crowns as porous: each crossing intercepts 1 - exp(-L), so leaf area 0 is exactly
  the open sky.
- The light the crowns return is the scattered light leaving the bottom of the whole canopy above the point. It uses
  the published two-stream closed form (Goudriaan; Spitters; de Pury and Farquhar 1997), for sky and each sun.
- The point sees that light through the crown fraction (1 - V).
- Setting `ray_tracing.canopy_return_model`: `canopy` (default) or `crown` (the per-crown model before it).
- `Params` is 48 bytes; its first 32 keep the old layout.
- Tests (`tests/canopy_sky_gpu.rs`) reproduce the paper's constants (0.719, 0.035 against 0.719, 0.036). They give
  3.8% PAR at leaf area 4.5, and match the CPU closed form within 0.2%.
- Deferred was not changed: it already scales only the sky by the far visibility.

In the editor at the canopy station, the shade moves from sRGB 4.6 to 5.1 in green. The remaining darkness is
material:
- Under the canopy the floor's G-buffer albedo (view 4) reads about 0.05 linear (sRGB 60/63/33). Clearing grass
  reads about 0.10, and real leaf litter is 0.10-0.15.
- With that albedo, the measured indirect light (about 0.004 linear) is what the chain predicts.
- Normals there are per-pixel (view 5).

Open:
- the under-canopy terrain layer's albedo (bench terrain data)
- the six-station no-sky parity with the new model (not yet run)

Heroes, v4 (`sheet_v4_heroes.jpg`): the lens at f/4 and 17.5 mm adds only a vignette, with no visible depth of field
at these distances. The river hero's foreground water reads as soft blotches.

**Showcase floor material (2026-12-10, 19:30).** The bench terrain (`terrain_ref_mtn2.material`) multiplies its lawn
albedo by 0.5 (graph node `lawnG_k`). The lawn is a grass/soil mix of linear luminance 0.11 and 0.058, so the
terrain under the canopy lands at about 0.05. For comparison, the reference scales its grass scan by 0.68 and uses a
forest-floor scan at 0.7 under a canopy-cover mask the bench lacks. The showcase pins a copy,
`terrain_ref_mtn2_showcase.material`, with `lawnG_k` 1.0.

In the editor at the canopy station, the floor albedo reads 0.095 linear (view 4), and shade moves from sRGB
3.4/5.1/2.7 to 4.8/8.6/3.6. Detail now shows in shade, which still reads dark under ACES.

`values_v5.json` adds `local_exposure_shadow_contrast` 0.8 as a look choice. It has not been checked in the editor
yet.

Canopy model parity, six stations, look off: mean luma is unchanged (within 0.1) at canopy, ridge, aerial, high
and far. The floor station needs a retake: the first frame after switching the model was black during the
rebuild. Sheet: `sheet_v5_floor.jpg`.

**Shade under the canopy is physically right (measured 2026-12-10, 20:40).** `sc_ratio.ps1` measures in one frame
with tonemap None, a neutral grade and fog off. It divides each pixel's lit value by its albedo (debug view 4),
which gives irradiance independent of the material.
- At the canopy station, shade (p30) is 0.065 and the frame's partial sun dapples (p95) are 0.80.
- Against full sun in the clearing (1.80), the shade is 3.6%. The canopy model predicts about 3.4% at the bench's
  sky/sun ratio, and real understories measure 2-5% of open sun.
- The black seen in frames is that 4.5-5 stop range under one ACES exposure anchored on sunlit ground. The toe takes
  3.6% of sun to sRGB 5-9.
- The showcase answers it as a camera would: `values_v6.json` sets `local_exposure_shadow_contrast` 0.75.

**Lens and camera seams (logged).**
- The lens's `focal_length_mm` does not set the view's field of view. The README says the host camera must render the
  field of view of the focal length; the level editor's viewport keeps 60 degrees (`ui/panel/handlers/tools.rs`),
  so an 85 mm lens only changes depth of field there. A fix needs a host query like
  `camera_lens_view_overscan` (helio-component) that returns the view's lens field of view, so editor code does not
  name the lens.
- Flare ghosts at the showcase's 0.4 intensity draw as hard white seven-sided aperture shapes toward the sun. The
  showcase lowers ghosts to 0.08 and sets the rim to 0. A real ghost of a point source is a defocused aperture image,
  but at that brightness the hard edge reads as an artifact.

**Vista cloud drawn in horizontal slabs (sky owner).** Logged with the crop
`results\showcase\v6\vista_cloud_crop.png`.

**Lens drives the field of view (built 2026-12-10, Rust only, not yet seen in an editor).** An enabled lens with
`drive_field_of_view` (default on) sets its view's vertical field of view from focal length and sensor width.
- Query: `camera_lens_view_fov` (the lens plugin), reached through the kind-free `lens.field_of_view` registration.
- Applied in `SceneRenderer::prepare_frame`, before the overscan widening, so the editor viewport, play-in-editor
  and the standalone game all get it. Picking, gizmos and placement use the drawn value.
- The showcase's 17.5 mm draws about 60 degrees at 16:9, unchanged; 85 mm draws about 13.6 degrees.
- Existing levels whose lens is enabled now zoom to the lens's focal length (the 50 mm default draws about 23
  degrees vertical at 16:9). Details are in `.agents/LENS.md`, "Field of view".

**v7 editor check (2026-12-10, 21:45, pulsar-2 21:37).**
- Lens field of view: with the lens off and at 17.5 mm the frames match (about 60 degrees). At 85 mm the view
  narrows to about 13.6 degrees with depth of field (`sheet_v7_fov.jpg`).
- Not verified: the gizmo and play-in-editor with a lens. The selected object was off screen, and the PIE capture
  equalled the editor view.
- Shadow lift 0.75 against 1.0, under the canopy: p50 luma 10 -> 18, share below 16 58% -> 26%; the deep shade
  still reads dark.
- New hero: grass macro (85 mm, f/1.4, auto focus, 0.5 m above the clearing). The softer flare settings remove the
  hard ghost (`sheet_v7_heroes.jpg`).

## Expand stage timings (2026-12-24, built, not run)

`StoredExpandPass` records the GPU scopes `Stored expand: count` (args, measure, policy, count),
`Stored expand: layout` and `Stored expand: fill` (list, finish) while GPU timing is on, as three compute
passes (one without it). The cull is its own pass (`StoredFoliageCull`). The stages run only on frames
whose list or inputs changed, so read them with the camera moving.

## Unsaved plant edits and re-made component values (2026-12-25, not compiled)

A component's data never holds the plant edits, so a value made again from data or from an older
snapshot would drop them. `WorldComponentRegistration::carry_over` (`#[world_component(carry_over = ..)]`)
hands them from the value being replaced: in the erased insert (undo and redo, the assistant's tools,
remote writes, play restore), in `replace_records` and in a class instance rebuild (undo on a placed
class). The edits held now win over a snapshot's, since plants have their own undo steps. A value naming
another file takes that file, with a warning; undoing the change brings the edits back. A paint or erase
undo step is refused once its volume numbers another file.

Not covered: a viewport delete or move step of plants (the engine's sub-object step) is not refused after
the file changed on disk, and a placed class whose volume is on a child object loses its edits when the
class is deleted and the deletion undone.
