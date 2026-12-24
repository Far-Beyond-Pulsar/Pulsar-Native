# Memory: how it is held, bounded and inspected

Why this exists: a project with a few hundred 4K textures drove the editor to
12 GB, then 21 GB committed. The cause was not a leak: every texture a material
referenced was decoded to full-size RGBA8 on an asset worker, kept as the asset
payload for as long as a component referenced it, and uploaded to the GPU with
no mips and no size cap. Memory grew with the number of assets, not with what
was in use.

## The tiers an asset now has

| Tier | Where | Owner | Budget |
|---|---|---|---|
| Cold | the source file (a JPEG) | the project | none |
| Disk | the derived file (`.pulsar/cache/derived/<kind>/<key>.pdd`) | `pulsar_scenedb::derive_cached` | `streaming.derived_cache_mb` |
| RAM | the cooked bytes in the residency cache | `pulsar_scenedb::Residency<T>` | `streaming.cpu_cache_mb` |
| VRAM | a `wgpu::Texture` in a scene's `TextureStore`, shared per device | `TextureStore::register_mips` / `register_shared` | `streaming.texture_vram_budget_mb`, as a mip detail bias (`helio_component::texture_detail`), not SceneDB's tier engine |

A value dropped from RAM is rebuilt by reading the Disk tier, which costs a file
read. Rebuilding from Cold costs a decode, a resize, a mip chain and an encode.

## The rules

1. **Rebuildable data is a cache, not owned data.** Anything derived from a
   source file lives in `Residency<T>`: a process-wide, byte-budgeted LRU.
   `get()` returns the value or rebuilds it; the cache drops only *its*
   reference, so a value in use is never pulled out from under a caller. One
   value larger than the whole budget is kept while it is the most recent (no
   thrash). Code: `SceneDB/src/residency.rs`.
   - Recency is a counter indexed by an ordered map: victim choice, touch and
     insert are `O(log n)` (tested with 100,000 residents against a reference LRU).
   - `get()` is **single flight**: concurrent callers share one rebuild.
   - `prefetch()` starts a rebuild on the asset loader threads and returns a
     handle. A `get()` or `Prefetch::wait()` that reaches a still-queued
     prefetch claims it and runs it itself, so a loader thread can never wait
     on the queue it is blocking.
2. **Derived data is cached on disk.** `derive_cached(request, build)` returns
   the file for `(kind, source path, source length+mtime, settings, version)`, or
   runs `build` and stores it. Writes are temp-file + rename; a header (magic,
   version, length, key) is checked on read; a bad file is a miss.
   `prune_derived_cache(max)` deletes least recently used files (hits refresh
   mtime). Code: `SceneDB/src/derived.rs`. The engine points it at
   `<project>/.pulsar/cache/derived` and prunes on a background thread when a
   project opens; a write that passes the limit prunes too, and one that would
   leave less than 2 GiB free on the disk is not made.
3. **Textures are cooked.** `helio-component/src/cooked_texture.rs`: size cap
   (`streaming.max_texture_size`, default 2048, `0` = off) applied before the
   RGBA conversion, a full mip chain averaged in linear light, then BC7
   (Intel ISPC compressor) when the device has `TEXTURE_COMPRESSION_BC` and the
   size is a multiple of 4, otherwise RGBA8. One blob per format (`PTX2`
   container), validated on read. A 2048² image: 16 MiB RGBA8 one level,
   21.3 MiB RGBA8 with mips, 5.3 MiB BC7 with mips.
   BC5 (code 2 in the same `PTX2` container, normal maps only: red and green, no alpha, 5.3 MiB, the
   same as BC7) is a per-group opt-in (`<group>_normal_format = bc5`, default bc7); the cook (phase D1a)
   is validated on read (a BC5 entry read as BC7 or the reverse is a miss, `CookedTexture::from_bytes_expecting`).
   Since phase D1b the choice reaches the GPU: a texture sampled as a normal map in a group set to `bc5`, on a device
   with `TEXTURE_COMPRESSION_BC` and a size of whole blocks, is uploaded as `Bc5RgUnorm`, its SceneDB entry carries
   `TEXTURE_MODE_NORMAL_RG` (written by the owner when it binds, `texture_assets::note_entry_mode`), and the one shared
   read (`scene_texture_decode`) rebuilds `z = sqrt(1 - x^2 - y^2)` and returns a BC7-shaped texel with alpha 1 (the
   constant spread). It saves no memory against BC7 (same block size); it gives each channel its own endpoints.
   A group's `normal_format` is what a texture was loaded with: changing it reports the source stale (like a size
   change) and the host loads it again. A mixed texture (one source used by two groups) stays BC7 unless both opt in.
