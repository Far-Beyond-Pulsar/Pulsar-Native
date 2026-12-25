# Clade research: published techniques for close-range real-geometry foliage

Written 2026-12-10. Documents only: no source file, build, editor or GPU was touched. It answers one question
from `CLADE_PLAN.md` ("As built", M1.B): a beech passes the fidelity gate at the hand-over with 2.83 M real
triangles (bark 1.81 M, leaves 1.02 M) against the full 52.5 M-triangle source, but the near field allows about
364 k per plant (8 M over the ~22 canopy plants of M0.1). Naive leaf thinning (1.5 px: 6/16 cameras), coarser bark
(x2: 5/16, x4: 0/16), CPU Hi-Z (1 to 3% culled) and flat cards (about 9% of the area lost, then removed on the
user's direction) all failed. Which GPU stage bounds the cost is not measured.

Rules this document follows:

- No engine or competing product is named. A technique is described ("a commercial virtual-geometry system's
  published foliage method") and cited by author, venue, year and URL. Some URLs contain product names; they are
  given as they are because they are the citation.
- Every source line says whether its URL was fetched in this session (**confirmed**), found only through a search
  index because the site refused the fetch (**indexed**, 403 or redirect), or recalled and not opened
  (**unconfirmed**). Numbers are the source's own; numbers this document derives say "arithmetic".
- Summaries are in our own words.

## 0. What the measurements already tell us (read before the techniques)

1. **The unit is wrong for half the plant.** At the hand-over a beech is a few hundred pixels across. Its
   168,489 leaf placements and the thin twigs of its 742 branch placements are mostly below one pixel. A
   sub-pixel element cannot be drawn "correctly" as triangles at any count below the source: either it is drawn
   (cost per element) or it is dropped (coverage lost). Every published system that handles this case stops
   drawing sub-pixel elements individually and draws the **aggregate** instead: a statistical stand-in for many
   elements (voxels with coverage, points, or a stochastic subset with corrected area). Our level chain is per
   piece, so it never reaches that representation. This is the single largest finding (techniques T1 to T5).
2. **Triangle count is not the cost; we have not measured the cost.** Arithmetic from M0.1: the canopy station
   draws 22 beeches of 2.0 M triangles (44 M) in 4.0 ms of `GBufferClassicSources`, about 11 G triangles/s through
   the hardware path, alpha-tested, at 0.9 MP. If that rate held, 22 x 2.83 M = 62 M triangles would cost about
   5.6 ms; the +1.0 ms gate (b) allows about 11 M, which is 500 k a plant, near the plan's 364 k. Whether the 4.0 ms
   is vertex/primitive setup, rasterization of tiny triangles, quad-shading waste or the alpha test is what
   section 5's test finds. Published software rasterizers are about 3x the hardware path on pixel-sized
   triangles (T7), which would move the budget by the same factor.
3. **Hi-Z failing is the published expectation, not a bug.** Porous aggregates do not occlude at pixel scale;
   the published systems do not rely on occlusion culling for crowns. They rely on drawing less (aggregates) and
   on front-to-back ordering inside the aggregate (T1, T9).

## 1. Table of techniques (a)

Legend for "real geometry": **yes** = triangles of the source shape (possibly simplified, instanced, enlarged);
**volumetric** = a 3D aggregate with coverage (voxels, points), not a flat card, rendered in 3D with depth;
**no** = flat cards or planes (excluded inside the hand-over by the user's direction; the impostor stays the only
flat tier).

| # | Technique | Source | Problem it solves | Published numbers | What it costs | Real geometry |
|---|---|---|---|---|---|---|
| T1 | Per-cluster voxel aggregates inside a virtual-geometry hierarchy (near-pixel 4x4x4 bricks, chosen where voxel error < triangle error) | Commercial virtual-geometry system, public foliage documentation, 2025 | Sub-pixel leaves and twigs lose coverage when simplified as triangles; flat cards fail edge-on | Example tree 41 M triangles, 12 parts, 2,160 part instances, 850 bones; largest demo tree 3.5 GB to 29 MB on disk; one tree's streamed memory in a view 36 MB to 2.7 MB; 500 k instances of dozens of tree variants at 1 to 10 M polygons each; 100 k bones updated in 0.1 ms | A second raster path (voxel clusters binned separately, special shader, front-to-back depth buckets); per-voxel normal distribution (stored in vertex colour alpha); the docs flag it experimental | volumetric (trunk and large surfaces stay triangles) |
| T2 | Assemblies: a plant as instanced parts, part transforms composed during cluster-hierarchy traversal, no duplicated geometry | Same documentation, 2025 | Memory and disk of instanced plants; culling and LOD per part without expanding instances | Up to 65 k part instances per assembly; disk 3.5 GB to 29 MB (with T1) | Small extra cull cost per traversal step | yes |
| T3 | Hybrid mesh-volume LoD: surfaces larger than the target resolution stay meshes (edge-collapse, prefiltered normals and albedo); sub-resolution detail becomes a heterogeneous microflake volume with an occlusion-preserving voxelization | Loubet, Neyret, CGF (Eurographics) 2017 | All-scale prefiltering of complex assets such as trees | Not retrieved (403); a 2022 competing paper reports it over-blurs leaves at coarse scales | Volume representation and a volume renderer (offline in the paper) | volumetric for sub-resolution, mesh for the rest |
| T4 | Stochastic simplification / stochastic pruning of aggregate detail: draw a random subset of elements, scale survivors to keep area, adjust colour to keep contrast, amount by screen size | Cook, Halstead, Planck, Ryu, SIGGRAPH 2007 (TOG 26(3)) | Aggregate detail (many small elements) that element-wise simplification cannot reduce | Paper not retrieved (Pixar library redirects); abstract confirmed | Visible noise when the subset changes; correlated or structured elements need care | yes (subset of real elements) |
| T5 | Points and lines for plants: polygonal plants reduced to point (leaf) and line (stem) primitives by a hierarchy, weighted by visual importance | Deussen, Colditz, Stamminger, Drettakis, IEEE Visualization 2002 | Interactive rendering of plant populations | Not retrieved | Shading of points/lines must match the mesh; gaps or bloat at transitions | volumetric (points), lines for twigs |
| T5b | Point-based trees on a grid of triangle+point cells, rear and inner cells rendered coarser | Gilet, Meyer, Neyret, EG Natural Phenomena 2005 | Landscapes of trees | Not retrieved | As T5 | volumetric |
| T6 | View- and model-dependent pruning of botanical scenes (adds occlusion and global view information to pruning) | Neubert, Pirk et al., CGF 2011 | Thousands of complex trees in real time | PDF fetched, text not extractable | Selection pass per view | yes |
| T7 | Software rasterization of pixel-sized triangles in compute (64-bit atomic depth+id into a visibility buffer); hardware raster for larger triangles | Karis, Stubbe, Wihlidal, SIGGRAPH 2021 Advances; Schütz, Lipp, Kristmann, Wimmer, arXiv 2026 | Hardware rasterizers waste work on micro-triangles | About 3x the hardware path on average for pixel-sized triangles (as reported by the 2026 paper about the 2021 system); the 2026 rasterizer is 2 to 5x the hardware path on unique meshes, up to 12x on instanced meshes, and about 10x slower than hardware on low-poly meshes | 64-bit atomic min/max (or a tiled fallback); a visibility-buffer shading pass | yes |
| T8 | Visibility buffer: store triangle/instance ids, shade once per pixel afterwards | Burns, Hunt, JCGT 2013 | Overdraw shading cost, G-buffer bandwidth | Not retrieved | A resolve and material-binning pass | yes |
| T9 | Dense-overlap tiles: re-resolve tiles with pathological overdraw by a front-to-back depth peel over the real triangles | Ours (`helio-pass-vg-dense`), built; same aim as T1's front-to-back depth buckets | Depth complexity of crowns seen through crowns | Not measured on trees | A tile classify and peel pass | yes |
| T10 | Ray-traced forests: automatic clustered LOD, edge contraction modified to keep isolated leaves and needles, opacity micromaps on proxy boxes for twigs and leaf clusters, instance merging, partitioned top-level structure | van Antwerpen, Gautron, Biddulph, Kubisch, Schmid, Stich, Proc. ACM CGIT 2026 (DOI 10.1145/3820021) | Path tracing 60 M animated plants | 5 x 5 km, 60 M plants, 230 production plants, 60 fps on one RTX 4090 at 2560x1440 (upscaled), 1 spp, two bounces; LOD error limits 1 px for edge contraction and 4 px for micromaps and instance merging; per-plant LOD choice offline in about 70 s for all 230 | Ray tracing hardware; opacity micromaps | yes near; **no** (micromap proxy planes, three planes for the last LOD) at mid and far |
| T11 | Deformable tetrahedral cages: animate a cage, keep the dense mesh and its BVH static | Gruen, HPG 2026 | Ray tracing animated foliage | 25 k plants; 2.8 G full-LOD triangles reduced by LOD to 500 M animated triangles a frame; 60+ fps at 1080p on an RX 9070 XT; BVH memory 80 GB to 1.7 GB; BVH update 300 ms to 3.3 ms | Ray-space transform per cage | yes |
| T12 | Hierarchical leaf LOD forest traversed per frame by mesh shaders; base leaves near, merged quads coarser | Hu, Shao, Zhan (Tencent), GDC 2023, interview 2023 | Dense leaf rendering on high-end GPUs | 2,000 trees (500 copies of 4 models), one scene about 600 M triangles, RTX 3090: 2.5 ms foliage and 630 MB against 5.7 ms and 1,146 MB for a commercial triangle-cluster virtual-geometry system of that time (self-reported) | Mesh shaders; baked quad textures | yes near; **no** (merged quads) coarser |
| T13 | GPU tree generation each frame with work graphs and mesh nodes, continuous LOD and tessellation | Kuth, Oberberger, Faber, Pfeifer, Tabaei, Baumeister, Meyer, HPG 2025 | Memory of procedural trees | Teaser scene's unique trees generated and drawn to the G-buffer in 3.13 ms on an RX 7900 XTX | Work graphs with mesh nodes (not available in wgpu) | yes |
| T14 | Hashed alpha testing (and stochastic alpha) | Wyman, McGuire, I3D 2017 | Alpha-tested foliage vanishing under minification; flicker | Not retrieved | Noise resolved by temporal accumulation | n/a (cut-outs) |
| T15 | Alpha distribution: preprocess alpha so alpha testing gives the expected coverage at every mip | Yuksel, Proc. ACM CGIT (I3D) 2018 | Cut-out coverage loss at distance | Not retrieved | Texture preprocess only | n/a (cut-outs) |
| T16 | Cluster culling with normal cones, small-primitive culling (triangles that hit no sample are dropped), compute pre-pass | Wihlidal, GDC 2016 | Wasted vertex and raster work on back-facing and tiny triangles | Cluster sizes 64 (consoles) to 256 (sweet spot); no cluster-only timings published | A compute pass | yes |
| T17 | GPU-driven pipeline: instance and cluster culling, two-phase occlusion, indirect draws | Haar, Aaltonen, SIGGRAPH 2015 Advances | CPU draw cost, culling at scale | Not retrieved this session | As built in our stored cull | yes |
| T18 | Neural prefiltering on a sparse multi-level voxel grid that keeps correlation along rays | Weier, Zirr, Kaplanyan, Yan, Slusallek, SIGGRAPH 2023 (TOG 42(4)) | Prefiltered LOD of aggregate assets without light leaks | 70 to 95% compression, about 25% better quality than prior work, 10 to 20 min training per network, interactive to real time | Neural inference per sample; path-tracing setting | volumetric |
| T19 | Sparse voxel octree with sub-voxel Gaussian/normal descriptors; SGGX microflake normal distribution | Heitz, Neyret, HPG 2012; Heitz, Dupuy, Crassin, Dachsbacher, SIGGRAPH 2015 | How a voxel stores many surfaces with different normals (the shading of T1) | Not retrieved | Per-voxel moments | volumetric (shading model) |
| T20 | Appearance-driven simplification (differentiable rendering fits mesh and material to images) | Hasselgren, Munkberg, Lehtinen, Aittala, Laine, 2021 (arXiv; EGSR 2021 unconfirmed) | LOD of aggregate geometry by image error | Abstract only; aggregates named as a use case | Optimization per asset (minutes to hours) | yes (fitted triangles, possibly with learned alpha: unconfirmed) |
| T21 | Foliage simplification by leaf collapse (two leaves merged into one of the combined area), view-dependent multiresolution leaves | Remolar, Chover, Belmonte et al., Eurographics short 2002 and later | Leaf count reduction | Not retrieved | Merged leaves are quads | **no** past the first collapse (cards) |
| T22 | Billboard clouds | Décoret, Durand, Sillion, Dorsey, SIGGRAPH 2003 | Extreme simplification | (see plan section 10) | Planes | **no**: rejected by the team; measured here at about 9% area lost (M1 pre-work) |

## 2. Each technique mapped onto our pipeline (b)

Our pipeline, as read for this document:

- **Source:** `.plantsrc` v1 (`helio-clade-format`, module `source`): meshes, prototypes (a branch with its
  leaves), placements. Beech_B: 4 prototypes (3 branches, trunk), 743 placements, 177 k triangles stored,
  52.5 M drawn. Nested leaf instancers are expanded inside each branch prototype.
- **Cook:** `helio-clade-build` (`plugins/vendor/meshes/plant/build`): per-piece levels by halves, then
  vertex clustering with measured deviation, `grow` for foliage, rank thinning, bark error scale.
- **Gate:** `tests/plant_fidelity.rs`, 48 cameras x 3 distances, 16 R2-jittered frames averaged (the stand-in for
  TSR), pass = no worse than the quarter-pixel floor on IoU, colour mean and p99, area within 1.5%.
- **GPU paths that exist:** the shared classic G-buffer drawer (`feature/gbuffer`), the stored near pass, the
  impostor tier (hemi-octahedral atlas, per-pixel dissolve), and the VG pipeline: `vg-cull`; `vg-raster` (tier 1
  hardware raster by vertex pulling into an `R32Uint` visibility target; tier 2 compute micro-polygon raster with
  64-bit `atomicMax`, and a tiled fallback with no 64-bit atomics that writes byte-identical keys; masked variants
  for cut-outs; overlap counters per tile); `vg-dense` (tier 3 dense tiles: exact tiled depth peel without int64,
  or primary rays through instance proxies); `vg-shade` (visibility resolve with exact barycentrics, material
  binning, the classic G-buffer evaluator spliced in, all eight targets written).
- **GPU features (wgpu 31.0.1, our fork `helio/v31.0.1`):** `SHADER_INT64 | SHADER_INT64_ATOMIC_MIN_MAX` is an
  optional feature Helio requests when the adapter has it (`helio/src/renderer/config.rs:73`), with VG's tiled
  fallback otherwise. `EXPERIMENTAL_MESH_SHADER` exists in the fork; its docs say naga translates mesh shaders
  only on Vulkan, other platforms need passthrough shaders, and it is native-only and experimental. Work graphs
  are not exposed. Ray queries are used by `vg-dense` RT and the impostor tracer. Opacity micromaps: not found in
  the fork's feature list (not searched exhaustively; treat as absent).

**T1 Voxel aggregates per cluster.** The single published technique aimed at exactly our failure (sub-pixel
leaves and twigs whose coverage matters).

- How it maps: a new **level kind inside the Clade chain**, not a new tier. For each branch prototype (beech:
  3; hazel: 8 twig prototypes), the cook builds, at each coarse level, both the triangle level (as now) and a
  voxel level: the prototype's leaves and twigs (and bark below a radius) voxelized into 4x4x4 bricks whose cell
  is the level's error size. Each voxel stores coverage (a fraction, so thin twigs and gaps survive as partial
  opacity), a mean albedo, and a normal distribution (SGGX-style second moments, T19, or the documented
  "stochastic normal per pixel"). The cook picks voxels for a cluster only where its measured voxel error is lower
  than the triangle error at the same projected size: the documented rule, and exactly what `plant_fidelity.rs`
  can measure per level.
- Draw: voxel clusters are binned apart and drawn front to back. Portable path: a compute kernel in the
  `vg-raster` software tier writing the same 64-bit keys (or the tiled fallback without int64), resolved by
  `vg-shade` into the shared G-buffer. Partial coverage becomes a stochastic per-pixel decision (hash of
  voxel, pixel, frame) that TSR resolves, the same mechanism as our dissolve and hashed alpha (T14). No mesh
  shaders needed.
- Harness: the CPU rasteriser needs a voxel brick rasteriser (ray-box per pixel against the bricks of a cluster,
  coverage as a hashed per-frame decision so the 16-frame resolve averages it).
- Where it breaks: when a voxel is larger than the smallest visible gap pattern (crown looks solid); lighting of
  thin leaves (transmission) differs from a volume; shadow maps of voxels (coverage must be thresholded or
  hashed). Our impostor bake already carries crown-level occlusion; the voxel albedo must use the same material
  graph (plan 3.7).
- One-owner note: the plan's 3.0 rejected "a voxel tier" as a second far representation. This is not that: it
  is a level inside the Clade chain within the hand-over, which is where the published system uses it. It
  needs the user's decision (section 3, step 3).

**T2 Assemblies.** Already our structure (`.plantsrc` prototypes and placements). What the published method adds:
the part transform is composed while traversing the cluster hierarchy, so a part's clusters exist once on disk
and in memory. Maps to plan 3.4's composed instance fetch and two-level cull (branch then part). Our choice of
classic drawer for parts vs routing parts as VG instances (as smart parts, since removed, intended;
`VG_SHAPE_FIDELITY.md`) should go the VG way if T7 is adopted: the VG cull already traverses clusters per
instance. The documented wind path uses a bone hierarchy (skinning) so cluster bounds stay tight; our plan 3.6's
branch-node wind is the same idea and should compute cluster bounds from the branch transforms, not from a
padded box.

**T3 Hybrid mesh-volume LoD.** The academic statement of T1's split: what is larger than the target resolution
stays mesh, what is below it becomes volume. It gives the rule for **bark**: trunk and branches whose radius
projects above about one voxel stay triangles (our 3.34 M to 1.81 M bark levels shrink because sub-voxel twig
tubes leave the triangle set); sub-voxel twigs enter the aggregate with their coverage. This is the published
answer to "thin twigs contribute coverage" (M1.B) and to "bark x2 loses 1.7% area". The microflake volume of the
paper is offline-rendered; take its split rule and occlusion-preserving voxelization, render with T1's bricks.

**T4 Stochastic pruning.** We already have its core (stable `rank_of`, `1/sqrt(d)` enlargement, from smart parts).
Missing pieces from the paper:

- **Contrast preservation:** survivors' colours are pushed away from the mean so the variance of the pruned set
  matches the full set (the averaged picture otherwise goes flat). This attacks the colour and p99 terms where
  thinning failed.
- **Pruning applies to any small element**, so twig segments (bark pieces under a pixel) can be pruned with
  width-preserving enlargement, the plan's next step 1.
- **Temporal variant (not in the paper; an inference from T14 and our TSR):** offset the rank threshold per frame
  (a rotating hash), so each frame draws a fraction d but successive frames draw different subsets. TSR then
  integrates the full set's coverage. The harness already averages 16 jittered frames, so it can measure this
  directly by giving each frame a different rank seed. Risk: TSR history rejection under motion makes it noise;
  needs the in-editor A/B (`CLADE_PLAN.md` M0.5 revision).
- Cost: none on the GPU beyond the cull's rank test; a cook-time colour statistic per prototype.

**T5, T5b Points and lines.** A volumetric aggregate like T1 without bricks. Lines for stems is the useful idea:
a sub-pixel twig tube drawn as a line with coverage = projected width (hashed per pixel). Portable via the
software raster tier (a line is a thin quad, or a direct compute splat). T1 subsumes it with one data structure;
keep points/lines as the fallback if brick rasterization costs more than measured.

**T6 View-dependent pruning.** Prune more on the far side of the crown and inside it (statistically less
visible). Maps to the cull: a per-part depth weight on the density `d` (parts behind the plant's centre plane
thin first). Cheap; unproven against our floor gate (the outer-first variant hurt: `VG_SHAPE_FIDELITY.md`
"Silhouette-first thinning"). Test it in the harness before trusting it.

**T7 Software raster of tiny triangles.** Built in our VG (`vg-raster` tier 2, with the int64 path and the tiled
fallback). The Clade plan routes parts to the classic hardware drawer (plan 3.4), which pays hardware-raster
cost per micro-triangle and 2x2 quad shading per pixel-sized triangle. Routing Clade clusters through the VG
cull/raster/shade path keeps the same G-buffer (vg-shade writes it with the classic evaluator) and takes the
published ~3x on pixel-sized triangles. Needs: Clade prototype levels cooked as VG clusters (128-triangle
clusters, our `helio-vg-build`), parts as VG instances, and the composed transform in `vg-cull`. Alpha-tested
leaves use `vg_sw_raster_masked.wgsl`, but the cook should prefer opaque leaf outlines (plan 3.2 step 4) so the
masked tier is rare.

**T8 Visibility buffer.** Built (`vg-shade`). Removes the overdraw shading cost of crowns (depth complexity about 4,
plan 1.3) and quad waste on tiny triangles.

**T9 Dense-overlap tiles.** Built (`vg-dense` 3-NonRT). For crowns seen through crowns, tiles flagged by the
raster's overlap counters are re-resolved front to back. This is our equivalent of T1's front-to-back voxel
buckets and of an occlusion cull that works inside a porous crown, because it rejects per pixel, not per sphere.

**T10 Path-traced forests.** Useful ideas that keep real geometry: (1) the simplifier is changed so isolated leaves
and needles survive (they are not collapsed to nothing, which is the area-loss failure our `deviation` fix
caught); (2) **instance merging** at the first LOD step: many small instances become one merged mesh simplified
as a whole, error-bounded at 4 px in their case. For us, merging a branch prototype's leaves and twigs before
simplifying (rather than per piece) lets vertex clustering use the whole aggregate. Rejected part: opacity
micromap proxy planes (cards). Not portable: micromaps are not in our wgpu.

**T11 Tetrahedral cages.** Ray-tracing only; relevant later for the ray scene and GI seeing parts (plan 3.6
excludes parts from the ray scene in v1). Record only.

**T12 Leaf LOD forest.** Its near tier (real base leaves, GPU-traversed hierarchy) is what our cull does; its
coarser merged quads are cards (rejected). Its numbers are a useful warning: a triangle-cluster virtual-geometry
system of 2023 spent 14 ms of a 27 ms frame rasterizing foliage on an RTX 3090 (self-reported). Triangle clusters
alone did not solve foliage; that system's vendor added T1 later.

**T13 GPU tree generation.** Needs work graphs; not portable to wgpu. Record only.

**T14, T15 Alpha.** Only for leaves that remain cut-outs. Hashed alpha is built (`foliage.near_leaf_alpha`
`hashed`). Alpha distribution (T15) is a cook-time texture preprocess with no shader change and should be applied
to every cut-out leaf texture the cook keeps, and to the shadow pass's fixed alpha test (plan 3.6), where hashed
alpha cannot be used.

**T16 Small-primitive and cone culling.** Applies to the hardware path only. If parts stay on the classic drawer,
add per-cluster normal-cone rejection (half of a two-sided leaf set is not back-facing, so the gain on leaves is
small; on bark tubes it is about half) and drop triangles that cover no sample in a compute pre-pass. Superseded by
T7 for sub-pixel clusters.

**T17 GPU-driven pipeline.** Built (stored cull). Two-phase Hi-Z stays off for crowns by default (plan 3.4 already
has it off); measured 1 to 3%.

**T18, T19 Neural and microflake prefiltering.** T19's per-voxel normal distribution is the shading model T1
needs; take SGGX moments (6 values, quantized) or a stochastic normal per pixel. T18 is offline/path-tracing
quality work: record only.

**T20 Appearance-driven simplification.** An optional cook stage: fit a prototype's coarse level by image error
from many views instead of geometric error. It would replace our halving plus `grow` with a fit that targets the
gate's own metric. Cost: a differentiable rasterizer in the cook (CPU or GPU), minutes per prototype (few
prototypes: 3 for beech). Unproven for us; after T1 and T4.

