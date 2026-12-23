# Large static mesh culling plan (terrain first)

Status: tiling built 2026-12-19, not yet compiled or run; see "As built" at the end. The plan is from 2026-12-11. Read-only investigation; no GPU was run for it, so every number marked
"estimate" is arithmetic from the code and from the measurements below, not a measurement.

Measured by the user (forest_ref_layout in the editor, 4090, clocks throttled): frame GPU-bound at about 31 ms; GBuffer
6.4 ms; the level draws 32.6 M "vertices" a frame from 2 mesh draws, `terrain_ref_bank.mesh` (205 MB) and
`terrain_ref_far_bank.mesh` (125 MB), one instance each, always in view, `meshes.batches_frustum_culled` 0.
Goal: stop drawing what cannot be seen, with no change of look, at the least time and memory, generic for any large
static mesh (no terrain or species knowledge in core). Target: 140 fps at 3440x1440 on a 4090 (7.1 ms a frame).

Note on the number: `STAT_VERTICES` is `index_count * instances` (`indirect_dispatch.wgsl:296`), so 32.6 M is indices:
**10.9 M triangles** a frame (inner mesh about 7.0 M, far ring 3.9 M, the latter from FOLIAGE_STORED_PLAN section 4:
1.96 M vertices, 3.91 M triangles, 126 MB).

## 1. How it is authored and drawn today

**Authoring.** The terrain is not authored in the editor. The bench tool `ref_layout terrain` (FOLIAGE_STORED_PLAN.md
lines 1525-1540, 2813-2820, 3050) writes a graded heightfield grid (3 m cells within 2 km growing to 200 m out to
+-60 km; inner mesh +-11.9 km, far ring beyond, same grid lines) straight into a native `.mesh` (`PMSH`), one
section, one material slot, uv1 carrying altitude and bank nearness. The level has one object with one
`StaticMeshComponent` per mesh ("Ground", "Far land"). Nothing tiles it.

**File and load.** `plugins/vendor/meshes/component/src/mesh_cache.rs`: `PMSH` v5 = header, `PackedVertex` array (32 B
on the GPU, `api/src/asset_types.rs:21`), `u32` indices, section list (`MeshSection { first_index, index_count,
material_slot }`, line 99), material slots, one local bounds box (`MeshLocalBounds`, v5, line 147). No per-section
bounds exist. The loader (`mesh_files.rs::load_mesh_upload`) publishes the geometry into SceneDB's shared interned
vertex and index pools (`MESH_VERTICES`/`MESH_INDICES`, `api/src/rows.rs:8-13`), keyed by content id.

**Rows.** `components/static_mesh_draw.rs:46-125`: `StaticMeshDraw::of` makes one `MeshSectionDraw` (16 B: first_index,
index_count, material_slot, pad) per section and ONE local bounding sphere per instance (`bounds_local`, from
`local_bounding_sphere_from_bounds`, `static_mesh_component.rs:1634`). The scene join
(`feature/object-batch/shaders/scene_join_meshes.wgsl:143-200`) writes one `StaticObjectRow` per (instance, section)
and gives EVERY section the instance's sphere (`mesh_bounds[row]`, line 143-146). The moved-object join
(`scene_join_moved.wgsl:100-115`) and the authored LOD patch (`authored_lod_apply.wgsl:110-120`) also write the
instance sphere into `object.bounds`.

**Batching and culling.** `object_batch.wgsl` sorts rows, makes one draw group per run of the same (geometry,
material) (`cs_build_draw_calls`), and builds each row's AABB as the sphere's box (`object_batch.wgsl:307-315`:
"Conservative world AABB: the bounding sphere's box"). `indirect_dispatch.wgsl:201-316`: one workgroup per draw group,
64 lanes test the group's instances (frustum AABB/sphere, impostor hand-off, sub-pixel gate), compact survivors and
write `DrawIndexedIndirect`; a group with no survivor is `STAT_BATCHES_FRUSTUM_CULLED`. `occlusion_cull.wgsl:268-324`
re-tests survivors against the previous frame's Hi-Z (sphere, interval projection, four taps) and the baked PVS.
`gbuffer/src/lib.rs:1217` draws the lot with one `multi_draw_indexed_indirect`. Shadows cull the casters per face
(`feature/shadow/src/caster_cull.rs`, `caster_cull.wgsl`) from the same rows.

