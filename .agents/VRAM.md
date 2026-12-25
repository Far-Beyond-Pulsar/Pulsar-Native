# Video memory: the VRAM tracker and the VRAM Map

Only GPU memory. Process memory (heap, address space, the residency cache) is
`.agents/MEMORY.md` and the Memory Explorer.

## The tracker (`engine_backend::services::vram`)

`vram::snapshot(usage)` returns a `VramSnapshot`, read when a tool asks; nothing
runs per frame.

- **Allocated**: every engine device's allocator report (wgpu): each driver memory
  block and, inside it, each allocation by label, offset and size (`VramDevice`,
  `VramBlock`, `VramAllocation`). Helio, SceneDB, the plugins and the UI all
  allocate through it, so the total is complete.
- **Owner**: stamped on each allocation when it is made, so nothing depends on an
  owner remembering to report.
  - The engine's wgpu (our fork, branch `helio/v31.0.1`) has *allocation owners*
    (`wgpu::wgt::allocation_owner`): a thread-local stack of owner scopes, and every
    buffer, texture and acceleration structure the Vulkan and DX12 backends
    allocate while one is open is named `owner<US>label` in the allocator report.
    `scope` nests (`Helio/shadow`); `root_scope` starts a new path, for a library
    that owns what it allocates whoever called it.
  - **SceneDB** opens `SceneDB` around every buffer and texture it creates
    (`pulsar_scenedb::gpu::vram::owner`, through a hook `request_engine_device`
    installs, so SceneDB itself builds against any wgpu).
  - **Helio** (`helio_core::vram`): building a graph node opens `Helio/<node kind>`,
    and each pass remembers the owner it was built under (`RenderGraph::add_pass`)
    and runs `prepare` and `execute` in it; a scene derivation runs in
    `Helio/<derivation>`; the graph's targets are `Helio/graph targets`; everything
    else the renderer does (its own targets, uploads, the profiler, building the
    renderer) is `Helio`. Owner names are interned once: opening a scope on a frame
    allocates nothing.
  - The renderer host gives each plugin's host part `Renderer host/<name>`; the game
    window's own target is `Game window`.
  - What is made outside every scope is `Unscoped` (the map's toolbar and the game's
    `GPU_MEMORY` line give its total and labels): the places still to give an owner.
    On the Bistro level that is 0.5 MB, all of it wgpu's own internal buffers.
- **Used** (with `usage`): `VramClaim`s, an owner's word that `used` of the
  `capacity` bytes of the allocations labelled `X` hold live data (`None` when it
  cannot tell). `VramSnapshot::name_use` adds up the claims on a label; a claim's
  owner also names an unscoped allocation of its label.
  - SceneDB reports its own pools: every var-len pool a `SceneGpuStore` creates
    joins `pulsar_scenedb::gpu::vram_use` (a weak list), with capacity and live
    elements from the pool's free list. A device-shared pool (mesh geometry,
    SceneDB#90) is listed once, however many scenes hold it.
  - A plugin submits a `VramProviderRegistration { origin, owner, claims }` from its
    root (`pulsar_plugins::registration!`; the engine names no kind). `claims` runs
    about once a second while a tool reads, off the UI and frame threads.

Not reporting use yet (they show allocated, use "not reported"): SceneDB's row
buffers (growable and dirty-tracked columns: capacity is known, live rows are not
reported), Helio's pass buffers, the texture store. Each is one claim in its owner.

## Replaced buffers

A scene buffer that grows is a new `wgpu::Buffer`, and wgpu keeps the old one while anything refers
to it. A pass that sits idle refers to the last one it bound, if it only remakes its bind group when
it runs. On a slice of 2,012 meshes the mesh pools had 9 vertex and 9 index buffers live after the
load, 5.2 GB for 1.2 GB of geometry. The count is from the allocator; that idle ray passes held them
comes from reading the code.

- **The notice.** SceneDB calls every hook of `pulsar_scenedb::gpu::on_buffer_replaced` with the old
  buffer before it lets go of it. The engine passes it to
  `helio_core::gpu_cache::release_replaced_buffer`, which drops the bind groups over that buffer in
  every `GpuCache` and `BindGroupSlot` of the process, whether their owner draws or not. Nothing is
  destroyed: work already submitted, and a group somebody still holds, stay valid.