**T21, T22** Rejected (cards).

## 3. Ranked recommendation (c)

Order: what costs least and can be measured on the CPU harness first, then the GPU path, which needs the M2
pipeline anyway. Gains are arithmetic estimates from our measurements and the sources, not measurements; each
step's gate is `plant_fidelity.rs` (within floor at all 48 cameras and 3 distances) plus, for GPU steps, the
interleaved editor A/B of M0.1.

0. **Measure which GPU stage bounds the cost** (section 5). One or two days. It decides whether step 4 is worth
   3x or nothing, and whether "364 k triangles" is the right budget unit. Do it before freezing `.clade`.

1. **Complete stochastic pruning (T4) with the temporal variant; apply it to twigs (T3's split rule).** Cook and
   harness only.
   - Leaves: per-frame rotating rank seed plus contrast preservation. M1.B's 1.5 px thinning already took foliage
     from 1.02 M to 0.30 M and missed the floor by 0.004 IoU at the hand-over with a fixed subset; a subset that
     changes per frame should restore the averaged coverage. Expected: foliage 1.02 M to about 0.3 to 0.5 M.
   - Twigs: bark pieces whose radius projects under about 0.5 px are pruned by rank with width-preserving
     enlargement (or, if T1 is accepted, move to step 3 instead). Expected: bark 1.81 M to about 0.8 to 1.2 M
     (unknown: the share of bark triangles in sub-pixel twigs is not measured; measure it first, it is one
     histogram in the cook).
   - Expected total: 2.83 M to about 1.1 to 1.7 M. Risk: TSR in motion; hand-over IoU.

2. **Instance merging before simplification for coarse levels (T10).** Cook only. For each branch prototype's
   coarsest triangle levels, merge its leaves and twigs and simplify the aggregate (meshoptimizer sloppy with
   prune, measured deviation, `grow` on foliage area) instead of each piece alone. Expected: modest (bark levels
   stop at 1.6 to 2.2 k triangles per branch because each tube is simplified alone); 10 to 30% further,
   unproven. Cheap enough to try in the same harness session as step 1.

3. **Voxel aggregate levels for branch prototypes (T1 with T3's split and T19's normals).** Cook, harness, then a
   software-raster kernel. **Needs the user's explicit decision** (a volumetric level inside the hand-over is not
   a flat card, but it is not triangles either; one confirmation for this item alone).
   - Expected at the hand-over: the aggregate's cost follows occupied voxels, not elements. Arithmetic for the
     harness view (bounding diameter 200/720 of 768 = 213 px; beech crown about 12 m wide x 18 m tall in a 25 m
     sphere, so about 100 x 150 px): at 1-px voxels the crown's voxel grid is about 1.5 M cells; with 10 to 30%
     occupied in the leafy shell, 0.15 to 0.45 M voxels, about 2 to 6 k bricks; at 2-px voxels, 8x fewer. Plus
     the trunk and thick branches as triangles (115 k trunk + thick bark, a few hundred k). Expected total: about
     0.3 to 0.6 M primitives, and it falls 4 to 8x per halving of the projected size (triangle levels fall far
     slower: beech went 5.32 M, 3.79 M, 2.83 M over 25%, 50%, 100%).
   - Unproven: voxel rasterization cost against a triangle; the floor gate with partial-coverage voxels; colour
     match of leaf transmission.