**Why nothing is culled.** The terrain's one row has a sphere that spans the world; the camera is inside it and
the sphere's box always intersects the frustum. All cull stages are per row, so one row is all or nothing. The
`INSTANCE_FLAG_ALWAYS_VISIBLE` doc (`api/src/draw.rs:30-42`) already says it: "the real answer is almost always to
split the geometry into pieces whose bounding spheres are tight." Nothing sets that flag for the terrain; it is the
sphere, not a flag. The flag is not the fix.

**Consequence worth stating.** The machinery for per-piece culling (frustum, Hi-Z, PVS, sub-pixel gate, shadow caster
cull) exists and is correct. The only missing thing is a row whose sphere is the piece's, i.e. a per-section bound.

## 2. Options

Costs are for the forest stations. Estimates use: 3440x1440, vertical FOV about 60 deg gives a horizontal FOV of about
108 deg, so a level-ground view sees about 30% of the azimuth; terrain triangle mass is roughly radial around the map
centre (graded grid), so a frustum keeps about 30-35% of the triangles at the floor and canopy stations and more at the
aerial and high stations (about 50-60%, estimate). Tile granularity adds a ring of edge tiles (about +10-20% at 32k
triangles a tile, estimate). The real fractions come from Phase 0, not from this paragraph.

### (a) Tiles as sections of the same mesh, per-section bounds (recommended)

What changes:
- **Cook (new, in `meshes_component`, an `AssetPreparer` job):** partition a large mesh's triangles into spatial tiles
  by a k-d split on triangle centroids (target at most N triangles a tile, stop splitting below a minimum extent of
  mesh diameter / 256, so the graded far grid does not make a 36 km tile of 200 m cells). Reorder the index buffer so
  each tile is a contiguous range, reorder the vertices by first use (vertex fetch locality, and a tile touches a
  contiguous vertex range), write each tile as a `MeshSection` with the same `material_slot`, plus the tile's local
  bounding sphere. Triangles and vertex data are untouched: same count, same positions, no duplicated vertex, so
  **GPU memory is unchanged** (about 175 MB of vertices plus 130 MB of indices for the two meshes) and the table is a
  few KB.
- **Format:** `PMSH` v6: `MeshSection` gains `bounds: [f32; 4]` (zero radius = use the mesh's sphere, so old files and
  hand-authored sections read as before). Sections already exist in v3+, and extra sections of one slot cost nothing
  to materials (override is per slot).
- **Loader and rows:** `MeshSectionDraw` 16 B -> 32 B (adds the sphere); the three WGSL writers of `object.bounds`
  (`scene_join_meshes.wgsl`, `scene_join_moved.wgsl`, `authored_lod_apply.wgsl`) use the section's sphere through the
  instance transform instead of `mesh_bounds[row]`; `MESH_SECTION_ROW_BYTES` 16 -> 32
  (`object-batch/src/scene_join.rs:54`). Layout tests (`api/tests/wgsl_rows.rs`, `same_layout!`) move with it.
  `owned_geometry_host.rs::section_sphere` (a CPU copy of exactly this) is deleted; it reads the stored sphere.
- **The level's single instance stays one instance.** One `StaticMeshComponent`, one object; the section list
  expands it into about 200 to 400 rows (estimate: 11 M triangles / 32k). Authoring, picking, foliage ground sampling
  (CPU BVH `mesh_spatial.rs` keys on vertices and indices, not sections) are unaffected.
- **Draw cost:** each tile is its own draw group (distinct geometry range): about 300 groups, one workgroup each in
  `indirect_dispatch`, about 300 indirect records in the one multi-draw. The radix sort grows by the same number of
  rows. All negligible next to 10.9 M triangles (estimate under 0.05 ms; unmeasured).
- **LOD interplay:** `authored_lod_apply.wgsl:98` requires equal section counts between the base and a variant, so a
  tiled mesh used by a `LODComponent` falls back to its base (inert, safe). The preparer does not tile a mesh whose
  settings ask for virtual geometry or an impostor (they have their own culling).
- **Impostor interplay:** none; a tiled mesh with no impostor setting never reaches the impostor path.
- **Cook cost:** k-d partition plus two permutations of 11 M triangles: seconds on one core (estimate), once, on the
  preparation thread; the file is rewritten once (about 330 MB; the original goes to `.pulsar/trash/` as convert-in-place
  imports already do, bounded by the disk budget). **Content id changes** (it hashes vertices and indices in order).
- Expected triangles drawn: floor/canopy about 3.5-4.5 M of 10.9 M (frustum, edge tiles included); aerial/high 6-7 M;
  with Hi-Z removing tiles behind ridges and the canopy's depth a further 0-30% (estimate, depends on the previous
  frame's depth).