- **The rule.** A bind group over a scene buffer that outlives its frame is held in a `GpuCache` or a
  `BindGroupSlot`, never in a field of its own. A cache key that only has to tell whether a buffer is
  the same one holds its identity, not the buffer: `helio_core::acceleration` kept the vertex and
  index pool each ray structure was built from in its key, for as long as the structure lived.
- **The check.** `services::render_runtimes::replaced_pools` counts a pool's live buffers in the
  allocator report 5 s after a growth. More than one is a finding ("Video memory is held by old
  buffers of a pool that grew", `.agents/PROBLEMS.md`). It names the pool, not the holder: wgpu does
  not say who holds a buffer.
- **Fewer growths.** `VarLenGpuPool::expect(n)` says how many elements are still to come; the next
  growth makes room for them at once. Nothing is allocated by saying it.
  `meshes_component::expected_geometry` says it for a level's meshes, from the headers of their files
  and of their stored fallback cuts. A fallback that was never cut has no known size, so the first
  load of a level still grows in steps.

Open: a renderer thread that resolved the old buffer just before another thread's growth can make a
group over it after the notice. If it then goes idle, it keeps that buffer; the check shows it.

## Driver blocks

What an allocator report reserves and does not allocate is free space in the driver blocks resources
share. A block goes back to the driver when nothing is left in it, so what a load makes and drops
(old pool buffers, staging, textures before their budget) leaves large blocks around, partly empty.
**Video Memory Blocks** (`memory_blocks`, Renderer Device settings, after a restart) is how much is
taken at a time: Small (16 MiB, doubling to 64 MiB; system memory half of that) by default, or Large
(128 to 256 MiB). `PULSAR_MEMORY_BLOCKS=small` or `large` picks for one run of the editor and saves
nothing. A resource above the block size gets memory of its own size either way. The MCP
tool `memory_heap` with `report` lists, by block size, how many there are and what is unused in them.

## A budget for ray structures (design note, not built)

The slice holds 891 MiB of compacted BLASes, one per mesh geometry in the ray-traced scene, for as
long as the mesh is in the level. A larger level grows this without a limit. The design:

- One budget in MiB over all BLASes of a device, a setting; unset keeps today's behaviour.
- Above it, the structures that matter least leave first, ordered by the bounding sphere's angular
  size from the nearest camera, not by plain distance: a far mountain matters more to reflections and
  shadows than a near pebble. A band between leaving and returning stops flicker at the edge.
- An instance whose BLAS left is left out of the TLAS. Its reflection falls back to screen space and
  the GI cache; its traced shadow is lost, so what casts a shadow into view needs a larger weight.
- A rebuild on return is bounded per frame by triangles, as builds during a load are.
- To decide first: what a missing caster looks like next to one that is there. Measure on the slice
  before choosing a default.

## The VRAM Map (`crates/editor/ui_vram_map`)

A window of its own (Tools menu and status bar, "VRAM Map"). A squarified treemap
(Bruls, Huizing and van Wijk) of the snapshot, refreshed every second:

- **By owner**: device, the owner path (`Helio` › `shadow`), label, then each
  allocation when a label has several. "Free in driver blocks" is the memory the
  process holds that no allocation covers.
- **By block**: each driver memory block, its allocations and free gaps in address
  order as a strip treemap (Bederson, Shneiderman and Wattenberg: reading order,
  near-square boxes): the physical layout, fragmentation visible.
- A box's area is its allocated bytes; its hue is its owner path's first part. A
  leaf's full colour, from the bottom up, is the share its owner reports live; the
  pale rest is allocated and unused. A box with no report is drawn in its full
  colour; the hover line says "use not reported".
- Wheel zooms around the pointer, drag pans, double-click frames a box's group,
  Fit resets. "Usage tracking" off reads only the allocator reports.

The built game logs the same snapshot with `PULSAR_FRAME_STATS` (`GPU_MEMORY`
lines: by owner, the largest by owner and label, and the unscoped labels;
`.agents/GAME_PERFORMANCE_LOG.md`, round 5).