4. **The upload understands mips and blocks.** `TextureStore::register_mips`
   checks every level's byte length against the format's block layout *before*
   taking a slot, then writes each level (small levels round up to a block).
5. **A texture is a device resource.** SceneDB
   (`gpu::shared_textures`) keeps one upload per device for each (asset,
   variant) at one revision, and one slot per texture store, pruned lazily when
   no store holds it. The owner makes the texels: for images, `texture_assets.rs`
   (the variant is the use; the revision is the content version and detail
   bias).
6. **Lock discipline.** The residency cache lock is never taken while holding a
   value's slot lock, values are dropped after every lock is released, a rebuild
   never runs under a lock, and `resident_slot` fetches cooked data before it
   takes the upload locks.
7. **Bytes that already are a file are mapped, not copied** (`pulsar_scenedb::SharedSlice<T>`:
   heap, or a range of a mapped file). Clean mapped pages cost no commit: the system takes them
   back and reads them again. Mapped: a `.mesh` of format 6 (its vertices and indices lie in the
   file as the GPU takes them), the picking BVHs (`derive_mapped`, kind `mesh_bvh`) and cooked
   textures. `heap_bytes()` is what the residency cache counts, 0 for a mapped value.
   - Reading a mapped page that is not in memory waits for the disk. Whoever needs all of it calls
     `touch()` on a worker first (mesh upload), or runs on one (a pick whose test would read:
     `RayTest::Deferred`). `content_triangles` takes the objects wanted, so nothing else is read.
   - Only files on a local disk are mapped (`open_disk_file`); network, FUSE, remote and pak files
     are read to the heap.
   - A `.mesh` of an older format is not rewritten because a level was opened (but a version 1 file,
     which stores no content id, always was). Its converted geometry is kept in the derived cache and
     mapped from there (`meshes_component::stored_geometry`, kind `mesh_geometry`, from 1 MiB of
     geometry), and so is a virtual-geometry mesh's fallback cut (kind `vg_fallback`). That costs disk
     a second time, within `streaming.derived_cache_mb`; rewriting the file saves it. Where neither
     is possible the geometry is on the heap, and the Problems panel offers the rewrite.
   - A mapped file is replaced by rename, never truncated: Windows refuses the truncation, on
     Linux and macOS it would end the process. The engine's own writers do this.
   - **Limit on Linux and macOS:** another program that truncates a mapped file in place ends the
     process with SIGBUS at the next read past the new end; nothing guards against it. The mapping
     code for those systems has not been run.
8. **State goes through the runtime.** The residency and derived caches live in
   `AssetRegistries`, so every statically linked copy of SceneDB shares one (see
   `PLUGIN_SYSTEM.md`, "Plugin components and the World"). Adding a `static`
   there fails `tests/world_state.rs`; adding a field bumps `ABI_VERSION`.

## Per-view buffers that wait for content

Each level viewport is a whole renderer, so what a pass allocates up front is paid once per
view. Foliage's large buffers (blade arena, visible and occurrence lists, the two box buffers;
about 90 MiB plus the arena) are made the first frame the level has foliage and kept until the
renderer goes (`LazyBuffer`, `foliage_present` in `helio-pass-foliage-place`).

## Static mesh BLASes: one per device

Every view's ray-traced scene (`meshes_component::ray_scene`) holds its own TLAS and its own
deforming and skinned BLASes. A static mesh's BLAS (its geometry and its sections' opacity) is
held once per device (`meshes_component::shared_blas`), freed when the last scene tracing it
releases it. A shared build is submitted from its own encoder before it reads as built, so a
TLAS of any view is submitted after it. The acceleration stats of each view count the shared
bytes (they are what it traces): do not add them up across views.

