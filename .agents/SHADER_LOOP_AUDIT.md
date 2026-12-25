# WGSL loop audit: loops whose trip count the data decides (2026-12-11)

Why: a GPU thread that walks a list of unbounded length can run for seconds and the driver resets the device
(Windows TDR, DXGI `0x887A0005`, then `scene_liveness.rs` panics on the destroyed readback buffer). The showcase level and
the Clade-on `forest_ref_layout` both died this way when the impostor atlases became resident; the traced shadow
lookup was the first loop fixed (`MESH_IMPOSTOR_PLAN.md`, "Traced shadow lookup bound"). Whether it is the cause of
that loss is not yet confirmed.

## Method and limits
- Static reading, not measurement. A pattern search found 412 candidate loops (`for`, `while`, `loop`) in the
  `.wgsl` files under `crates/` and `plugins/`; those whose bound is a buffer length, a buffer-read count or a
  data-dependent exit were read for what limits the trip count. The 412-line candidate list was a scratch file and is
  not kept; rerun the search to rebuild it. The sites below were re-read at the quoted lines on 2026-12-11, but the
  "what bounds it" and risk columns are a reading of the loop and its neighbours, not a trace of the CPU writers.
- A loop is listed when its bound is a buffer length, a count read from a buffer or a data-dependent exit and nothing
  caps it. "Risk" is how far that count can grow in a real scene, by reading: high = the count scales with scene
  size and a heavy body runs per item; medium = a cap exists on the CPU side but the shader does not check it;
  low = the count is small by construction.
- Nothing here was run on a GPU. The table says which sites are bounded and which are left, and why.

## Sites (paths from the repository root)

Status as of 2026-12-22 (nothing run on a GPU). Several sites named on 2026-12-11 no longer exist: the lights' tiled
culling and the deferred tile lists became the z-binned light list, and the water, sampler and HLFS shaders of rows 5,
6 and 11 were replaced.

