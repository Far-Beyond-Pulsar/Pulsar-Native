# Impostor coverage hull plan (2026-12-11, measured on the CPU; hull built, off by default, not yet timed)

Question: how many `ImpostorGBuffer` fragments would a proxy tighter than the mesh box save? Answer, measured on the
forest's own atlases: **the per-view silhouette hull that was proposed saves 11 to 21% of the box's fragments, under the
25% bar: recommend against it.** A mesh-space 13-direction DOP polytope per (view cell, ring) saves 28 to 31% near and
about 37% against the far rectangle; that clears the bar narrowly and is an upper bound. A per-fragment coarse occupancy
early-out has a much higher bound (55 to 67% of launched fragments can be known to miss) and should be tried first.

The early-out (next section), step 0 and the hull ("As built: the near hull") are built; none has been timed on a GPU.
The numbers below are area arithmetic on real atlases, plus estimates marked as such.

## As built: the occupancy early-out (Plugin_Meshes #63)

The early-out this plan recommends first is in `pulsar.meshes` and on by default; the hull is not built.

- **What.** 32 x 32 tiles a view a level, one bit each, and per tile row a depth range for every 8 columns
  (`impostor_tiles.wgsl`, `tiles.rs`). Built once per resident atlas on the GPU from the texture the sampler reads, so no
  atlas is baked again and block compressed atlases need no decoding of our own.
- **How it rejects.** `impostor_occupied_span` (`impostor_march.wgsl`) clips the ray to the occupied tiles and their
  depths, row by row; an empty span ends the ray with no depth sample (counted as `meshes.impostor.out_tiles`). The
  G-buffer, shadow, traced and compute paths march through it.
- **Streaming.** Each resolution is its own atlas with its own occupancy; until it is built nothing is skipped.
- **Settings.** `impostors.skip_empty_tiles` ("Skip Empty Parts") and `impostors.march_range_clamp` ("Search Only Filled
  Parts"). Both off is the march without the early-out.
- **Proof.** `helio-pass-impostor` `tests/tiles.rs` and `meshes_component`
  `a_compressed_atlas_s_occupancy_loses_no_hit_at_any_streamed_resolution`.
- **It does not change how many fragments are launched**, only what a missing one costs.

Not measured on a GPU: the `ImpostorGBuffer` time with and without it. Check, on a forest view with the camera still,
debug view off: GPU time of `ImpostorGBuffer` (and `ImpostorGBufferLate`), alternating at least 20 times between the
defaults and both settings off. Then with debug view 142 (march steps), for the two states: `meshes.impostor.fragments`
(expected unchanged), `meshes.impostor.march_steps` (expected lower) and `meshes.impostor.out_tiles`.

## As built: the near hull (Plugin_Meshes#62)

Setting `impostors.near_hull` ("Tight Near Outline"), off by default, rebuilds the graph. G-buffer only: shadow casters,
traced shadows and the compute march are unchanged; the debug program draws it too, so its fragment counter measures it.

**What it still gains after the early-out.** The early-out made a miss cheap (no depth sample), so the hull can only save
the launch of a fragment, its ray and its tile loop. It never removes a march that found something. The earlier estimate
of 0.5 to 1.4 ms was made before the early-out and no longer holds. Expect well under that, and possibly a loss where
the pass is bound by vertices (many small near instances). Only the GPU A/B below decides.

- **Build** (`impostor_hull_build.wgsl`, `hull.rs`): on the GPU, once per resident atlas and resolution, one atlas a
  frame, from the depth map as the march reads it, so nothing is baked again. Per level 0 to 2 and view, the
  13-direction supports of every texel a march can hit (`[depth - 0.012 R, depth]` over the texel square); per level,
  square block of 2, 3 or 4 views and corner cell, the union clipped to the box, and its polytope's vertices (48 at
  most). Supports are widened by 0.004 R.
- **Draw** (`impostor_hull_proxy.wgsl`, `vs_hull`): the vertex stage takes the level as the fragment will, bounds the
  views the instance's pixels can pick (exact over the box of view directions: the mapping is linear-fractional per
  orthant), and draws the polytope's outline as a 14-sided screen polygon facing the eye, a pixel wide of it, at its
  nearest depth. 36 vertices, the box's count, so no indirect draw changed.