## Settings (project, owner `streaming`)

The full list of the texture streaming keys (budget, demand, eviction, slots, the advanced
ones), each with its default, range, reader and whether it applies live, is in
`.agents/SETTINGS.md`, "Texture streaming settings"; this table is the memory ones.

| Key | Default | What |
|---|---|---|
| `max_texture_size` | 2048 | Largest decoded side in texels; caps every Texture Quality preset (`0` disables the cap) |
| `coarse_texture_size` | 128 | Largest side of the first, small version a texture loads as; `0` loads in one step |
| `cpu_cache_mb` | 1024 | Residency cache budget for cooked data in RAM |
| `load_budget_mb` | 0 | Memory the loads in flight may take together (see `LEVEL_LOADING.md`, "Load budget"); 0: a sixteenth of the machine's memory, 256 MB to 4 GB |
| `derived_cache_mb` | 32768 | Disk budget for derived files; pruned LRU at startup and by the write that passes it |
| `shared_memory_budget_percent` | 15 | Android only (CPU and GPU share memory): textures and the asset cache together take at most this percent of `MemTotal`, 3:1 (`helio_component::device_memory`). Each low-memory callback halves both, down to 128 MB and 64 MB, for the rest of the run (0 = no share) |
| `texture_vram_budget_mb` | 3072 | Total cooked-texture size before every texture, bound ones included, drops its top mip levels (0 = unlimited); applies within a frame of a change |
| `texture_budget_restore_percent` / `texture_budget_max_bias` | 85 / 6 | The budget's dead band (detail returns only when the textures fit this percentage) and the most levels it may drop |
| `texture_demand_enabled` and the `texture_demand_*`, `texture_evict_*`, `texture_feedback_max_step_ms` keys | on; 1 level, 4 s, 500 ms; on, 75 %, 60 s | Per-texture demand streaming and giving back the memory of unseen textures |

The default material sampler (`filter`, `anisotropy`, `wrap`: trilinear / 8 /
repeat) is the materials plugin's `texture_sampling` owner, not `streaming`.

## Finding where memory is (Mission Control, tab "Memory Explorer")

Five views, because no single tool covers a process whose "RAM" is half VRAM:

- **Heap**: live allocations at or above a threshold (4/16/64/256 MiB), grouped
  by call stack with up to 48 frames, attributed to the first non-plumbing frame.
  *Off by default* (it captures a backtrace per large allocation): turn on
  "Heap tracking", then load the assets. Allocations made before it was enabled
  are not listed. Code: `ui_log_viewer/src/utils/large_allocs.rs`. The same view
  shows the residency cache (resident / budget / evicted / rebuilt / prefetched /
  joined) and the derived-data cache (hits, cooks, bytes).
- **GPU**: wgpu's allocator report for every engine device (`device_loss::watched_devices`),
  by allocation name and by memory block fill. VRAM is invisible to the heap tracker.
- **Owners**: what each plugin says it owns, item by item, in columns of bytes it
  names (`engine_backend::services::memory_owners`: a plugin submits a
  `MemoryOwnerRegistration` from its root; the engine names no kind). The
  meshes report every virtual-geometry asset of every renderer: its full classic
  geometry on the GPU (zero once only its fallback is resident), its fallback,
  and its resident cluster pages (`meshes_component::virtual_geometry_host::memory_rows`,
  from `VgRuntime::asset_memory`; see `.agents/plans/virtual-geometry.md` 2.3).