| # | Site | State |
|---|---|---|
| 1 | `plugins/vendor/bake/vendor/nebula/crates/nebula-light/src/shaders/lightmap.wgsl` | **Open** (bake only). Every texel tests every triangle in one dispatch; any bound drops geometry from the bake. The fix is a BVH or a dispatch split, not a constant |
| 2 | `plugins/vendor/fog/feature/shaders/volumetric_fog.wgsl`, `global_count()` / `local_count()` past 64 | **Open**, left. More than 64 media scans every entity row; rows are indexed by entity, so a row cap would drop real media. Fixing it needs complete compact lists, as the lights have |
| 3 | same file, `cs_inject` with an overflowing cluster | **Bounded**: `FOG_MAX_FROXEL_LIGHTS` (4096) fog lights a froxel, shared with Rust; a longer list is read back and reported as a warning in the Problems panel |
| 4 | the z-binned light list (`plugins/vendor/lights/api/src/shaders/light_zbins.wgsl`), read by deferred, forward, particle and water lighting | **Bounded by the light count**, which the culler caps at `LIGHT_ZBIN_MAX_LOCAL` (65536); the header now clamps every count the readers loop over to that and to `LIGHT_ZBIN_DIR_CAPACITY`. No smaller bound keeps the image: a tile may really hold that many lights |
| 4b | `deferred_lighting.wgsl`, the Shadow Heatmap view (debug mode 10): every light row, each with a shadow lookup and a contact march | **Bounded** (#2263): `SHADOW_HEAT_MAX_LIGHTS` (4096) live local lights and `SHADOW_HEAT_MAX_CASTERS` (256) shadow casters a pixel, over the z-bin lists; a pixel that was cut is tinted magenta |
| 5 | water lights | Gone: the water surface reads the z-binned list (row 4) |
| 6 | the light sampler's global and grid lists | Gone: the sampler walks the light tree. `light_rays.wgsl` stops a walk at 4096 nodes (uncounted) |
| 7 | `plugins/vendor/meshes/feature/impostor/shaders/traced_core.wgsl` `traced_lookup` | **Bounded 2026-12-11**: 512 references and 328 march steps a pixel (`TRACED_MAX_REFS`, `TRACED_PIXEL_STEPS`), counted in `impostors.traced_lookups_cut` |
| 8 | the tiled light cull | Gone: `light_zbin.wgsl` dispatches one thread a light, and its loops are over z-bins (64) and screen tiles |
| 9 | `plugins/vendor/decals/feature/shaders/decal_collect.wgsl` | Already bounded: the mask holds `MAX_DECAL_LIMIT` rows and the count is clamped to it (now tested). A pixel passes over its tile's list once whatever the sort orders; the orders are sorted once a frame (`cs_sort_*`), no thread looping over more than 512 bins or rows |
| 10 | `plugins/vendor/voxel/feature/shaders/chunk_generate.wgsl`, a chunk job's brush list | **Open**, left. The list is every unbaked brush touching the chunk; cutting it changes the terrain. A bound needs the CPU to split or bake a chunk's list |
| 11 | HLFS light grid, remapped tiles | Gone |
| 12 | `plugins/vendor/meshes/feature/gbuffer/shaders/selection_select.wgsl` | **Bounded**: a draw's instance walk ends at the instance slot table, past which nothing is selected |
| 13 | `plugins/vendor/materials/api/shaders/material_parallax.wgsl`, the parallax occlusion march | **Bounded**: one step per two pixels of shift, at most `MATERIAL_PARALLAX_STEPS` (the setting `texture_sampling.parallax_steps`, at most 128; test `the_march_is_bounded_by_the_cap`) |

Ray query loops (`while rayQueryProceed`) are bounded by the acceleration structure, not by the list above.
Ray fog's (#2453) go through the meshes' `ray_occlusion.wgsl`, which caps candidates at `MESH_RAY_CANDIDATES`
(1024); the fog counts the cut rays (`ray_fog.rays_cut`). `sun_rays.wgsl`, `mesh_rays.wgsl` and `ray_ground.wgsl` cap alpha tests at most,
not candidates.

## Doubts (read, not a finding)
- `plugins/vendor/meshes/feature/vg-cull/shaders/vg_cull.wgsl` (`wave_plan`): the waits for work and for a taken queue
  slot to be written. **Bounded and counted**: each is a whole wave with its barriers, and a workgroup does at most
  `helio_pass_vg_cull::WAVE_MAX` (2^15) waves in a dispatch, working or idle (test
  `the_shader_s_bounds_are_the_rust_constants`), under a second at the latencies `reference::traversal_ceiling_us`
  assumes (assumed, not measured). The spin on one slot (`SLOT_SPIN_MAX`) is gone since 2026-12-24. A cut is counted in
  `stats_ext::SPIN_CUT` and logged once, and both queues are cleared, or the next frames would read its leftover jobs.
  The cull also keeps a cluster with an edge that can cover more than `SW_MAX_EDGE_PX` (128 px) off the software raster
  (`stats_ext::SW_TOO_LARGE`), under that raster's own 256 px box cap. Still data-bounded
  there: the compare-exchange retry on workgroup memory (`do_group`; the shared queue has none since 2026-12-22).
- `plugins/vendor/meshes/feature/impostor/shaders/bake_trace.wgsl:351`: a bare `loop {}` with a data-dependent exit.
- `plugins/vendor/meshes/feature/vg-raster/shaders/vg_sw_raster.wgsl`: triangle loops over float extents (a huge triangle is one thread's work).
- `plugins/vendor/water`: every loop over the volume rows stops at `WATER_MAX_VOLUMES` (`water_volume.wgsl`, Plugin_Water#19). They never looped over lights; water lighting reads the z-binned list (row 4).
- `plugins/vendor/gi/feature/shaders/gi_gather.wgsl:562`, `:1033`, `plugins/vendor/light2d/feature/radiance-cascades-2d/shaders/rc_scene.wgsl:89`: counts read from buffers.
- the lens table searches under `plugins/vendor/lens`.

## What a fix looks like
Bound the loop in the shader with a constant that the CPU side and a test share (the traced lookup does this with
`reach_tests::the_lookup_s_bounds_are_the_core_shader_s`), count or report what the bound cut so the cost of the cap
is visible, and prove on a GPU test that a crowded input finishes with bounded work and that an ordinary input is
unchanged (0 differ, 0 cut). The bounds added 2026-12-22 have CPU tests only.