- GPU ms saved (GBuffer 6.4 ms, assuming the terrain is most of it and the pass is vertex/raster bound): about 2.5-4.5
  ms at floor/canopy, 1.5-3 ms at aerial/high. **If the pass is fragment bound (115-node material on the visible
  pixels) the saving is smaller, since the visible pixels do not change;** which one it is must be measured in
  Phase 0. Shadow passes that draw the terrain (if it casts) gain the same way per face (unmeasured).
- CPU: zero per frame (all GPU-driven, as today). Memory: +0 on the GPU.
- Look: **cannot change** for the frustum part: culling is conservative (sphere test of a sphere that contains the
  tile), triangles are the same, and the shared edge rasterisation rule keeps abutting tiles watertight because
  vertices are bit-identical. The Hi-Z part is the existing temporal test and carries its existing disocclusion
  behaviour (a tile can appear one frame late after a fast turn); gate it with an A/B, Hi-Z on and off.
- Risk: low. The sphere of a flat wide tile is much larger than the tile (radius = half diagonal), so the frustum
  test over-keeps a ring of tiles and the Hi-Z test almost never rejects them; Phase 4 fixes that with an AABB.

### (b) Per-cluster culling through virtual geometry, opt-in per mesh

The VG path culls 128-triangle-class clusters on the GPU (`feature/vg-cull`), which is the finest culling available
(about 1.05x of the visible triangles, estimate). Why it is the wrong tool here:
- **Look can change.** VG draws a cut of a simplification DAG at 1 px tolerance (`.agents/VG_SHAPE_FIDELITY.md`):
  silhouettes keep IoU >= 0.989 on every class tried, but the shading term charges attribute (uv, normal) slide, and
  this terrain's uv1 carries altitude, water depth and bank nearness that the 115-node material reads per vertex
  (FOLIAGE_STORED_PLAN.md 2813, 3050). Meshes that are uv-heavy "simplified little or not at all", and the
  fidelity doc's numbers (normal p95 error 11-20 deg at far range, flat regions collapsing across the colour
  transitions) are exactly what a heightfield would meet. Not measured on a heightfield. VG already breaks on trees;
  a heightfield is a different failure, not a safe case.