- **Textures**: every GPU texture the scenes share, one row per device texture
  (`helio_component::texture_report::snapshot`, from SceneDB's shared-texture
  table: levels held of the chain, resident and native bytes, format, size, slots,
  uploads in flight; the use and format decoded from the variant). A summary
  (resident / native / budget, detail bias, slots used / capacity, vacated,
  uploading), a bar of resident bytes by use (color / data / normal), filters
  (over-resident, uploading, fallback / vacated; checked ones are or-ed) and a
  table sorted by any column, virtualised (only the rows in view are built). It
  costs nothing while closed: the snapshot is an editor task a second while the
  view is visible, taking SceneDB's table lock once and `try_read` on each store;
  sorting runs in the same task. The report's section lists the textures with
  the most resident bytes (500 unless Editor Settings > Memory Explorer says another
  number, or 0 for all) and says how many it left out. The demanded level and its
  age come from `texture_assets::demands()`. The refresh period, the report length
  and the starting sort and filters are editor settings (`editor.memory_explorer`).
  Code: `ui_log_viewer/src/utils/texture_view.rs` (order, filters, report text),
  `components/panels/memory_explorer.rs`. It does not use the Owners service: that
  view has byte columns only and does not virtualise. Clicking a row edits that texture's own entry of
  `.pulsar/texture_groups.json` (group, max size, smallest mip, bias, first version): one value per click, saved through
  `engine_fs` in a task and applied live (`texture_groups::save_override_entry`).
- **Process**: `VirtualQuery` over the address space. `PAGE_WRITECOMBINE` regions
  are GPU-visible memory (VRAM windows, upload heaps), never ordinary heap. A
  256 MB write-combined block is a `gpu-allocator` device block; 64 MB is a host block.

The same process split, with what is resident and the driver's share, is the MCP tool `memory_process`
(`.agents/RAM_ATTRIBUTION.md`: on NVIDIA DX12 the 32 MiB write-combined resident blocks and ~15.6 MiB
heap segments of driver objects are command-allocator memory, one share per wgpu command encoder).

