# VG shape fidelity

Measured on the CPU; the GPU A/B (VG on vs off, same mesh) is not run (the engine test build was blocked).
Harness: `plugins/vendor/meshes/vg/build/tests/shape_fidelity.rs`. It rasterizes the DAG cut at tau 1 px against the full
mesh from near, mid and far cameras (768 px high, 2x supersampled) and reports silhouette IoU, area, depth RMS and normal
error. Ignored diagnostics: `cpu_ab_real_meshes` (`VGFIX_MESHES="name=path.mesh;..."`), `cpu_ab_synthetic`, `dag_levels`;
`VGFIX_CPU_OUT=<dir>` writes labelled sheets: `<mesh>_<camera>_cut-left_full-right.png` and
`<mesh>_<camera>_debug_clusters-error-trisize-diff.png` (cluster colouring, cut error in pixels, triangle size in pixels with
green about one pixel, coverage/normal difference). Regression gate (not ignored):
`synthetic_shapes_keep_silhouette_and_simplify`. Images are never committed.

## Findings
- Geometry was never the failure: at tau 1 px every class keeps its silhouette (IoU >= 0.989).
- The stored error was. Each group's error is the max of its position error and a shading term (normal tilt, uv slide), and the
  shading term ran up to 100x the position error, sometimes past the object's radius (hazel roots 41 radii). Meshes with flat
  normals per face (architecture kits) and uv-heavy meshes simplified little or not at all, and the root LODs of trees were unusable.
- Merged leaf cards took one member's attributes unscaled (far leaves with wrong normals).

## Changes (cook revision 14)
1. `deviation.rs::measure`: the shading error is the 99th percentile of the per-sample errors, bounded by
   `4 x position error + a quarter mean edge` (`SHADING_PERCENTILE_PERCENT` 99, `SHADING_GAIN` 4; a first version used 95, see "Small-object regressions"). Appearance refines the geometric
   bound but cannot disable the level of detail.
2. `simplify.rs::merge_cards`: the member nearest the cell centroid stays as a real leaf (own vertices, uv, normals), enlarged to
   the cell's area; the card target counts cards by mean triangle count.

## Numbers (cut triangles / source, IoU), tau 1 px, before then after
| mesh | mid | far |
|---|---|---|
| rock (proc, 82k) | 72924 -> 40920, 1.0000 -> 0.9997 | 70940 -> 3538, 1.0000 -> 0.9959 |
| horse (22k) | 13466 -> 7694, 0.9987 -> 0.9953 | 5588 -> 3106, 0.9886 -> 0.9846 |
| Sponza arch (63k) | 24405 -> 12307, 0.9997 -> 0.9987 | 12983 -> 11005, 1.0000 -> 1.0000 |
| Sponza column (28k) | 11404 -> 5102, 0.9997 -> 0.9993 | 6612 -> 1058, 0.9988 -> 0.9964 |
| holed box (49k, synthetic) | 24570 -> 8000, 1.0000 | 18166 -> 5516, 1.0000 |
| thin plate with window (34k, synthetic) | 12562 -> 1576, 1.0000 | 1576, 1.0000 |
| hazel tree (891k) | 563705 -> 570447, 0.9947 -> 0.9945 | 436316 -> 407211, 0.9928 -> 0.9888 |
Costs: normal error p95 grows at far ranges (rock far 2.7 -> 18.5 deg, horse far 18.2 -> 20.6); silhouette IoU of very small objects
(vfar camera, under about 30 px) drops for thin features (grass 0.944 -> 0.745, Sponza arch 1.000 -> 0.93, horse 0.996 -> 0.953).
Hazel's root went from 41 radii of error to 0.5 and the DAG now halves sanely to 7k triangles, but its mid-range cut is unchanged
(about 64% of the source, 50 triangles per covered pixel).

## Tried and rejected (hazel mid cut, IoU)
- Card-merge for pieces up to 128 triangles (enlarged real leaves), with the error charged at 20% of the measured displacement:
  737k, IoU 0.964 (worse). Without the discount: 857k, 0.9996 (never swapped in). Enlarged leaves over-cover; the silhouette metric punishes them.
