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
- Nothing here was run on a GPU. No site except the traced lookup was changed; the table is the work list.

## Sites (paths from the repository root)
| # | Site | What bounds it today | Risk |
|---|---|---|---|
| 1 | `plugins/vendor/bake/vendor/nebula/crates/nebula-light/src/shaders/lightmap.wgsl` (114-152) | `num_meshes` and each mesh's index count: every texel tests every triangle (no BVH), whole lightmap in one dispatch | high (bake only) |
| 2 | `plugins/vendor/fog/feature/shaders/volumetric_fog.wgsl:586`, `:644` | `global_count()`, the number of global media (CPU-side count, no shader clamp) | medium |
| 3 | `plugins/vendor/fog/feature/shaders/volumetric_fog.wgsl:1064` | `count` capped at 64 except when `count > 64`: then it walks `light_count()`, the whole light buffer, per froxel | high |
| 4 | `plugins/vendor/lights/feature/deferred/shaders/deferred_lighting.wgsl:862` | `tile_lights.count`, a list the cull wrote (overflowing tiles keep growing the list; no shader clamp) | high |
| 5 | `plugins/vendor/water/feature/shaders/water_lights.wgsl:19` | `arrayLength(&water_lights)`, the whole buffer, per water pixel | medium |
| 6 | `plugins/vendor/lights/feature/sampler/shaders/light_sampler.wgsl:202`, `:210` | `globals[0]` (all global lights) and `grid_counts[at]` (lights in one grid cell), per sample | high |
| 7 | `plugins/vendor/meshes/feature/impostor/shaders/traced_core.wgsl` `traced_lookup` | **Fixed 2026-12-11**: 512 references and 328 march steps a pixel (`TRACED_MAX_REFS`, `TRACED_PIXEL_STEPS`), counted in `impostors.traced_lookups_cut` | was high |
| 8 | `plugins/vendor/lights/feature/cull/shaders/light_cull.wgsl:162`, `:236` | `light_entity_indices[0]`, every active light, per tile | medium |
| 9 | `plugins/vendor/decals/feature/shaders/decal_collect.wgsl:198` | `(count + 31) / 32` words, `count` capped at 16384 on the CPU side | medium |
| 10 | `plugins/vendor/voxel/feature/shaders/chunk_generate.wgsl:503`, `:560` | the brush list of a chunk job (`end - first`, `brush_count`) | medium |
| 11 | `plugins/vendor/lights/feature/hlfs/shaders/light_grid.wgsl:168`, `plugins/vendor/lights/feature/deferred/shaders/remapped_tiles.wgsl:63` | `live_light_count()` and `active_lights[0]`, strided by 256 and `LANES` lanes | low to medium |
| 12 | `plugins/vendor/meshes/feature/gbuffer/shaders/selection_select.wgsl:60` | `draw.instance_count` per draw, one thread | medium |

Ray query loops (`while rayQueryProceed`) are bounded by the acceleration structure, not by the list above.
Ray fog's (`ray_fog_rays.wgsl`, #2453) caps its candidates at `RAY_FOG_CANDIDATES` (32) and counts the cut
rays (`ray_fog.rays_cut`); `sun_rays.wgsl`, `mesh_rays.wgsl` and `ray_ground.wgsl` cap alpha tests at most,
not candidates.

## Doubts (read, not a finding)
- `plugins/vendor/meshes/feature/vg-cull/shaders/vg_cull.wgsl` (`queue_take`, `wave_plan`): a slot spin and an idle
  spin. **Bounded and counted 2026-12-20** (not run): `VGC_SLOT_SPIN_MAX` and `VGC_IDLE_SPIN_MAX` are generated from
  `helio_pass_vg_cull::{SLOT_SPIN_MAX, IDLE_SPIN_MAX}` (test `the_shader_s_bounds_are_the_rust_constants`), and a wait
  that is cut is counted in `stats_ext::SPIN_CUT`. The cull also keeps a cluster wider than `SW_MAX_CLUSTER_PX` (128 px)
  off the software raster (`stats_ext::SW_TOO_LARGE`), under that raster's own 256 px box cap. Still data-bounded
  there: the compare-exchange retry on workgroup memory (`do_group`; the shared queue has none since 2026-12-22) and `dense_fully_covered`'s tile
  loop (at most the screen's tiles, a cluster).
- `plugins/vendor/meshes/feature/impostor/shaders/bake_trace.wgsl:351`: a bare `loop {}` with a data-dependent exit.
- `plugins/vendor/meshes/feature/vg-raster/shaders/vg_sw_raster.wgsl`: triangle loops over float extents (a huge triangle is one thread's work).
- `plugins/vendor/water/feature/shaders/underwater_fog.wgsl`, `water_surface_shared.wgsl`: loops over lights that lack the `min(.., 8)` the sibling shaders have.
- `plugins/vendor/gi/feature/shaders/gi_gather.wgsl:562`, `:1033`, `plugins/vendor/light2d/feature/radiance-cascades-2d/shaders/rc_scene.wgsl:89`: counts read from buffers.
- the lens table searches under `plugins/vendor/lens`.

## What a fix looks like
Bound the loop in the shader with a constant that the CPU side and a test share (the traced lookup does this with
`reach_tests::the_lookup_s_bounds_are_the_core_shader_s`), count what the bound cut in a stats slot so the cost of the
cap is visible, and prove on a GPU test that a crowded input finishes with bounded work and that an ordinary input is
unchanged (0 differ, 0 cut). Order by risk: 3, 4, 6, 8, 5, 12 first.