"Export report" writes all of it (the owners' tables and the textures section included) to
`<project>/.pulsar/profiling/memory/memory_report_<unix>.md`.

Timings for your own images: `real_texture_cook.rs` (ignored test, see its header).

## Done since, and not done yet

- **Every engine device asks for BC texture compression**
  (`render_runtimes::request_engine_device`). Only the editor's window asked for it
  before, so the built game's device had none and every texture cooked and stayed as
  RGBA8: the Bistro's 565 textures took 8.26 GB of VRAM in the game and 2.07 GB as
  BC7 (allocator report, `PULSAR_FRAME_STATS`, `.agents/GAMEPLAY.md` round 5). The
  detail budget did not catch it then: the bias was set as textures bound, and the ones
  bound before the total crossed the budget stayed at full size (fixed: see Detail budget).
- **Texture use decides the format.** `TextureUse` (Color / Data / Normal) is part
  of the cook key and the per-device share key; the material graph's
  `texture_uses` assigns it. Data and normals are linear BC7 by default (BC5 is an opt-in per group, `normal_format`; the entry's
  mode and the shared read's `scene_texture_decode` read it, phase D1b; it is the same size as BC7).
- **Default material sampler** (`helio_renderer/material_sampler.rs`): trilinear,
  8x anisotropy, repeat, from `streaming.texture_filter` / `texture_anisotropy` /
  `texture_wrap`; installed after the renderer is built.
- **Detail budget and per-texture demand** (`helio-component/src/{texture_detail,texture_assets,texture_demand}.rs`;
  as built, phase 1 and 2):
  - *Range, not revision.* SceneDB keeps, per device texture, the range of levels it holds
    (`first_level..total_levels`); a request for that level or a finer one is a hit, and a
    bias or a demand is never part of the share key. The slot variant is the use, the format
    actually chosen (BC7 or RGBA8) and the levels the component's own `max_size` leaves off, so
    identical cooks share one slot.
  - *The budget sets the finest level any texture may hold.* One process-wide bias
    (`texture_detail::next_bias`) from the total *native* size of the textures against
    `streaming.texture_vram_budget_mb` (default 3072, 0 = unlimited): it rises when the total passes
    100% and falls only below 85%, so a total that moves around the budget changes it once. It is
    balanced when a texture is published, when a streaming setting changes, and, while levels are dropped, within
    about 250 ms of textures being released or a scene closing (`texture_detail::rebalance_after_release`). The
    finest level a texture may hold is `bias + levels its max_size removes`.
  - *Demand lowers resident bytes below that, never above.* `texture_demand::submit(mirror, &[DemandEntry { id, needed_mip }])` names textures by virtual id (the low 24 bits of the handle a row holds), with the level counted in the texture's whole chain; the wanted level is
    `needed_mip - 1`, between the budget's floor and the coarse tier (the level whose longest side is
    `streaming.coarse_texture_size`). Finer than held grows at once; coarser is dropped only after
    `SHRINK_DELAY` (4 s) without a request for the held level or finer, and a texture no request names
    for that long falls to the coarse tier. A texture nothing ever submitted is left at the budget's
    level.
  - *Over scenes and over time.* One demand serves a device texture for every scene that shows it: the held level is the finest any scene needs (a preview cannot coarsen the editor's texture), and a texture drops only to the finest level the scenes still asking want. The timers run on a feedback clock that advances only while feedback arrives (`texture_demand::submit` or `delivered`, at most 500 ms per delivery), so a hidden viewport freezes demand instead of coarsening the scene.
  - *A size change is a reload (2026-12-02).* `max_size` is part of the cook, so it is not a range change: a late
    claim of a larger group (`claim_texture_group`), a released claim (`release_texture_claim`, the size falls back)
    or a changed preset/overrides file makes `refresh_group_values` note the source stale; each world's
    `StaleCursor` (`engine_backend::scene::texture_resize`, read in `scene::pump_assets`) queues
    `World::asset_source_changed` for it under the asset budget, and the reload skips the coarse tier. See
    `LEVEL_LOADING.md`, "Size changes".
  - *Applying it.* `texture_assets::reconcile_detail(mirror)` (called each pump from
    `scene::pump_assets`, and by `submit`) turns the difference into SceneDB calls, a few per frame
    (`asset_bind_max_per_frame`, `asset_bind_budget_ms`, only while the staged backlog is under one
    frame of `texture_upload_budget_kb`): a rise is `trim` (GPU copy, no cooked form needed), a fall
    is a staged grow under the same handle (levels already resident are copied on the GPU, the new ones
    uploaded; the cooked form is read on a loader thread if it was evicted). A texture whose upload
    is in flight is left until whole. Idle cost: a few atomic loads while nothing changed and no
    demand timer is due (every `SCAN_INTERVAL`, 500 ms, while any texture has a demand), plus one sum over the
    shared textures every 250 ms while the budget has levels dropped.
  - *Virtual ids, a physical table (2026-12-02, `.agents/TEXTURE_STREAMING_NEXT_PLAN.md` section 17).* What a material row holds is a handle (id 24 bits, generation 8), never a position in the bound array; the id is stable while the texture is held and not scarce (`TextureStore::ids_in_use`). The bound table is `physical_capacity` slots (slot 0 the white fallback); a texture is in it only while it has video memory. Eviction (`evict_unseen`) therefore gives the *physical slot* back as well as the memory, and runs under either pressure: the texture budget, or the table `streaming.texture_slots_warn_percent` full, coldest first. A view that still names an evicted texture revives it by id (the shader writes the word `TEXTURE_DEMAND_VACANT_NAMED` for a named id with no physical slot), and it is bound again in whatever slot is free, with no row touched. The Memory Explorer and the Problems finding show physical slots in use / capacity and ids separately.
  - *Per-group anisotropy (2026-12-02, section 19 of the same plan).* `texture_quality.<group>_anisotropy` (-1 inherit, 1 to 16) is written into the texture's entry as its sampler class (`note_entry_sampler`; no texture loads again, no VRAM). `texture_sampling.anisotropy_method` (`global` default: nothing changes and nothing is read; `gradient`: one 16x sampler, the shared read limits each texture's footprint) says whether the shader follows it. The demand follows anisotropy only with `texture_sampling.anisotropic_demand` (off by default; memory effect not measured; `TEXTURE_STREAMING_PLAN.md` P3-4). `gradient` measured +63 to +83 percent on the synthetic 12-layer pass (over the 5 percent gate; the texture query for the aspect is more than half): an option, not a default.
  - *Tiled residency (2026-12-02, phase E1, section 20 of the same plan).* A group with `<group>_residency = tiled` (default `whole`), and every texture that can be on a device without binding arrays, is held as 128 texel tiles in **one pool of 136 by 136 texel pages per device** (`TilePool`, SceneDB `gpu/tile_pool.rs`; `streaming.texture_tiled_pool_mb`, 64 MB, at most one atlas: 66 MB on 8192 texel devices) plus a page-table texture (4 bytes a tile; 64 KB to start, doubling to 16 MB; none for a project with no tiled texture). The pool is **not in the VRAM budget's accounting** (`shared_textures::totals` does not count it) and is made when the first tiled texture is bound. A tiled texture costs its micro page (18.5 KB BC7: every level of 64 texels and under, pinned) plus the tiles views asked for; the whole texture's CPU cook (decode, mips, BC7) still happens at load and the cooked file is read by byte range for tiles. The Memory Explorer does not list tiled textures yet (they are not in the whole-level registry).
  - *Not done:* the bias still follows native totals, which move only when a texture is published, not when
    scenes close; nothing measures demand yet (the GPU feedback is phase 3); a grow cooks the whole
    requested range (the resident levels are copied, not read, but they are made).
- **`texture_stream_pool_mb` is gone.** It fed SceneDB's tier engine (`configure_tiers`
  with no materializations), which accounts pool ranges and column rows that the
  engine never promotes; no texture is accounted there, so it bounded nothing. A saved
  value is skipped on load and not written again.