- Charging card-merged groups 25% of the displacement with a 90th-percentile position: 415k, 0.9857 (a worse count/IoU trade than the baseline).
- `meshopt Permissive` (collapses across attribute seams): thin box 5778 -> 1052, but horse far IoU 0.985 -> 0.978 and the Sponza-like and kit arch did not move. Not adopted.
- Dropping the n > 2 border lock (non-manifold edges): locked vertices 82% -> 32%, no change in the achievable level.

## Open, by value
1. Tree mid-range cut near one triangle per pixel at IoU >= 0.99 is NOT met (about 50 per pixel; smart parts reach about 25 at IoU 0.972; the trunk and twig remainder is the limit). The Hausdorff error of thin
   leaves is the limit: a leaf replaced by anything but itself deviates by a leaf size. It needs a representation, not a metric
   tweak: instanced prototype parts (below) or coverage with alpha. About a week.
2. Non-manifold kit stall (procedural arch stays at 36% of the source): remaining vertices are group-border locks and 3-wedge box corners,
   which meshopt never collapses; needs planar-region merging before simplification. Not solved.
3. GPU selection (density valve, tile_scale, fallback proxy) and the GPU port of the parts consumer: unmeasured / not built.
4. Hint to switch to the impostor/dense representation sooner: the `.vgeo` header has no field for it; add one only with a format
   version bump together with the dense-tier work. Not done.

## Small-object regressions (found, fixed in part)
- Cause of rock far normal error 2.7 -> 18.5 deg and arch vfar IoU 1.000 -> 0.93: the 95th percentile threw away the worst 5% of shading samples,
  which on a small object are its sharp features. At the 99th percentile (cap unchanged) rock far is 11350 triangles (was 3538) with IoU 0.9978
  and normal p95 11.7 deg, arch vfar IoU 0.986, hazel gets better (mid 0.9945 -> 0.9951, far 0.9888 -> 0.9915). The cap factor (1.5 vs 4 vs 16)
  changes nothing; the percentile is what matters. Cost: rock far keeps 3x the triangles of the 95th-percentile version (still 6x fewer than the original builder).
- Grass vfar IoU 0.944 -> 0.745 is not caused by the shading term (identical for every setting). The old build kept 5703 triangles there only because its
  roots carried inflated errors; the true position error of a blade is under the 1 px tolerance, and a blade of about 1 px displaced 0.5 px has IoU 0.5 whatever
  the builder does. It is the tolerance semantics of a sub-pixel object, not a defect; a guard would need a per-asset minimum thickness term (not built).

Before (original builder), 95th (first fix), 99th (now): cut triangles / IoU.
| mesh | mid | far | vfar IoU |
|---|---|---|---|
| rock | 72924 / 1.0000; 40920 / 0.9997; 63506 / 1.0000 | 70940 / 1.0000; 3538 / 0.9959; 11350 / 0.9978 | 1.0000; 0.9851; 0.9901 |
| Sponza arch | 24405 / 0.9997; 12307 / 0.9987; 12307 / 0.9987 | 12983 / 1.0000; 11005 / 1.0000; 11005 / 1.0000 | 1.0000; 0.9315; 0.9859 |
| horse | 13466 / 0.9987; 7694 / 0.9953; 8610 / 0.9956 | 5588 / 0.9886; 3106 / 0.9846; 3106 / 0.9846 | 0.9957; 0.9530; 0.9530 |
| grass | 11406 in all three | 5703 / 0.9575; 9222 / 0.9716; 9530 / 0.9758 | 0.9438; 0.7453; 0.7453 |

## Smart parts (built, builder side; CPU only)
`plugins/vendor/meshes/vg/build/src/parts.rs`. `build_parts(mesh, opts, parts_opts)` returns an optional blob beside the `.vgeo` (the `.vgeo` bytes are
unchanged, so assets without parts are unchanged; the cook may always make it for foliage-flagged meshes; the runtime decides, per volume, with `smart_parts`).
1. Extraction: connected components by exact vertex position. Leaf-like: at most 512 triangles, at most 25% of the mesh diameter long, thinnest axis at most
   35% of the middle one (or needle-like). Everything else (trunk, branches, large pieces) stays in the remainder.