- **Draws the box instead** when: hulls not built yet; level 3 or coarser, or on the edge of two levels; more than 4
  views a side (very near); the eye inside the box or over a seam or pole of the mapping; the box touches the near
  plane; a flat plant (`flat_below_size`).
- **Memory** per atlas and resolution: `4 (1 + 145 x 9 x grid^2)` bytes: 0.75 MB at grid 12, 1.34 MB at grid 16.
  Nothing is allocated with the setting off. Not counted in the atlas budget.
- **Proof.** `helio-pass-impostor` `tests/gbuffer_proxy.rs` `the_near_hull_draws_what_the_box_draws`: every G-buffer
  target and the depth byte for byte against the box, near to far, placed and mirrored instances, both mappings, two
  atlas resolutions, an orthographic camera. And `the_hull_holds_every_hit_of_the_reference_march`: random rays
  (10^6 on one atlas of the test crown, 250 k on two more), every hit of `helio_impostor_bake::reference` inside the
  polytope of its level and block. Written 2026-12-25, not yet run; not made for the forest's atlases.
- **Trade-offs.** 36 vertices an instance each project up to 48 points (the box projects one). A block of views is
  larger than the exact set of picked views, so it saves less than the plan's DOP rows. The polygon is flat at the
  nearest depth, so early depth may reject differently from the box's faces.

**GPU timing check (not run).** 4090, forest views walk, canopy and aerial, 3440x1440, camera still, debug view off:
GPU time of `ImpostorGBuffer`, `ImpostorGBufferLate` and `ImpostorCull`, alternating at least 20 times between the
setting off and on, through the MCP stats. Then with debug view 142, both states: `meshes.impostor.fragments` (expected
lower), `meshes.impostor.march_steps` and pixels (expected equal). The build frames are in `ImpostorCull`: read that
pass while a level loads. Report fragments and GPU time together.

## What was measured, and how

Tool (outside the repository, read only on the project): `<scratch folder>\hull_measure\hull.rs`
(`rustc -O`, no dependencies, 3 s for all 16 atlases). It reads the stored `PIMC` files beside the forest's 16 tree meshes
(`bench/project/assets/fab/trees/*/*.mesh.impostor`: header, `BLOCKS_VERSION` 1, four maps, `FrameBounds`), decodes the
BC5 depth map (r depth, g coverage) at level 0, the very texels the march reads, and for each view takes the covered
texels (`g > 0.03`, the least a hit can need; the march's own `solid` test is `g > 0.02`).

For an eye at distance D (5, 10, 30 bounding-sphere radii: the switch of 512 to 256 px is 5 to 10 radii at 1440 p, 60 deg) and
elevation (3, 10, 25, 45 deg, weights .30 .35 .25 .10, eight azimuths), it projects each proxy through a perspective
camera and compares screen areas with the area of the mesh box's silhouette (what `vs_main`'s back-face-culled box
rasterizes). Proxy fragments are proportional to that area.

**The proxy has to hold every view a pixel can pick.** `impostor_pick_view` picks one of three views per pixel by the
pixel's own ray, and the rays through one box span a cone (about 11 deg at 5 radii). The tool takes the views picked for
the directions from the eye to a 9x9 lattice on each box face: 10 to 14 views at 5 radii, 6 to 8 at 10, 4 at 30. Margins:
1 texel for the bilinear read plus `2 * 2^level` texels for the level marched (3 texels at levels 0 to 1, 9 at level 2), and
0.03 radius in depth, as `impostor_content_range` pads.

Species: the layer `forest_ref_layout_trees_cal.foliage` (4.0 M plants: hazel_B 1.48 M, aspen_A 0.69 M, beech_B 1.23 M,
alder_C 0.45 M, aspen_B 0.13 M, beech_A 0.03 M) and `forest_full_10km_v3_trees.foliage` (all 16 types). "Fragment
weighted" is count times the physical box silhouette at one distance. The two layers differ by at most 0.03 in any figure.

## Results: proxy area over the near box's silhouette (fragment weighted, forest_ref_layout)