4. **Route Clade clusters through the VG raster and shade path (T7, T8, T9).** GPU, mostly built. Expected:
   about 3x cheaper per pixel-sized triangle than the hardware path (published average), so the hardware-equivalent
   cost of whatever steps 1 to 3 leave drops by up to 3x if step 0 shows raster or quad shading bounds the cost,
   and by little if vertex fetch or the cull bounds it.
   - Changes to the plan: prototype levels cooked as VG clusters; parts as VG instances with the composed
     transform in `vg-cull`; the classic-drawer `mesh_instance_fetch` (plan 3.4) becomes unnecessary for parts
     (keep it only if step 0 shows the hardware path is not raster-bound).

**Combined expectation (arithmetic, unmeasured):** 2.83 M -> step 1 about 1.4 M -> step 2 about 1.1 M -> step 3
about 0.3 to 0.6 M primitives -> step 4 about 0.1 to 0.3 M hardware-triangle-equivalent cost. Steps 1 and 4 alone
(no voxels, if the user refuses step 3) give about 1.1 to 1.7 M real triangles at about 0.4 to 0.6 M
hardware-equivalent, near but above the 364 k budget; gate (b)'s +1.0 ms arithmetic (about 500 k a plant at the
measured 11 G triangles/s) would then hinge on step 0.