- **Textures load coarse first** (`streaming.coarse_texture_size`, default 128), the full cook following nearest-first; both are cooked, cached and budgeted like any texture (the coarse cook is keyed by its size). Binding is budgeted per frame (`streaming.asset_bind_budget_ms`, `asset_bind_max_per_frame`). See `LEVEL_LOADING.md`, "Asset streaming".
- **Prefetch** reaches `bind_mesh_material` through `warm`.
- **Parallel `gpu_assets` hang**: concurrent device creation in tests; every GPU
  test helper takes a `DEVICE_CREATION` mutex.
- **Mesh pools are shared by every scene on a device** (SceneDB#90). The vertex,
  index and skin pools of the static and skeletal mesh components are declared
  `#[gpu(content_id = ..., shared)]`, so SceneDB keeps one buffer per device and
  one range per distinct geometry, counted by the scenes holding it
  (`pulsar_scenedb::gpu::shared_pool`). The GPU report lists
  `scenedb-var-len-pool-"builtin_mesh_vertex"` once per device. Saved per further
  scene showing the same meshes: 32 B a vertex, 4 B an index and 32 B a
  skinned vertex (about 56 B a vertex for a mesh of two triangles a vertex).
  Views over one `SceneDb` already shared one mirror and save nothing. Other
  pools stay per scene.
- **Editor memory with the cook in place is unmeasured**; export a Memory
  Explorer report on the new build.
- **Virtual-geometry meshes keep only a fallback on the GPU** (#2048): once a
  renderer draws a mesh's clusters, its full classic geometry leaves the mesh
  pools and an error-bounded cut of its cluster DAG stands in for it (shadows,
  rays, and the instance until its pages are resident). The bound is the mesh
  asset's (mesh viewer), or the smaller of
  `project.virtual_geometry.fallback_relative_error` (1 % of the radius) and
  `fallback_largest_error` (2 cm where the mesh is placed). All copies together
  stay within `fallback_budget_mb` (256 MiB): over it the length limit doubles
  until they fit (`meshes_component::copy_budget`).
  The Owners view shows each asset's classic, fallback and page bytes.
- **That full geometry is never uploaded** for a mesh that stores its cluster
  data: the asset loads with its fallback and virtual-geometry instances are
  bound to it. A renderer that cannot draw clusters swaps them back.
- **Stored cluster data stays on disk** where the file system streams
  (`virtual_fs::open_read_streams`): memory holds each mesh's tables, and a
  page only while it is uploaded. A pak streams too (`pulsar_content::pak::PakFile`:
  a compressed block at a time, its hash checked when it is read in order to
  its end). A remote or plugin-mounted file is still held whole.
- **Large GPU buffers grow by a quarter**, not by doubling
  (`scenedb_api::gpu::dynamic_buffer::grown_capacity`).
- **A bind group over a material texture table is held in a
  `helio_core::gpu_cache::BindGroupSlot`**, not made per frame or kept in the
  frame cache: on DX12 each takes the table's whole capacity (about 4100) of
  the 1,000,000 shader-visible descriptors.