| Proxy | 5 R | 10 R | 30 R | Note |
|---|---|---|---|---|
| Box (today's near proxy) | 1.000 | 1.000 | 1.000 | |
| Far rectangle (today's far proxy) | 1.53 | 1.30 | 1.23 | already 23 to 53% larger than the box |
| Union of the views' content boxes (the failed attempt) | 0.996 | 0.960 | 0.954 | reproduces "saved nothing" |
| Silhouette hull extruded over the view's depth range, exact hull | 0.84 | 0.73 | 0.74 | 100+ vertices a view |
| The same as a 12-gon a view (what the task proposed) | 0.89 | 0.79 | 0.81 | **11 to 21% fewer** |
| 3D hull of each view's shell (convex optimum) | 0.55 | 0.54 | 0.61 | about 90 vertices a view, not storable cheaply |
| One mesh-space 13-direction DOP of the cone's views (exact cone set) | 0.69 | 0.69 | 0.76 | **28 to 31% fewer near** |
| The same for a square ring of cells around the centre cell (what would be stored) | 0.72 | 0.70 | 0.78 | 22 to 30% fewer |
| Same DOP, 16 Fibonacci directions | 0.68 | 0.68 | 0.75 | |
| Eye-facing 12-gon (supports in screen space) of the per-view 26-DOPs | 0.74 | 0.72 | 0.78 | what a vertex shader could do without stored faces |
| Ideal mask, union of the cone's shells (non-convex, any proxy's floor) | 0.39 | 0.37 | 0.36 | 60 to 64% fewer |
| Ideal mask, the one picked view (what a per-pixel test knows) | 0.32 | 0.32 | 0.32 | 68% fewer |
| Same, 15 texel tiles | 0.43 | 0.44 | 0.44 | a coarse mask keeps most of it |

Against the far rectangle at 30 R the ring DOP is 0.78 / 1.23 = 0.63 of it (37% fewer); the far rectangle's own excess over
the box is the larger part of that.

Per species at 10 R (box 1.0; far rectangle, 12-gon silhouette prism, shell hull, DOP13): aspen_A 1.24, 0.78, 0.57, 0.80;
hazel_B 1.45, 0.86, 0.60, 0.72; aspen_B 1.25, 0.73, 0.54, 0.76; beech_B 1.30, 0.79, 0.53, 0.67; beech_A 1.30, 0.84, 0.56,
0.68; alder_C 1.25, 0.74, 0.52, 0.76. The small types (hazel_C, hazel_D: frames of 64 and 32 texels) gain nothing:
their margin is a large part of the frame (hazel_D DOP 1.00 at 30 R).

Static, per view (all 16 atlases, views below 60 deg): the covered texels' convex hull is 0.68 of their bounding box (0.60
to 0.76), 0.19 to 0.49 of the frame, and **0.47 of the mesh box's silhouette seen along the view** (0.40 to 0.56). Looked at
along the baked axis a hull would save about half; seen obliquely and through the neighbouring views the pixel may pick, it
saves a third at best.

**Why the box-sized result.** A view's hit points are the thin shell (`depth - 0.12 R .. depth`) behind each covered texel,
a sheet that follows the crown. A prism over the silhouette extrudes that sheet over the view's whole depth range, which is
as deep as the crown, so an oblique ray sweeps the whole width again. The convex hull of the sheet itself is 0.55; the
sheet's DOP is 0.69.

## Reading the numbers (what they are not)

- Fragments, not time. Every fragment a proxy drops cannot hit (the proxy is a superset of every pick), so it was a miss,
  and misses cost about 7.9 of the average 9 steps (54 M of 71.8 M steps over 6.8 M misses in the recorded run).
- An upper bound on the saving: the 6.4 launched fragments per pixel are already depth tested, but a tighter proxy also
  changes which neighbours draw first, which is second order and unmeasured.
- The cone set is exact here. A stored per-(cell, ring) hull covers a square ring of cells, which is a few percent worse
  (the "ring" row).
- The margin is per level. The far end grows (level 3 and up: 17+ texels), so the gain shrinks with distance; the far
  rectangle's 23% excess is where most far savings are.
- Shadows (`impostor_shadow.wgsl`) and the traced shadow draw proxies too, from the sun's views: not measured.
- Orthographic cameras (VR mirror views, shadows) have no cone; the exact views are 3 and the hull is tighter.

## Estimate of milliseconds (not measured)