**Not recommended:** Hi-Z for crowns (measured 1 to 3%; published systems do not use it there), flat cards,
billboard clouds, leaf collapse into quads, opacity-micromap planes, mesh shaders (experimental in our wgpu,
Vulkan-only through naga), work graphs (absent).

## 4. Where our situation differs from the published settings; what is unproven (d)

- **Our gate is stricter.** We require "no worse than a quarter-pixel move" at 48 cameras against the full source.
  The published systems report no such gate; the voxel documentation claims "no visible pops" and silhouette
  preservation, not an image-difference bound. Step 3 may pass the floor only at a voxel size below 1 px, which
  costs 8x per halving.
- **The hand-over is close.** Published voxel switching happens where voxel error beats triangle error, typically
  at distance. Our hand-over (200 px for a 25 m tree) may be inside the range where the published system still
  draws triangles. Unknown until step 3 is measured.
- **Our temporal stand-in is a 16-frame static average.** TSR rejects history on motion; any stochastic method
  (steps 1 and 3, T14) will look noisier in motion than the harness says. Only the editor A/B shows it.
- **Hardware rate.** The 11 G triangles/s is derived from one station's pass sum with alpha test on, not a
  controlled measurement; the published 3x is for another system on other hardware.
- **Our sources are scans with authored instancing (32 prototypes, 168 k placements) and generated species;** the
  published foliage example is 12 parts and 2,160 instances. Our part counts are higher, so per-part cull cost
  matters more (plan 3.4 keeps a branch level for that).