2. Prototypes: leaf-like pieces of one topology class (triangle and vertex counts, connectivity, materials) are fitted to the class leader by vertex correspondence
   with Horn's closed form (proper rotation, uniform scale, translation; no PCA, so square and round leaves work). Accepted when every vertex lands within
   `tolerance` (6%) of the piece size, uvs match within 1e-3 and normals within 25 degrees after the rotation. Greedy leader clustering; a class with fewer than
   3 instances stays in the remainder. Mirrored leaves do not fit and stay unique.
3. Blob (version 2, magic `VGPT`): header (stride, tolerance, median leaf size, `parts_leaf_px` 6, `min_leaf_px` 1.5, `max_boost` 2, `lod_tau_px` 0.35), prototypes
   (their own vertices and attributes, plus levels of detail: halving triangle counts, each with its error and the `grow` that restores the level-0 area),
   instances (prototype, quaternion, scale, translation, `rank`, source triangle count), then the remainder's `.vgeo`.
4. Runtime rule (what the cut does with it): draw the original `.vgeo` while a leaf (`median_leaf_size * scale / distance`) is larger than `parts_leaf_px`;
   below that draw the remainder's cut plus the instances. Each instance picks the coarsest prototype level whose `error * scale * px_per_unit <= lod_tau_px`.
   Density: `d = clamp((leaf_px / min_leaf_px)^2, 1 / max_boost^2, 1)`; an instance is drawn when `rank / 2^32 < d` (rank is a hash of the instance index, so the
   set is stable and nested as d falls) and is enlarged by `1 / sqrt(d)` (and the level's `grow`) about its own centre: covered area is kept.
5. Consumer (CPU side built, `helio-vg-format/src/parts.rs`, shared by the builder and any runtime): `PartsAsset::parse`, then per frame
   `PartsAsset::plan(&PartsView { eye, px_per_unit_at_1, centre, tuning })` returns `use_parts` (false: draw the original `.vgeo`), the density, and the instances to
   draw (instance, prototype, level, final scale/quaternion/translation with the density enlargement and the level's area compensation already applied). The A/B harness
   draws exactly this plan, so what is measured is what a consumer gets. `plan_always` ignores the switch (measurement). The remainder is drawn as a normal `.vgeo` cut.
   Not built: the GPU port. The cull pass must turn the plan into VG instance rows (one per surviving instance, with its prototype level's clusters), apply
   `rank < density * 2^32` per instance in the cull (rank is stored per instance), and draw the remainder; that is in `feature/vg*` files other agents were editing, and
   no GPU was available to check a shader change. Prototypes are tiny (hazel: 340, 8.5k triangles, 1.2 MB with levels), so one shared page set per asset is enough.

### Parts numbers (CPU, tau 1 px, 768 px high; parts forced on every camera, the rule above would use the original close up)
| mesh | grouping | mid (original cut / parts) | far |
|---|---|---|---|
| hazel (891k) | 20369 pieces, 17376 leaf-like, 16567 instances of 340 prototypes; trunk 221,884 and unmatched leaf 56,808 triangles stay in the remainder; parts section 1.2 MB + remainder .vgeo 13.9 MB vs original .vgeo 52 MB | 570k, IoU 0.9945 / 290k, IoU 0.9719, area 1.0005 | 407k, 0.9888 / 137k, 0.8375 |
| grass (11k) | 2825 blades, 2443 instances of 488 prototypes | 11406 / 6480, IoU 0.894 | 9222, 0.9716 / 2809, 0.652 |
| synthetic tree (6k leaves + trunk) | 1 prototype | 12432 / 12432, 1.0000 | 12432, 1.0000 / 8360, 0.9662 |

Parts halve hazel's triangles at mid (290k against 570k) but do not reach IoU 0.99 (0.972), and the trunk is now the largest cost: the remainder's cut stays at 183k at
mid, because thin branch geometry has the same Hausdorff limit as before. Grass blades do not benefit (4 triangles each; levels cost silhouette). Far thinning loses
silhouette (0.84): survivors scaled 2x cannot match the outline; keeping outer survivors first is the next step. Normal p95 is high (30-60 degrees) because overlapping
leaves swap order when displaced by the tolerance; area stays within 0.1%.
Debug sheets: `<mesh>_<camera>_parts_original-parts-prototypes-trunk-thinningrank-full-diff.png` = original cut, parts cut, colour per prototype, part (green) vs trunk (brown),
thinning rank, full mesh, difference.
Regression test: `smart_parts_group_identical_leaves_and_keep_coverage` (one prototype for identical leaves, exact trunk remainder, deterministic blob, nested stable thinning,
area kept within 8%, parts IoU >= 0.985 and area within 3% at near and mid).

## Alpha-tested raster for cut-out materials (already built, found while checking)
The VG raster already has masked tiers: `feature/vg-raster/shaders/vg_hw_raster_masked.wgsl` and `vg_sw_raster_masked.wgsl` (alpha-masked clusters go to their own bins,
the software kernel interpolates uv from `vg_tri_cover.wgsl`), with a GPU test `feature/vg-raster/tests/gpu_masked.rs`. The earlier design in this note was written without checking
that; there is nothing missing here. Not re-run (no GPU).

## Settings added (this work; every threshold is a setting with a default, no environment variables)
Cook options (`PartsOptions`, builder; stored in the blob, so a recook is needed to change them). Defaults are quality-first:
| option | default | meaning |
|---|---|---|
| `tolerance` | 0.06 | largest deviation of an instance from its prototype, in piece sizes |
| `uv_tolerance` | 1e-3 | largest uv difference |
| `normal_tolerance` | 25 deg | largest normal difference after the rotation |
| `max_leaf_tris` | 512 | a leaf-like piece has at most this many triangles |
| `max_leaf_size_frac` | 0.25 | ... and is at most this fraction of the mesh diameter long |
| `max_flatness` | 0.35 | ... and its thinnest axis is at most this fraction of the middle one |
| `min_instances` | 3 | a prototype needs at least this many instances |
| `parts_leaf_px` | 6 | parts replace the original once a leaf is at most this many pixels |
| `min_leaf_px` | 1.5 | thinning keeps survivors at about this size |
| `max_boost` | 2 | survivors are enlarged by at most this factor (density floor 1/4) |
| `lod_tau_px` | 0.35 | a prototype level is used while its error projects to at most this many pixels |
Per-volume runtime settings (`PartsTuning`, handed to `PartsAsset::plan`; `None` keeps the cook's value): `parts_leaf_px`, `min_leaf_px`, `max_boost`, `lod_tau_px`, next to the
`smart_parts` bool (default off, only with `virtual_geometry` on). Registering them in the volume's settings page is the foliage plugin's job (others are editing it); the seam is
`PartsTuning`. Builder constants (not options: a change bumps `COOK_REVISION`): `SHADING_PERCENTILE_PERCENT` 99, `SHADING_GAIN` 4 (`deviation.rs`).

## Findings on the other open items (this pass)
- Tree LOD (item 2): leaves were already pulled out; the rest of hazel's remainder is 221,884 triangles: 41,496 in pieces of at most 18 triangles (buds), 28,718 in pieces of 100-1000,
  151,670 in pieces over 1000 (up to 10,040 triangles, about 8% of the tree's diameter). Those large pieces are twigs with leaves fused to them (one material, one connected
  surface), so connectivity cannot separate the leaves; splitting by material changed nothing (hazel is one material). Cutting them needs geometric segmentation (leaf-shaped regions
  of a twig mesh), not built. So the remainder's cut stays at about 183k triangles at mid and the tree total at about 290k (original cut 592k at the 99th percentile).
- Grass (item 3): the minimum-thickness term was not built. At vfar the blades are under one pixel wide, which is where a 1 px tolerance holds them and where silhouette IoU of a sub-pixel
  structure is dominated by sampling (area ratio 1.10); holding the level of detail until blades project to one pixel would not change that camera. A coverage metric (area ratio) is the right
  check for such objects; IoU is not.
- Non-manifold arch stall (item 4): not fixed. The procedural arch stays at 36% of the source. What was tried is listed above; the next step is planar-region merging before simplification.

## Not verified
GPU frames (VG vs classic); `cargo test -p one_owner` and the other meshes VG tests; a real rock mesh from the reference project (a
procedural rock stands in); parts and alpha work not built.

## Fused-leaf segmentation (tried, off by default)

`PartsOptions::segment_fused` (default false), `patch_angle` (35 deg), `patch_min_tris` (2): splits a piece that is not leaf-like into smooth patches (neighbouring face normals within `patch_angle`) and tests each as a flat leaf. Measured on hazel with it on: leaf-like 26,786, instances 25,303 of 421 prototypes, but the remainder grew from 221,884 to 252,276 triangles and the thinned mid cut fell to IoU 0.816 (far 0.844). It is left off: the smooth-patch cut also tears bark and twig surfaces into false leaves. A cut by thickness along the stem is the next thing to try. COOK_REVISION is unchanged because the default output is unchanged.

## Mid-distance representation in the reference renderers (read, not copied)

The native reference draws a tree as the real mesh up to a LOD distance (scaled per variant: small plants switch sooner) and beyond that as a baked parallax impostor: a hemi-octahedral atlas of 12x12 views (3x3 sub-samples per texel) with albedo, normal and depth planes, block-compressed, frames cropped to the plant (a tree is tall and narrow), mip levels as the far LOD, a coarse base atlas resident for every variant and the full atlas streamed in only for variants near the camera. Boundaries are a per-pixel stochastic dissolve, so nothing pops. There is no thinned-geometry middle tier. The web reference folder (`refsrc`) was not on disk, so it was not read.

Consequence for the VG opt-in path: a cheaper mid tier than thinned parts already exists here as the mesh impostor (`.agents/MESH_IMPOSTOR_PLAN.md`). The parts plan should only cover the range between the full cut (leaf larger than `parts_leaf_px`) and the impostor hand-off, and the hand-off distance should come from the same per-volume tuning, with the dissolve the impostor path already uses. Chasing far IoU above 0.95 with thinned parts is then not needed beyond that range. Open: which distance the hand-off sits at for hazel (measure parts cost against impostor cost on the GPU, not done).

## Silhouette-first thinning (tried, off by default)

`PartsOptions::silhouette_bias` (0..1, default 0 = the hash order): hands the same stable ranks out in an order that mixes outward position with the hash, so outer leaves survive thinning first (no blob layout change). Hazel at density 0.25 with bias 0.7: far IoU 0.723 (was 0.837), very far 0.696 (was 0.859). Outer-first leaves the crown hollow and the background shows through, which the coverage metric punishes harder than a ragged edge. Not adopted. What the web reference does instead (its far bands, `RESULTS-combined.md`) is hand a tree over by pixel size in fixed bands (mesh, then a marched impostor, then a far point record under 2 px), each side deciding the handover by the same per-tree size test so no tree is drawn twice or dropped, and thin only the far-point band. For us that is the same as the plan above: thinned parts only up to the impostor hand-off.

## Meshes that did not simplify, and thin shapes

The roots of a mesh stay in video memory, 16 pages at most. Photo scans of thousands of uv charts, plants cut from
outlines (no vertex inside), and thin tubes that fold flat ended far above that and could not be virtual geometry. When a
build ends there, it goes back to the first level a group did not get through, or an earlier one that lost area, and goes on with
more freedom (`simplify_group`'s `free`): vertices where charts meet, folded edges and the mesh's own open border may move
(the border's corners stay within the limit). Borders between groups stay locked, so nothing opens between them. Any other
mesh is built as before, to the same bytes (five compared).

A triangle that then reaches across charts would show everything the texture holds between them (dark red specks on the far
rock scan). It gets corners of its own instead, with the coordinates the original surface has there on the one chart its middle
lies on (`charts.rs`); no position changes. The shading error of these levels is at least as large as their triangles, so
they draw where triangles are about a pixel. Colour difference to the full mesh with the real textures (0 to 255, mean and
99th percentile; `cpu_textures_real_meshes`, 1080 px high, 1.33 px error), beside what half a pixel of camera movement changes:

| Mesh, camera | Specks | Now | Half a pixel moved |
|---|---|---|---|
| Rock scan, near | 2.8, 16.7 | 2.8, 16.7 | 7.4, 28.7 |
| Rock scan, middle | 2.1, 10.6 | 2.3, 11.3 | 7.5, 26.4 |
| Rock scan, far | 10.8, 58.1 | 4.2, 22.4 | 6.9, 23.2 |
| Rock scan, very far | 8.3, 28.2 | 5.4, 21.3 | 6.8, 21.0 |
| Fern, far | 0.8, 2.0 | 0.8, 2.0 | 2.9, 5.0 |
| Elderberry 08, far | not measured | 2.1, 10.3 | 6.0, 25.4 |

**Thin shapes** (`widen.rs`). A strand narrower than the error a level may make lost width and faded out with distance.
What each thin piece covers is measured from seven sides before and after, and what remains is widened to match. The
result is what the error is measured on. Freed meshes always get this; the rest with the project setting Keep Thin Shapes
(`virtual_geometry.keep_thin_shapes`, off; `--keep-cover` in `cook_meshes`), which prepares the project's meshes again when it changes.

Covered area against the full mesh (outline overlap), CPU harness, 1 px error, 768 px high, one far camera each. Overlap punishes a
strand of the right width that is a pixel off, so read the area first:

| Mesh | Triangles | Before | Now |
|---|---|---|---|
| Rock scan | 993,682 | not buildable | 1.00 (1.00) |
| Fern | 254,049 | not buildable | 1.00 (0.98) |
| Elderberry 08 | 792,374 | not buildable | 1.00 (0.97) |
| Ivy embankment | 2,182,363 | not buildable | 0.97 (0.93) |
| Bare cliff vine 02 | 1,317,264 | not buildable; 0.67 (0.63) freed but not widened | 0.95 (0.59) |
| Bare cliff vine 01 | 2,320,920 | not buildable | 0.90 (0.74) |

Meshes that always built, middle and far camera (a third and a twelfth of the screen height):

| Mesh | Setting | Middle: area, triangles | Far: area, triangles |
|---|---|---|---|
| Hornbeam ivy 04 (1,353,120) | off | 0.79, 116,757 | 0.71, 82,333 |
| | on | 0.94, 112,938 | 0.99, 88,843 |
| Roots 08 (1,433,472) | off | 0.91, 44,668 | 0.77, 34,488 |
| | on | 0.97, 49,347 | 0.93, 34,680 |
| Hanging vine 11 (1,926,612) | off | 0.96, 139,640 | 0.91, 89,578 |
| | on | 0.99, 146,896 | 0.95, 85,448 |

With the setting on, seven meshes (6.3 M triangles) took about 11% longer to cook (41.2 and 39.9 s instead of 37.3 and
35.5 s), the files changed by at most 1%, and the triangles drawn by -5% to +11%. Where the whole
object is about 26 display pixels large the vines still lose cover (0.64 to 0.89). At 1440p, 60 degrees and the default Shape
Error that is beyond 800 m for the cliff vines (they stand within 200 m of each other in the sample level) and 225 m for a
hanging vine, where a strand is far thinner than a pixel anyway.
A freed mesh takes about
twice as long to build, because the first attempt is thrown away from that level on.
A mesh that still cannot be built is a finding in the Problems panel with its file, the reason, how many of its corners
share no vertex, and what helps (`explain.rs`).