The impostor pass is 2.5 to 3.7 ms at about 2760x1220 on the 4090; 3440x1440 has 1.47 times the pixels and the pass scales
with launched fragments, so about 3.7 to 5.4 ms. With the DOP polytope: near-band fragments 28% fewer (22 to 30%), each
removed fragment a miss, so about 25% of the near bands' march steps; near bands 60 to 90% of the pass (unknown, to be read
from the pass's own counters). Far bands 37% fewer rectangle fragments on a cheaper miss (coarser levels, fewer steps),
0.1 to 0.4 ms. **0.5 to 1.4 ms at 3440x1440** (about 15 to 27% of the pass), less the vertex cost (below), 0.05 to 0.1 ms.
Low end if the pass is partly bound by the raster and depth write and not by the march. The silhouette hull would give a
third to a half of that.

## Design (if the DOP polytope is built)

1. **Atlas format.** In the block form (`impostor_blocks.rs`), after the `FrameBounds`, an optional trailing section:
   `u32 HULL_VERSION`, then per (view cell, ring r = 0, 1, 2) a polytope in mesh space: vertex count `u8`, triangle count
   `u8`, vertices as three `f16` rounded outward (6 B), triangle indices as `u8`. The measured polytope has 47 vertices
   (max 48), so about 92 triangles: 0.56 KB; 144 cells x 3 rings = **about 240 KB a mesh** against atlases of 6 to 89 MB.
   Rings: the instance's cone half angle `asin(R_box / D)` against the cell spacing picks r (0: 3 views, 1: 7, 2: 19).
   `BLOCKS_VERSION` stays 1 and a file without the section is valid; `FORMAT_VERSION` (4) and `Identity.shape` are
   untouched, so no stored atlas goes stale and nothing is rebaked.
2. **Bake step.** From the same level-0 depth and coverage the march reads (decoded BC5 for a stored file, the raw texels
   straight after a bake): per view, the covered texels' shell as 4x4 block corners, 96 extreme points, margin corners; per
   (cell, ring) the 13-direction bounds of the union in mesh space, the polytope's vertices by intersecting plane triples
   and its triangles. About 0.3 s of CPU for the largest atlas (1.3 G dot products, estimated from the tool's per-view
   cost), against 1.2 s or more of GPU bake.
3. **AssetPreparer product.** Not a new preparer: a second job in `impostor_prepare::jobs` that the same preparer declares
   when the stored file lacks the section or has another `HULL_VERSION`. Key: the atlas `shape` plus `HULL_VERSION`. It
   reads the stored file, derives, rewrites it (atomic replace) and takes no GPU. Packaging runs it before the cook like
   every job (`.agents/ASSET_PREPARATION.md`); a game prepares nothing, takes the section when shipped and draws the box
   otherwise (reported once, as a missing atlas is). Disk: +0.24 MB a mesh inside the impostor store's declared cap
   (`.agents/DISK_USAGE.md`); check that the cap counts it.
4. **Shader and host.** `impostor_march.wgsl` stays as is. A new `vs_hull` beside `vs_main` and `vs_far`: binding 7 of
   group 1 (`impostor_hulls`, `array<u32>`; only the entries that read it need it in their layout), picks the cell and ring
   from the eye in mesh space (as `impostor_pick_view` does), reads the triangle list, **pads to a fixed 96 triangles so
   the indirect draw argument stays one constant** (276 vertices an instance against 36: 10 k near instances is 2.8 M
   vertex invocations, 0.05 to 0.1 ms, estimated), mirrors the winding as `impostor_corner` does, and pushes each vertex
   outward by the level's margin minus the baked one. Near bands use it back-face culled; far bands keep the rectangle
   unless the same polytope's eye-facing 12-gon wins (it is 0.78 against the rectangle's 1.23 at 30 R). The conservative
   depth rule holds: every hit lies behind the polytope's front face because the polytope contains the shell.
   An atlas without the section uses `vs_main`.