- **Shadows.** Published: animation off at distance for shadow-map cost. Voxel shadows (coverage in a depth map)
  are not described in what was read; ours would need a hashed or thresholded coverage in the shadow pass.
- **Lighting.** Leaf transmission through a voxel aggregate vs real leaves: not described in the sources read.
- **Not retrieved in full:** the 2021 virtual-geometry talk (PDF over the fetch limit), Cook 2007's numbers,
  Loubet-Neyret, Deussen, Gilet, Neubert, Burns-Hunt, Wihlidal's slides. Their claims above are from abstracts,
  indexes or (marked) memory.

## 5. First test: which GPU stage bounds the near-field cost (e)

Goal: decide among vertex/primitive (setup, vertex fetch), raster (tiny triangles, coverage), fragment (quad
shading, alpha test, G-buffer writes) and cull. Uses only what exists: the editor through the MCP, the canopy and
floor stations of `bench\cameras\forest_ref_layout.json`, `switch_pixels` 200 (near field on, M0.1: 22 beeches,
`GBufferClassicSources` about 4.0 ms; floor 138 plants, 7.6 ms). Interleave every A/B (A, B, A, B), 12 s settle,
two 5 s `show_performance` windows each, as M0.1 did (noise 0.2 ms).

| # | Change (one at a time) | If the near pass time... | ...then the bound is |
|---|---|---|---|
| 1 | Render scale 100% vs 50% (internal pixels / 4; triangles unchanged, each triangle 4x smaller in area) | barely moves | per-triangle (vertex, setup, primitive) |
| | | falls about 4x | per-pixel (fragment, ROP, G-buffer bandwidth) |
| | | rises | tiny-triangle raster / quad waste (smaller triangles get worse) |
| 2 | `foliage.near_leaf_alpha` `test` vs `hashed` vs alpha test disabled on the leaf material (opaque cut-out, wrong look, measurement only) | falls with no test | alpha test (early depth lost, discard) |
| 3 | Same plants, coarser levels with the same coverage: draw today's `.mesh` vs a reduced variant of the same tree at about half the triangles (bench variants beech C/D, or the cook's pe 1 vs pe 0.5 once the GPU path exists) | halves | per-triangle |
| 4 | Depth-only draw of the near sections (a debug G-buffer view that writes depth only, or the shadow drawer pointed at the main view's camera if a debug hook exists) | close to the full time | not shading; geometry or raster |
| 5 | GPU counters on one frame: Nsight Graphics GPU Trace (NVIDIA) or PIX timing capture with counters (DX12), on the near G-buffer pass | | read the top unit throughputs: primitive distribution and setup (PD, PES/VPC) high = geometry; raster/ZCULL and CROP high = raster and quad waste; SM busy in pixel warps = shading; L2/VRAM high = bandwidth |

Read the results as a set: test 1 is the discriminator, test 5 confirms it. If the bound is per-pixel or
tiny-triangle raster, step 4 (software raster, visibility buffer) is worth its published factor and the 364 k
triangle budget is too strict a unit. If it is per-triangle setup, steps 1 to 3 (fewer primitives) are the only
lever and step 4's gain is small. Write the numbers into `CLADE_PLAN.md` "As built" as M1.D.

Prerequisites: the editor must be running with the bench project (the user starts it; see the memory note on
running the app), the memory watchdog before heavy loads, and no other agent driving it.

## 6. Sources

Confirmation key: **confirmed** = fetched this session; **indexed** = found by search, fetch refused or
redirected; **unconfirmed** = recalled, not opened.

- Commercial virtual-geometry system's foliage documentation (voxels, assemblies, skinning), 2025:
  (vendor documentation page, link not kept) (**confirmed**)
- Karis, Stubbe, Wihlidal, "A Deep Dive into" the commercial virtual-geometry system, SIGGRAPH 2021 Advances in
  Real-Time Rendering: (SIGGRAPH 2021 Advances in Real-Time Rendering course notes, link not kept)
  (**confirmed** to exist; over the fetch size limit, content not read; software raster for small triangles and
  the 64-bit visibility buffer are as summarised by the 2026 paper below)
- Schütz, Lipp, Kristmann, Wimmer, "CuRast: Cuda-Based Software Rasterization for Billions of Triangles", arXiv
  2026: https://arxiv.org/abs/2604.21749 (**confirmed**)
- Schütz, Kerbl, Wimmer, "Software Rasterization of 2 Billion Points in Real Time", 2022 (Proc. ACM CGIT / HPG 2022
  unconfirmed): https://arxiv.org/abs/2204.01287 (**confirmed**)
- Cook, Halstead, Planck, Ryu, "Stochastic Simplification of Aggregate Detail", SIGGRAPH 2007, DOI
  10.1145/1276377.1276476: https://history.siggraph.org/?p=115388 (**confirmed**);
  https://graphics.pixar.com/library/StochasticSimplification/ (**indexed**, redirects)
- Cook, Halstead, "Stochastic Pruning", Pixar technical memo: https://graphics.pixar.com/library/StochasticPruning/paper.pdf
  (**indexed**)
- Loubet, Neyret, "Hybrid Mesh-volume LoDs for All-scale Pre-filtering of Complex 3D Assets", CGF 36(2) 2017,
  DOI 10.1111/cgf.13138: https://hal.archives-ouvertes.fr/hal-01468817v1 (**indexed**, 403)
- Heitz, Neyret, "Representing Appearance and Pre-filtering Subpixel Data in Sparse Voxel Octrees", HPG 2012:
  https://diglib.eg.org/handle/10.2312/EGGH.HPG12.125-134 (**indexed**)
- Heitz, Dupuy, Crassin, Dachsbacher, "The SGGX microflake distribution", SIGGRAPH 2015:
  https://research.nvidia.com/publication/2015-08_sggx-microflake-distribution (**confirmed**)
- Weier, Zirr, Kaplanyan, Yan, Slusallek, "Neural Prefiltering for Correlation-Aware Levels of Detail", SIGGRAPH
  2023: https://graphics.cg.uni-saarland.de/publications/weier-2023-neural-lod.html (**confirmed**)
- Deussen, Colditz, Stamminger, Drettakis, "Interactive Visualization of Complex Plant Ecosystems", IEEE
  Visualization 2002: https://graphics.uni-konstanz.de/publikationen/Deussen2002Interactivevisualizationcomplex/index.html
  (**confirmed**)
- Gilet, Meyer, Neyret, "Point-based Rendering of Trees", Eurographics Workshop on Natural Phenomena 2005:
  https://diglib.eg.org/items/6c235b0a-ef5c-4588-b2c6-5497294916de (**indexed**)
- Neubert, Pirk et al., "Improved Model- and View-Dependent Pruning of Large Botanical Scenes", CGF 2011, DOI
  10.1111/j.1467-8659.2011.01897.x:
  https://graphics.uni-konstanz.de/publikationen/Neubert2011ImprovedModelView/Neubert2011ImprovedModelView.pdf
  (**confirmed** to exist; text not extractable)
- Gumbau et al., "View-dependent pruning for real-time rendering of trees", Computers & Graphics 2011:
  https://www.sciencedirect.com/science/article/abs/pii/S0097849310001834 (**indexed**)
- van Antwerpen, Gautron, Biddulph, Kubisch, Schmid, Stich, "Real-Time Path Tracing of Massive Dynamic Foliage",
  Proc. ACM CGIT 2026, DOI 10.1145/3820021: https://dl.acm.org/doi/10.1145/3820021 (**indexed**, 403); numbers from
  https://www.jonpeddie.com/news/amd-nvidia-rework-foliage-rendering/ (**confirmed**)
- Gruen, "Ray Tracing Massive Amounts of Animated Geometry", HPG 2026: summarised in the same article
  (**confirmed** there; primary not opened)
- Hu, Shao, Zhan, foliage LOD system (Tencent), GDC 2023 (https://gdcvault.com/play/1028974, **unconfirmed**);
  interview: https://80.lv/articles/broadleaf-developing-a-real-time-solution-for-rendering-trees (**confirmed**)
- Kuth, Oberberger, Faber, Pfeifer, Tabaei, Baumeister, Meyer, "Real-Time GPU Tree Generation", HPG 2025:
  https://coburggraphicslab.github.io/publication/Kuth25RTG (**confirmed**)
- Burns, Hunt, "The Visibility Buffer: A Cache-Friendly Approach to Deferred Shading", JCGT 2(2) 2013:
  https://jcgt.org/published/0002/02/04/ (**confirmed** to exist; page body empty to the fetcher)
- Wyman, McGuire, "Hashed Alpha Testing", I3D 2017: https://research.nvidia.com/publication/2017-02_hashed-alpha-testing
  (**confirmed**)
- Yuksel, "Alpha Distribution for Alpha Testing", Proc. ACM CGIT (I3D) 2018:
  https://www.cemyuksel.com/research/alphadistribution/ (**confirmed**)
- Wihlidal, "Optimizing the Graphics Pipeline with Compute", GDC 2016:
  https://gdcvault.com/play/1023109/Optimizing-the-Graphics-Pipeline-With (**indexed**)
- Haar, Aaltonen, "GPU-Driven Rendering Pipelines", SIGGRAPH 2015 Advances:
  https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf
  (**unconfirmed** this session; cited in the plan)
- Hasselgren, Munkberg, Lehtinen, Aittala, Laine, "Appearance-Driven Automatic 3D Model Simplification", 2021:
  https://arxiv.org/abs/2104.03989 (**confirmed**)
- Remolar, Chover, Belmonte et al., "Geometric Simplification of Foliage", Eurographics 2002 short papers:
  https://diglib.eg.org/items/879d3160-d9ee-4463-9b0b-b36fda9bba37/full (**indexed**)
- Fatahalian, Luong, Boulos, Akeley, Mark, Hanrahan, "Data-Parallel Rasterization of Micropolygons with Defocus and
  Motion Blur", HPG 2009 (micro-triangles are inefficient on hardware rasterizers):
  https://diglib.eg.org/handle/10.2312/EGGH.HPG09.059-068 (**indexed**)
- meshoptimizer (clusterlod, sloppy simplification, prune, permissive mode): https://github.com/zeux/meshoptimizer
  (**confirmed**)
- Cluster LOD sample with per-instance GPU traversal, compute software raster for small clusters and mesh-shader
  paths: https://github.com/nvpro-samples/vk_lod_clusters (**confirmed**)
- SIGGRAPH Advances 2024 and 2025 programmes checked for foliage talks (none):
  https://advances.realtimerendering.com/s2025/index.html, https://advances.realtimerendering.com/s2024/index.html
  (**confirmed**)

## 7. Assessment after cook revision 8 (2026-12-21): is the direction right?

Yes. Every load-bearing piece of the published approach to dense real-geometry foliage is now in Clade but one:

| Published | Clade |
|---|---|
| Plants as instanced parts, composed while the cluster hierarchy is walked (T2) | built |
| Software raster of pixel-sized triangles into a visibility buffer, shaded once a pixel (T7, T8) | built |
| Pruning by rank with the area kept (T4) | built |
| Merging instances before simplifying, for coarse levels (T10) | built in revisions 7 and 8: a branch is one mesh down to 15 to 48 triangles, then the plant is |
| An aggregate (voxel or volume) for leaves below a pixel (T1, T3) | tried on the CPU, costs more for the same look: sections 8 and 9 |

- **What the merge changed.** Separate pieces could not get cheaper than their count. beech_B at 150 m went from 408 k
  triangles to 125 k, aspen_B from 54 k to 6.9 k.
- **What is still behind.** Near a tree the triangles are smaller than a pixel: beech_B at 10 m draws 2.3 M. That is where
  an aggregate would pay, and only there: past the switch size the impostors take over. Section 8 is what it looks like.
- **Levels change without a dissolve.** The errors are measured on the picture, which keeps the change under half a pixel;
  a dissolve is worth adding only if a change is seen.
- **Not worth doing:** occlusion culling of crowns (1 to 3% measured), flat cards.

## 8. Voxel levels judged by their look (2026-12-21)

The question was whether cells that hold coverage look better than the triangle levels of today at the same number of
drawn pieces. They do not. Everything is CPU only, on the meshes plugin's local branch `clade-voxel-stage`
(`plant/build/src/voxel*`, `tests/voxel_levels.rs`); nothing of it is on main and there is no setting for it.

Each cell is drawn or not by its coverage, redrawn at random each frame and averaged over eight frames as the upscaler
would. Compared with the full plant, by `fidelity`'s cover (1 is identical):

| | Triangle levels | Cells |
|---|---|---|
| Branches of beech, hazel, aspen at 10 to 60 m | 0.66 to 0.92 | 0.47 to 0.63 |
| Whole beech and hazel at 40 and 100 m | 0.91 to 0.92 | 0.82 to 0.88 |

- Averaged, cells are blurred: about half the contrast at one pixel. One frame alone is speckled.
- Their colour error is 1.2 to 2.7 times the triangles' on branches, and whole trees walk 29 to 65% more pixels.
- Choosing cells or triangles part by part ends at nearly all cells for branches, so it changes nothing there.
- Why: at equal piece count a cell is two to three pixels wide, and a merged leaf of that size still has a leaf's edge and
  slant. Cells smaller than a pixel would need several times today's pieces.
- Against the test: aspen's cells cover 1.7 to 1.8 times too much, which counts against them. Hazel's area is right and it
  loses as clearly.
- Not measured: GPU cost, motion, shadows.

## 9. Why the cells looked worse, and what is left (2026-12-25)

Section 8's picture had two causes. Code: meshes branch `clade-voxel-stage`; still CPU only.

1. **A slanted view was counted up to 1.7 times over.** A cell added its three axes' depths by `|d|`. It now stops
   light by the area seen along `d` (the normals' ellipsoid its look already holds, `Voxels::depth_along`). At 2.5 to
   2.9 px cells a beech branch drew 1.15 to 1.17 times its area with the old rule (1.30 to 1.42 without the area
   calibration), and 1.09 with the new one.
2. **The cells were 1.5 to 3.4 px**, because they were as many as today's triangles.

With both fixed, frames averaged, beech branch (colour is the mean error, cover 1 is identical):

| Distance | Triangle level | 1 px cells | 0.5 px cells |
|---|---|---|---|
| 10 m: pieces / cover / colour | 1,965 / 0.88 / 7.5 | 13,895 / 0.79 to 0.81 / 8.6 to 9.3 | 52,966 / 0.85 to 0.87 / 5.8 to 6.7 |
| 25 m | 512 / 0.82 / 7.8 | 2,590 / 0.71 / 10.9 | 9,124 / 0.78 to 0.80 / 7.2 to 8.2 |
| 60 m | 264 / 0.74 / 8.9 | 567 / 0.58 to 0.61 / 12.0 to 13.7 | 1,900 / 0.70 to 0.73 / 10.3 to 11.0 |

So cells match the triangle levels at about half a pixel, where a branch at 10 m needs as many cells as the original has
triangles (52 k), 27 times today's level.

The cook's rule (take cells where their error is below the triangles') was checked against the acceptance floor on the
first two prototypes of beech_B, aspen_B and hazel_B (`voxels_against_triangles`). Up to a pixel size of about 0.04
units, every cell level has 1.1 to 150 times as many cells as the triangle level passing at the same size. Cells are
fewer (0.17 to 0.92 of the triangles) only in coarse levels of at most 144 cells, a branch under about 20 pixels across,
where a whole plant is near the hand-over to its impostor; one of hazel_B's two prototypes has no such level.

- **No GPU stage is built.** It would need cell rows, a cull and raster path, shading and shadows, and on these plants
  would either never be chosen or draw many more pieces for the same picture.
- Not measured: a ray march through bricks, whose cost goes with pixels rather than cells; GPU time; motion; shadows.
  The calibration of cell density still compares with uncut triangles, which matters for cut-out materials.

## Report (helio-architecture)

- **Design:** no code. The recommendation keeps every owner where the plan puts it: levels (including a possible
  voxel level kind) are the Clade cook's (`helio-clade-build`, meshes plugin); drawing reuses the meshes
  plugin's VG cull/raster/dense/shade path and the frame's G-buffer rather than adding a drawer; pruning stays in
  the cull with the existing rank rules. Nothing new in Helio core, core or editor.
- **AAA comparison:** sections 1 and 2. The published production answer to dense foliage at close and mid range
  is instanced parts plus an aggregate representation for sub-pixel elements plus software raster and a
  visibility buffer; our plan had the first, has the third built, and lacks the second.
- **Deleted:** nothing.
- **Verified:** sources as marked in section 6; the repository facts named in section 2 were read in code
  (`vg-raster/src/lib.rs`, `vg_sw_raster.wgsl` header, `vg-dense/src/lib.rs`, `vg-shade/src/lib.rs`,
  `helio/src/renderer/config.rs`, the wgpu fork's `features.rs`). Not verified: every number marked arithmetic,
  any GPU behaviour, the stage test of section 5 (not run).