- **Memory.** A `.vgeo` is about 58 B/triangle (hazel: 52 MB for 891 k triangles); 10.9 M triangles is about 630 MB of
  cooked file and streamed pages, plus the classic fallback kept on the GPU (`vg_fallback_error`; at most 2 cm off by default, within the copies' budget): more than the
  305 MB the classic buffers use today. Build time of a 10.9 M triangle DAG is unmeasured (jobs run one at a time,
  ASSET_PREPARATION.md "Open").
- **Little to gain from the LOD half.** The grid is already graded (3 m cells within 2 km: at 500 m a cell is about 7
  px, at 2 km about 2 px at 1440p, estimate), so there are no sub-pixel triangles to remove near the camera and the
  far ring is already coarse. What VG would buy is the culling, and (a) gets most of it for free.
- GPU: cull plus visibility raster plus shade pass on 85 k clusters, order 0.3-0.8 ms (estimate, no source); CPU none;
  Hi-Z already per cluster there.
- Verdict: keep as the answer for meshes that need real LOD (trees, rocks, kit pieces), not for this.

### (c) Sub-range draws with CPU-side tile bounds inside one mesh

Same data as (a) (tile ranges plus bounds) but culled on the CPU each frame and drawn as sub-range indirect draws.
The row model already IS "sub-range draws with their own bounds and their own cull": a section row. (c) would add a
second path that duplicates the join, the sort and the cull, a per-frame CPU pass over tiles (cheap, microseconds, but
against the rule "per-frame work on the CPU scans" and not usable by shadows, Hi-Z or portals), and a CPU/GPU
disagreement about visibility (readbacks are 2 or more frames late, `draw_segments.rs` header). Rejected: strictly
worse than (a), same memory.

### (d) Hierarchical and occlusion culling (prior art, and what applies)

- **Chunked LOD**: a quadtree of preprocessed terrain chunks, each with a bounding volume, selected per frame
  (Ulrich, SIGGRAPH 2002, <https://tulrich.com/geekstuff/chunklod.html>, not opened here). (a) is its culling half,
  without its per-chunk LOD (the LOD half changes the look and needs a seam fix; separate decision, not proposed).
- **Geometry clipmaps**: nested regular grids centred on the viewer, a small constant triangle count regardless of
  terrain size (Losasso and Hoppe, 2004, <https://www.hhoppe.com/geomclipmap.pdf>; GPU version
  <https://developer.nvidia.com/gpugems/GPUGems2/gpugems2_chapter02.html>). Needs the terrain as a heightmap, not a
  mesh; uniform detail; a different asset kind. Not applicable to "any large static mesh".
- **Distance-dependent continuous LOD on a quadtree** (Strugar, CDLOD,
  <https://github.com/fstrugar/CDLOD/blob/master/cdlod_paper_latest.pdf>, link from search, not opened): morphing between
  levels; same remark as chunked LOD.
- **GPU-driven pipelines**: instance cull, then cluster chunks, then cluster cull with a hierarchical depth buffer from
  the best occluders, drawn by indirect draws (Haar and Aaltonen, SIGGRAPH 2015,
  <https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf>). Ours has
  the instance stage and Hi-Z; (a) feeds it pieces of the right size. Their cluster stage is (b)'s.
- **Two-pass Hi-Z** (re-test the previous frame's culled set against the current depth, to remove temporal disocclusion
  error): our Hi-Z is a single temporal test (`occlusion_cull.wgsl` header). A second pass would remove the
  late-appearing tile risk above; not needed for the frustum win, a candidate later.
- Occlusion value for terrain: ridges and the canopy are the occluders; flat terrain seen from a floor station in a
  forest is mostly occluded only at its far end where cells are already coarse (estimate). Hi-Z comes with (a) for free
  and its saving is the 0-30% above.

## 3. Recommendation

**(a): cook large static meshes into spatial tile sections with per-section bounds.** Fastest to the goal, zero
extra GPU memory, zero per-frame CPU, no look change for the frustum part, reuses every existing cull stage
(frustum, Hi-Z, PVS, sub-pixel gate, shadow caster cull), and generic: it is a property of a mesh (many triangles, a
large extent), names no kind, and reads no species or terrain data. It also deletes a copy (`section_sphere` in
`owned_geometry_host.rs`). Expected: about 2.5-4.5 ms of GBuffer at the forest floor and canopy views, 1.5-3 ms at
the aerial views, and a smaller shadow saving.

Be honest about the budget: 31 ms to 7.1 ms is a 4x gap. This removes at most about 10-15% of the frame at the
measured stations. The rest of the gap is elsewhere (the other 24 ms) and needs its own profile.

### Phases and gates

| Phase | Work | Gate |
|---|---|---|
| P0 measure (no engine change) | (1) Offline tool over the bench `.mesh` and `bench\cameras\forest_ref_layout.json`: per station, triangles kept by a frustum test of k-d tiles of 16k/32k/64k/128k triangles; pick the default from the curve (draw groups against saved triangles). (2) The cheap real A/B before any engine code: have `ref_layout` write the terrain as N separate objects (N meshes of one tile each, no engine change) and read GBuffer, `meshes.*` and total GPU ms over the engine MCP at the six stations, alternating A and B, twice. This answers "vertex bound or fragment bound" and the true saving. | Saving at least 1.5 ms of GBuffer at the floor station, else stop and look at the fragment cost |
| P1 format, cook, loader | `PMSH` v7 (v6 is the mappable layout) `MeshSection.bounds`; `mesh_tiling.rs` (k-d split, index and vertex reorder); an `AssetPreparer` job (`meshes_plugin`, `prepare` feature, key = content id + options) that rewrites a large mesh in place and trashes the original; project settings (`tile_triangles`, `min_extent_fraction`, `min_triangles_to_tile`: settings, no env vars); disk budget for the trash. Tests: tiles are an exact permutation of the source triangles; vertex positions and attributes identical after the remap; every tile's sphere contains all its triangles; deterministic output; v5 files read unchanged; a tiled file is not tiled again. | `cargo test -p meshes_component`; `cargo test -p one_owner`; the test below is bit-exact on CPU |
| P2 rows (WGSL window) | `MeshSectionDraw` 32 B, `MESH_SECTION_ROW_BYTES`, the three WGSL writers, layout tests, delete `section_sphere` | See "WGSL window" below |
| P3 verify | New regression case in the meshes plugin (`plugins/vendor/meshes/regression/cases.toml`; the suite has gi and voxel cases only today): a generated large graded heightfield, untiled against tiled, fixed cameras at floor, canopy, aerial and a frustum-edge pose; Hi-Z on and off. Add the real forest station as a manual A/B (images first, per the review habit). | Frames identical (max abs difference 0 on a deterministic frame; at the TSR noise floor otherwise) for tiled against untiled; `meshes.batches_frustum_culled` greater than 0 and drawn indices drop as predicted; GBuffer ms down; no new findings; `just arch`; pins |
| P4 tighter bounds (optional, measure first) | Carry a true local AABB per section (rows 48 B) so the frustum test and Hi-Z use the box, not the sphere's box (`object_batch.wgsl:307`). Only if P3 shows the edge-tile ring or missing occlusion matters | A/B ms |
| P5 later, a separate decision | Two-pass Hi-Z; per-tile LOD (index buffers of coarser cells per tile, chunked-LOD style) which changes the look and needs seam handling | Not part of this plan |

### WGSL window and 4090 smoke

Shader files that change: `feature/object-batch/shaders/scene_join_meshes.wgsl`, `scene_join_moved.wgsl`,
`component/src/authored_lod_apply.wgsl` (and, if P4 happens, `object_batch.wgsl`). Per the standing rule they are
validated (naga) before a user can build, and the 4090 editor smoke runs BEFORE they enter an included file: load the
forest, read all six stations, check nothing disappears (the failure of a wrong sphere is invisible geometry, the
signature in the `indirect_dispatch.wgsl:238-247` comment) and run the cull stats. The moved join is the dangerous
one: if it keeps writing the mesh sphere, moving a tiled mesh silently un-tightens every tile. The test for it is a
tiled mesh moved by transform with a sphere test of every row.

Design, AAA comparison, Deleted, Verified for the eventual change: Design above; comparison is the chunk and cluster
culling of the prior art (section 2d), ours without the per-chunk LOD; Deleted: `section_sphere` in
`owned_geometry_host.rs`; Verified: nothing yet.

## 4. Unverified

- The visible-triangle fractions per station (every fraction above is arithmetic on the FOV); the real curve is P0.
- Whether the GBuffer is vertex/raster bound or fragment bound on the terrain (decides 1.5 versus 4.5 ms); the
  6.4 ms may include other draws (foliage, impostors), the stat counts only the two mesh draws.
- Whether the terrain casts shadows and what the shadow passes and the ray scene (`host/ray_tracing.rs`: is one
  acceleration structure built per mesh or per section? 300 would be a cost) pay for it.
- Anything that keys on the mesh's content id (stored foliage's ground, impostor or VG sidecars, scene directory)
  breaks when the cook reorders the geometry once; none found for the terrain, not searched for in the foliage plugin.
- Whether an `AssetPreparer` rewriting the authored file in place is acceptable against a sidecar of the reordered
  geometry (330 MB more on disk but source untouched); the plan picks in place with trash, as import does.
- k-d partition time on 11 M triangles, the draw-group cost of 300 tiles (sort, indirect dispatch workgroups),
  and the actual default tile size.
- That `multi_draw_indexed_indirect_count` (`object-batch/src/lib.rs:518`) is available on the user's adapter, and the
  fixed-capacity path costs of empty records otherwise.
- VG's behaviour on a heightfield (fidelity, build time, memory): estimated from hazel only.
- The Hi-Z test's disocclusion behaviour on terrain tiles at fast camera motion.
- Source links in section 2d were taken from search results; only the geometry clipmaps and GPU Gems pages were seen in
  results, the others are the authors' published locations and were not opened.

## As built (2026-12-19)

Load-time tiling, not a new `PMSH` version: the file and the import are unchanged.

- `meshes_component::mesh_tiling`: a k-d split of each section's triangles on the asset worker; indices by tile,
  vertices by first use; one bounding sphere a tile. Not for virtual-geometry or impostor meshes.
- A tiled geometry has its own key (content id and tile options), so pools, BVH and BLAS never mix the two orders.
- `MeshSectionDraw` is 32 bytes: the section's sphere (zero radius: the instance's). Both scene joins read it.
- `INSTANCE_FLAG_NO_OCCLUSION`: tiles skip the Hi-Z test unless `mesh_tiles.occlusion_test` is on.
- Settings group `mesh_tiles`: `enabled` (on), `min_triangles` (500k), `min_extent` (500 m), `tile_triangles`
  (32k), `occlusion_test` (off). Read at load: a change applies when the mesh loads again.
- An `LODComponent`'s authored levels do not apply to a tiled mesh (section counts differ): it keeps its own geometry.

Open: the A/B image comparison, GPU times with tiles on and off, the shadow casters' draw count, load time added.