5. **Bit identity.** The hull is a superset of the covered texels with 1 texel for the bilinear read, `2 * 2^level` for the
   level marched, and 0.03 radius of depth (the march's own pads), so a pixel's march meets the same surface. The ray does
   not depend on the proxy (step 0, as built below), so the G-buffer is byte identical between box and hull.

## As built: step 0, the ray from the pixel (2026-12-22, Plugin_Meshes#64)

`impostor_ray(inst, pixel, key)` (`impostor_ray.wgsl`) makes origin and direction from the camera and the pixel centre, in
mesh space, from the projection's own terms (so its jitter and an eye's off-centre terms are the rasteriser's). It is the
one ray of the raster drawer, its debug views, the compute march and its resolve; the separate `impostor_pixel_through` and
the proxy point varying are gone. An orthographic ray starts four radii before the mesh, so a far camera plane loses no
precision. The proxy now only says which pixels march. Today's output changes once, by rounding.

Tests (`tests/gbuffer_proxy.rs`): the box, rectangle and hexagon proxies draw the same G-buffer byte for byte, and the ray
is checked against one worked out in double precision for perspective, jittered, off-centre and orthographic cameras, with
a turned, unevenly scaled and mirrored instance. Shadow casters still march from the box's interpolated point
(`impostor_shadow.wgsl`): their seed is the light-plane texel of that point.

## Verification plan

- **Superset test (CPU, per atlas, gate).** For each stored atlas and 10^6 random rays through its box (random picks, all
  levels the march reads), whenever `helio_impostor_bake::reference` reports a hit, the ray meets the ring polytope of its
  cell and ring (after the vertex rounding). Exact, no tolerance. Run on the 16 forest atlases as a test that skips when
  the project is absent, and on the synthetic torus of `tests/impostor_prepare.rs`.
- **G-buffer byte identity (GPU, 4090 smoke, per `RENDER_REGRESSION.md`).** Same camera and frame index, hull on against
  off, three forest views (walk, canopy, aerial) and the VR mirror view: G-buffer and depth read back, equal bytes after
  step 0. If step 0 is not taken: the differing pixels, which must be under the noise floor in the suite's case file.
- **Cost.** Interleaved A/B, pipelined GPU time of `ImpostorGBuffer` over at least 20 alternations on the same three views
  at 3440x1440, plus the pass's fragment and step counters (the figures above: fragments, hits, steps), through the MCP
  stats, not the Tasks panel. Report fragments and GPU time together; a fragment saving that does not move the GPU time
  is the answer, not a failure.
- **Failure checks.** An atlas without the section draws the box; a damaged section is refused, not uploaded; a mirrored
  instance and an instance in a rotated coordinate space show the same pixels as the box.

## Risks

- The saving is fragments, and the pass may be partly raster bound. The estimate range is wide.
- The vertex pull is per instance and fixed at 276 vertices; if near instance counts grow to 100 k it is 28 M vertices.
  A coarser DOP (9 directions, about 24 vertices) halves it and costs a few points of area (not measured).
- Rings are a few points worse than the exact cone set; the margin grows with level.
- Small meshes (frames of 64 texels or less) get nothing; they can opt out per atlas by a flag in the section.
- The step 0 change is one more reference refresh.
- Two shadow paths draw proxies too and are not covered here.

## Design (AAA comparison, as `helio-architecture` asks)

How others solve it: impostors that are cut out as tight polygons or billboard clouds (Decoret et al., "Billboard Clouds
for Extreme Model Simplification", SIGGRAPH 2003) fit planes to the surface and drop everything outside them; relief
impostors and displacement mapping (Policarpo and Oliveira, "Relief Mapping of Non-Height-Field Surface Details", 2006)
march a depth texture and start from the surface's bounds, with hierarchical min/max depth (quadtree or cone stepping,
Drobot and Dummer) to skip empty space; k-DOPs (Klosowski et al., 1998) are the standard tight convex bound with a
cheap fit. Sprite and particle systems in shipped games commonly replace a quad by a tight cut-out polygon of its alpha
to cut fill; the same idea here, with views in place of one image. (Citations from memory; not re-read here.)
Where each breaks: tight polygons per view assume one view; a stochastic view pick makes the union the proxy, which is
why the per-view silhouette gains so little. Hierarchical depth skips empty space per ray and needs no proxy, at a fetch
per fragment.

Why this: the DOP is a convex superset with a stored size of 0.24 MB, exact enough that the result is bit identical, and
generic (an atlas of any plugin that stores the section gets it). Per-frame cost is per visible near instance. The
alternative that scales better is the early-out: 55 to 67% of launched fragments are provably misses (rows "ideal mask"),
and a coarse per-view occupancy grid with min/max depth tested by a short DDA would reject them with a fetch or two
instead of 7.9 steps. It is the better lever and is not measured here beyond that bound.

Deleted: nothing yet. If built, `vs_far`'s rectangle goes where the hull's 12-gon replaces it.
Verified: area arithmetic only, on 16 real atlases and two real species layers (this document). Nothing on a GPU.
