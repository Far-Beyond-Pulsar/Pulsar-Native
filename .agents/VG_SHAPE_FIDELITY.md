# VG shape fidelity

Measured on the CPU; the GPU A/B (VG on vs off, same mesh) is not run (the engine test build was blocked).
Harness: `plugins/vendor/meshes/vg/build/tests/shape_fidelity.rs`. It rasterizes the DAG cut at tau 1 px against the full
mesh from near, mid and far cameras (768 px high, 2x supersampled) and reports silhouette IoU, area, depth RMS and normal
error. Ignored diagnostics: `cpu_ab_real_meshes` (`VGFIX_MESHES="name=path.mesh;..."`), `cpu_ab_synthetic`, `dag_levels`;
`VGFIX_CPU_OUT=<dir>` writes labelled sheets: `<mesh>_<camera>_cut-left_full-right.png` and
`<mesh>_<camera>_debug_clusters-error-trisize-diff.png` (cluster colouring, cut error in pixels, triangle size in pixels with
green about one pixel, coverage/normal difference). Regression gate (not ignored):
`synthetic_shapes_keep_silhouette_and_simplify`. Images are never committed.

**Status (2026-12-25).** Describes cook revision 19 (`vg/build/src/lib.rs`, `COOK_REVISION`): `simplify.rs` simplifies each
small piece by itself (no card merging) and `thin.rs` leaves pieces out only once they are about a pixel wide at the level's error.

## Cook revision 19 on the bench aspens, with their leaf texture (Pulsar-Native#2227, 2026-12-25, CPU)

`cpu_textures_real_meshes`, 1440x1080, 1.33 px error. Colour difference of the cut to the full mesh, 0 to 255, mean
and 99th percentile, over aspen_A to D:

| Camera | Triangles of the source | Cut mean | Cut p99 | Half a pixel of camera movement, p99 |
|---|---|---|---|---|
| near | 24-41% | 0.7 | 4.3-4.8 | 12-13 |
| middle | 10-18% | 0.7-1.0 | 3.9-4.5 | 8-10 |
| far | 2-3% | 1.5-2.4 | 4.8-7.3 | 0.4-3.2 |
| very far | under 1.5% | 0.1-1.5 | 0.1-1.4 | 0.0 |

The far sheets looked at (aspen_A, aspen_C) show the same crown on both sides: no flecks of another colour and no
oversized cards. The forest level on a GPU has not been looked at.

## The error a level stores

Geometry keeps its silhouette at 1 px error for every class of mesh measured (IoU at least 0.989). What decides how far a mesh
simplifies is the stored error: each group's is the larger of its position error and a shading term (normal tilt, uv slide).
`deviation.rs::measure` bounds the shading term, so appearance refines the geometric bound but cannot disable the level of
detail: it is the 99th percentile of the per-sample errors, at most `4 x position error + a quarter mean edge`
(`SHADING_PERCENTILE_PERCENT` 99, `SHADING_GAIN` 4). The 95th percentile was tried and threw away the sharp features of small
objects (a rock's far normal error went from 2.7 to 18.5 degrees); the gain (1.5, 4, 16) changes nothing.

An object of about a pixel cannot be judged by silhouette IoU: a grass blade moved half a pixel, inside the tolerance, scores
0.5 whatever the builder does. Compare its covered area instead.

## Part grouping
`plugins/vendor/meshes/vg/build/src/parts.rs`, `group_parts(mesh, options)`: leaf-like pieces of a mesh grouped into prototypes, one transform per copy, and the
remainder. The plant cook derives its instanced source from it (`helio_clade_build::source::from_mesh`).
1. Extraction: connected components by exact vertex position. Leaf-like: at most 512 triangles, at most 25% of the mesh diameter long, thinnest axis at most
   35% of the middle one (or needle-like). Everything else (trunk, branches, large pieces) stays in the remainder.
2. Prototypes: leaf-like pieces of one topology class are fitted to the class leader by vertex correspondence (Horn: rotation, uniform scale, translation;
   an affine map where `affine` allows it). Accepted when every vertex lands within `tolerance` of the piece size, uvs match within 1e-3 and normals within
   25 degrees. Greedy leader clustering; a class with fewer than `min_instances` stays in the remainder. Mirrored leaves do not fit and stay unique.

Regression tests: `grouping_gathers_identical_leaves_and_leaves_the_trunk` (`vg/build/tests/shape_fidelity.rs`) and the tests in `parts.rs`.

Options (`PartsOptions`): `tolerance` 0.06, `uv_tolerance` 1e-3, `normal_tolerance` 25 deg, `max_leaf_tris` 512,
`max_leaf_size_frac` 0.25, `max_flatness` 0.35, `min_instances` 3. `segment_fused` (off) splits a piece that is not leaf-like
into smooth patches and tests each as a leaf; see below why it is off.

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

## Tried and not kept

So nobody tries them again without a new idea. Measured on the hazel tree (891k triangles), CPU, unless said otherwise.

- **Merging leaf cards** (removed in revision 19): enlarged leaves over-cover the crown, and at the edges of a level they
  showed as oversized cards.
- **Instanced leaf parts beside a `.vgeo`** ("smart parts", removed in Plugin_Meshes#60): mid cut 570k to 290k triangles, but at
  IoU 0.972 (far 0.84). Clade owns instanced plant parts now (`CLADE_PLAN.md`). The remainder, twigs with leaves fused to them
  (151,670 of 221,884 triangles), was the largest cost, and connectivity or material cannot separate it.
- **Cutting fused leaves off by smooth patches** (`segment_fused`): also tears bark into false leaves; IoU 0.816 at mid. A cut by
  thickness along the stem is the next thing to try.
- **Thinning from the inside out** (outer leaves survive first): far IoU 0.723 instead of 0.837. The crown goes hollow and the
  background shows through.
- **`meshopt Permissive`** (collapses across attribute seams): a horse's far IoU fell from 0.985 to 0.978, and the arches it was
  for did not move.
- **Dropping the lock on non-manifold borders:** locked vertices 82% to 32%, no change in the level reached.

## Open, by value

1. A tree at middle distance is not near one triangle per pixel at IoU 0.99 (about 50 on hazel). A leaf replaced by anything but
   itself deviates by a leaf's size, so this needs a representation, not a metric: instanced parts (`CLADE_PLAN.md`), or the
   impostor sooner (`MESH_IMPOSTOR_PLAN.md`). Which distance the hand-off sits at is not measured.
2. Meshes with non-manifold edges stall (a procedural arch stays at 36% of its source): what is left are group borders and corners
   where three wedges meet. Next step: merge planar regions before simplifying.
3. GPU frames, virtual geometry against the classic path, and the GPU's level selection, are not measured here.
