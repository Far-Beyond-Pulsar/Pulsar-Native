# Clade performance plan: cost bounded by pixels and visible clusters

> **Newest numbers: "As built, near passes (2026-12-22)" at the end of this file.** They replace the timings below.
> **State on 2026-12-21, which overrides every "nothing was compiled or run" below.** P0 to P6b, the flicker fix
> and the raster change are compiled and are in the editors built from 2026-12-20 20:45 on. They are still
> uncommitted. Measured in the editor on `forest_ref_layout`, low over a tree, Clade on for the tree layer: frame
> 26.9 ms, `GBufferClassicSources` about 0, `VgRasterEarlyFoliage` 11.6 ms (10.7 before the raster change),
> `VgCullEarlyFoliage` 5.5 ms (5.4 before). **The full-mesh path is gone, the 10 ms target is not met, and the
> raster change gave no gain.** The leaf flashing was still seen with the budget fix in and with two-phase
> occlusion off; the cone cull was then removed for foliage (`stored_vg.wgsl`) and nobody has judged that yet.
>
> **The Clade budget is in clusters (2026-12-21), which overrides every mention of `clade_max_placements`
> below.** The flashing came from the virtual-geometry cull's bins (2^20 entries each): once every plant is at
> its coarsest level, what does not fit is dropped at random. The host publishes the fewest clusters a plant
> can cost (`OwnedComposedRow::placement_clusters`, `proxy_clusters`), and the stored cull lists near only the
> nearest plants whose sum fits half a bin (`foliage.clade_max_clusters` lowers it); the rest are listed far,
> as impostors. The bound holds within the frame (`cs_clade`, `cs_settle`), and the cut stands still between
> 6/8 and 8/8 of the budget, with distances measured from an eye held within a metre. This setting,
> `stored_thin_pixels`, `far_point_pixels` and `clade_placement_depth_cull` are live (`StoredLive`); every
> other `foliage.*` setting rebuilds the graph off the frame (7 to 15 s, started again by a further change).

Written 2026-12-20 from a read of the code and of `CLADE_PLAN.md` ("As built", M2.E, M3, M4, the 2026-12-11
items). Nothing here is built or measured by this document; no build was run for it. Every number is quoted
from `CLADE_PLAN.md` with its section, or marked **inferred** (read from the code, not measured).

Load the `helio-architecture` skill before any package below, and end each package with its report section
(Design, AAA comparison, Deleted, Verified).

**The report.** In the forest, the more plants are drawn near (as `impostors.switch_pixels` falls), the worse
the frame gets. **The goal.** Clade costs what a cluster renderer with a visibility buffer costs: screen
pixels and visible clusters, never the plant count or the source triangle count. **Target:** 10 ms GPU frame
(100 fps) with a Clade-only forest (impostors off) at 0.5 M and 4 M trees, 2560x1440, and no worse with the
impostor mix.

Paths are from the repository root. `M:` is `plugins/vendor/meshes/`, `F:` is `plugins/vendor/foliage/`.

## 1. Findings

### 1.1 The path of one plant, level data to pixels

| # | Stage | Where | What it does per frame |
|---|---|---|---|
| 1 | Level data | `F:api/src/stored.rs:32`, `F:api/src/stored_cull.rs:39,46` | 16-byte records in 128 m cells, in GPU pools written when the level changes. No per-frame CPU work per plant. The visible list holds 4,194,304 entries, a layer 32,768 cells |
| 2 | Host rows | `M:component/src/owned_geometry_host.rs:291` (`sync`), `:530` | CPU loop over holders (one a plant type, a handful). Rows written when a holder changes; the composed header (48 B) every frame |
| 3 | Cell cull | `F:feature/place/shaders/stored_cull.wgsl:116-180`, dispatch `F:feature/place/src/stored_pass.rs:585` | One lane a cell slot, `MAX_CELLS_PER_LAYER / 64` workgroups a layer whatever the level holds. Sphere and box against five planes, draw distance. No depth test (`hiz_valid: 0`, `stored_pass.rs:465`), no cell tree |
| 4 | Plant cull and class | `stored_cull.wgsl:194-275`, loop `:291-385` | One test a plant of every surviving cell: frustum, switch ratio, near/far/point, thinning by size for far-only plants. Near plants: virtual geometry where the type has composed rows, classic otherwise (`:228-252`). No depth test |
| 5 | Clade budget | `stored_cull.wgsl:239-247`, `:390-409`; default `F:feature/place/src/settings.rs:148` | Placements counted by depth bin; plants past 4,096 placements go to the classic drawer (`CLASS_CLASSIC`) |
| 6 | List reuse | `stored_pass.rs:563-566` | Stages 3-5 are skipped while camera, pools and settings hold. A moving camera pays them every frame |
| 7 | Readers of the list | `F:feature/place/shaders/stored_expand.wgsl:270,367,460`; `stored_vg.wgsl:104`; `stored_near.wgsl` (`cs_count`, `cs_list`) | Every reader dispatches one lane a listed plant and skips the classes it does not draw. About seven passes over the whole list |
| 8 | Compose | `F:feature/place/shaders/stored_vg.wgsl:197-212`, `:222-274`; clears `F:feature/place/src/stored_vg.rs:311-312`; cap `:68` | Per near Clade plant, per placement: one 16 B instance and one 240 B object row a section, written again every frame. The instance buffer is cleared whole each frame. At most 4,096 composed plants |
| 9 | Cull seeding | `M:feature/vg/src/lib.rs:303-309`; `M:feature/vg-cull/src/core.rs:1197`; `M:feature/vg-cull/shaders/vg_cull.wgsl:1355-1380` | The foliage run has no instance tree. Every row of the instance buffer (its capacity, not the rows written) is a lane; each enabled row becomes a job |
| 10 | Instance job | `vg_cull.wgsl:1190-1221` | No frustum, occlusion or size test of the instance. Only the impostor hand-over and the root shortcut (`:1146-1177`) |
| 11 | Hierarchy and cluster jobs | `vg_cull.wgsl:1223-1264`, `:966-1064`, `:343-374` | Per node: error prune, frustum, one depth-pyramid test. Per cluster: the cut, cone, frustum, depth pyramid, bin. `load_inst` reads the instance and its 240 B row again for every job. 256 workgroups always (`core.rs:1208`); state and marks cleared and copied every frame (`core.rs:1130-1131`) |
| 12 | Thinning | `M:vg/format/shaders/vg_composed.wgsl:149-161`; `M:feature/vg-raster/shaders/vg_bindings.wgsl:84-93` | Per vertex, in every stage that places one: instance, object row and part row read, the part rule evaluated twice (survival, enlargement), a 4x4 product. A thinned part is still culled, binned and drawn as collapsed triangles (`CLADE_PLAN.md` iteration 2, "Open") |
| 13 | Raster | `M:feature/vg-raster/src/pass.rs:1138-1148` (hardware), `:1179`, `:1214` (compute) | Hardware: one indirect draw a bin, 96 to 384 vertices a cluster. Alpha-tested leaves take the cut-out bins (four, by triangle class): the fragment stage samples alpha and discards (`vg_hw_raster_masked.wgsl:73-92`), so no early depth rejection. Compute: 128 lanes a cluster, pixel loop over each triangle's box (`vg_sw_raster.wgsl:88-89`) |
| 14 | Run overhead | `M:feature/vg/src/lib.rs:655-665`; `M:feature/vg-shade/src/lib.rs:1348` | The foliage run builds its own depth pyramid, clears its visibility target, and resolves every screen pixel, whatever it drew |
| 15 | Material and G-buffer | `M:feature/vg-shade` (resolve, program bins) | Deferred material evaluation from the visibility buffer: per pixel won, not per triangle. Already the right shape |
| 16 | Classic near drawer | `F:feature/place/src/stored_near.rs` (count, lay out, fill), the meshes' classic G-buffer drawer | 208 B a plant and section; the whole mesh at level 0 through the hardware raster |
| 17 | Shadows | `F:feature/place/src/stored_shadow.rs:1-28`; `M:feature/shadow/src/lib.rs:445-455`, `:652` | Stored plants cast only through impostor proxies, into a cached static layer, or through the impostor tracer. Clade geometry casts nothing (M4 not built) |

### 1.2 How each stage scales

| Stage | Scales with | Changes at the hand-over | Evidence |
|---|---|---|---|
| Cell cull | cell slots of the layer (constant) | no | code |
| Plant cull | plants in the frustum's cells | no | code; not timed alone |
| List readers | listed plants x about 7 passes | no | code; not timed alone |
| Classic near drawer | **source triangles of each near plant** | every plant moved from impostor to near adds its full mesh | measured: 55 us a hazel, 180 us a beech, 9 to 12 G triangles/s, flat over a 4x change in pixels (`CLADE_PLAN.md` M0.1, M2.E) |
| Compose | near Clade plants x placements (743 a beech) x 240 B x sections | grows with near plants until the budget | code; not timed alone |
| Cull seeding | instance buffer capacity | grows as the buffer grows, never shrinks | code |
| Cull traversal | placements x (hierarchy nodes + clusters above the cut) | grows with near plants; a placement's coarsest cut is about 60 clusters however small it is | measured: about 1 ms at every station, 1.3 ms for 243 k clusters (iteration 3, item 5) |
| Raster | visible clusters x up to 128 triangles, plus thinned ones | grows with near plants | measured: 0.2 to 2 ms (item 5); a Clade beech 0.6 ms against 0.15 ms classic (iteration 3) |
| Resolve and shade | screen pixels (fixed) + pixels won | no | code |
| Shadows | plants a redrawn face reaches; nothing while cached | no | code |

### 1.3 The top bottlenecks

1. **Most near plants are not drawn by Clade at all.** A type draws as Clade only when a plant source sits
   beside its mesh (`M:component/src/owned_composed_host.rs`, `plant_source_of`), and the bench holds one
   (beech_B). Every other near plant, and every Clade plant past the budget, draws its whole mesh at level 0.
   The reported +7.1 ms at the floor is this path: `GBufferClassicSources` 7.6 ms for 138 plants, mostly hazel
   (measured, M0.1).
2. **The budget makes Clade cover five to eight trees.** 4,096 placements is about 5.5 beeches of 743. The
   budget exists because a placement has no coarse level: the cut of one placement is about 60 clusters at any
   distance, and 45,323 placements overflowed the bins (measured, iterations 2 and 3). The missing piece is a
   hierarchy above the bundles, to one small root for a prototype and for a plant (iteration 4, built outside
   the tree, not landed: `M:plant/build/src` has no coarse-level module).
3. **Nothing rejects a placement before its hierarchy is walked.** The instance job has no frustum, occlusion
   or size test, and the compose stage writes every placement of every near plant with no test either
   (code). Per-frame work is plants x placements, where it should be visible clusters.
4. **Thinned and sub-pixel parts still cost their triangles.** Thinning is applied per vertex after the cull,
   so a cluster whose parts are all thinned is still tested, binned and drawn (code; listed open in
   iteration 2). At 30 m one beech still draws 134 k clusters and 4.1 M triangles on the CPU twin of the cut
   (measured, iteration 4), against the plan's 348 k triangles a beech at the hand-over (M2.B).
5. **Fixed and whole-list overheads that do not follow what is visible.** Seeding over buffer capacity, 256
   traversal workgroups, per-run depth pyramid and full-screen resolve (the "intercept" item 5 planned to
   measure and did not), and about seven passes over the whole visible list. At 4 M trees in view the list is
   at its capacity (4,194,304) and each pass is 4 M lanes (**inferred**; not timed).

Also found: with impostors off, the far tiers do not exist (points need the atlas mean,
`stored_pass.rs:482`), a near type without resident geometry falls to `CLASS_FAR` and draws nothing, and no
plant casts a shadow. A Clade-only forest cannot be drawn today, at any cost.

### 1.4 What is already right, and stays

- The visibility buffer and deferred material evaluation (`vg-shade`), with a material program a graph.
- The compute raster for small triangles, with a masked kernel (`vg_sw_raster_masked.wgsl`).
- The cluster cut with hysteresis, streaming and the per-tile density valve (`vg_cull.wgsl`).
- The stored cull on the GPU with no per-plant CPU work, and list reuse for a still camera.
- Cached static shadow layers.

So the fixes below are upstream of the raster: what reaches it, and how much is walked to decide that.

## 2. Design note (helio-architecture step 3)

1. **How the best renderers solve it.** Dense instanced foliage in cluster renderers is drawn as an
   *assembly*: one instance a plant in the scene's structure, whose asset hierarchy has instanced
   sub-hierarchies (branch prototypes) below it, each with its own cluster DAG, and merged coarse clusters
   above them so the whole plant ends in a few clusters. Culling is hierarchical and two-pass against a depth
   pyramid; the cut keeps projected error near a pixel, so triangles follow covered pixels; small triangles
   go to a compute raster; materials are evaluated once a pixel from a visibility buffer. Aggregate detail
   under a pixel is pruned stochastically with area-preserving survivors (Cook, Halstead, Planck, Ryu,
   SIGGRAPH 2007) or replaced by volumetric aggregates (`CLADE_RESEARCH.md`, sections 1 to 3). Cost: the cook
   is heavier and must hold coverage through the merged levels; thin leaves are where plain simplification
   breaks (`VG_SHAPE_FIDELITY.md`).
2. **Why ours is at least as good.** The cook already holds coverage by a measured acceptance
   (`M:plant/build/src/acceptance.rs`), the part rule is one function on CPU and GPU, and the passes exist.
   What is missing is the hierarchy above a bundle and the tests above a placement. Adding them makes the
   existing cut do the bounding; no second drawer, no per-species rule.
3. **What scales with what, after.** Stored cull: cells and plants in view, once. Compose: plants near enough
   to need placements, then placements that pass frustum, occlusion and size. Traversal and raster: clusters
   on the cut, which the pixel error bounds by covered pixels times depth complexity (`CLADE_PLAN.md` 1.3:
   3.3 to 6.6 M triangles at 1.64 MP). Nothing per source triangle, nothing per plant beyond one test.
4. **Where it lives.** The cook and format in the meshes plugin (`M:plant`, `M:vg/build`, `M:component`).
   The cull, raster and shade in the meshes' virtual-geometry passes. The plant list in foliage
   (`F:feature/place`). Foliage meets meshes only through `helio_mesh_api` and `helio_vg_format` contracts.
   Helio core, `crates/core` and `crates/editor` do not change.

## 3. Fixes, ranked by expected gain for the effort

Expected gains are estimates until measured; each names its check.

| Rank | Fix | Expected gain | Effort | Risk |
|---|---|---|---|---|
| R1 | Whole-instance tests and survivor-sized seeding in the cull | removes walks of off-screen, hidden and sub-pixel placements; removes the capacity-sized seed | small | low |
| R2 | The hierarchy continues above the bundles: prototype roots, then a plant proxy | a placement costs 4 to 5 clusters when small (measured offline: roots 138/214/166 to 4/5/5), a far plant a handful; this is what lets the budget go | medium | coverage of the merged levels (area fell to 0.75 to 0.85 at the coarsest accepted levels) |
| R3 | Plant-first compose: one proxy instance a plant, placements only where needed, each culled before it is written | compose and seeding follow visible placements; object rows written fall by the share culled | medium | hand-over between proxy and placements must not pop |
| R4 | Every species has a cook, and a near plant never falls to the full mesh | removes the measured +7 ms path | medium to large | fidelity of a cook made from a flattened mesh (fused twigs and leaves) |
| R5 | Stored cull: a near list, depth-pyramid tests for cells and plants, readers that scan only their class | at 4 M trees, seven 4 M-lane passes become one plus short lists | medium | one frame of latency on newly revealed plants |
| R6 | Thinned parts leave before the raster; composed placement computed once a cluster part, not once a vertex | raster and vertex work follow surviving parts | medium | survival must stay identical in every stage |
| R7 | Bounded loops in the cull and the compute raster | no device reset on a degenerate input | small | none for ordinary input |
| R8 | Far tiers without atlases: proxy, then a point from the cook's mean look | makes a Clade-only forest drawable at 4 M trees | medium | colour match to the impostor tier |
| R9 | Clade shadow caster (M4 revised) on the cached static layer | geometry shadows at no steady-state cost | large | already designed; needs R1 and R6 landed |

### R1. Whole-instance tests, survivor-sized seeding

- **What changes.** `job_instance` tests the instance's bounds (the object row's sphere for an ordinary
  instance, the placement's sphere for a composed one) against the frustum and the run's depth pyramid, and
  drops an instance whose whole asset projects under the smallest error that draws anything. The seed
  dispatch is indirect, sized by the count the producer wrote, not the buffer's capacity. `load_inst` is
  split: jobs below the instance read a compact per-instance context the instance job wrote once.
- **Files.** `M:feature/vg-cull/shaders/vg_cull.wgsl`, `M:feature/vg-cull/src/{core.rs,lib.rs,pass.rs,reference.rs}`,
  `M:feature/vg/src/lib.rs` (inputs carry the count buffer).
- **Cost after.** Seeding: live instances. Rejected instance: one test.
- **Verify.** CPU twin (`reference.rs`): the cut with the test equals the cut without it over visible
  instances. GPU test on the software adapter and DX12 with empty instance flags. `VgCullStats`: jobs fall,
  emitted clusters equal. Frame: `VgCullEarlyFoliage` at 0, 1, 100, 1000 plants (intercept and slope).

### R2. Hierarchy above the bundles

- **What changes.** The cook adds, above a prototype's bundle roots, bounded merge levels (first merge at 2 to
  3 cm of error, not the 5.7 cm the halving chain started at; `CLADE_PLAN.md` "30 m studies") up to a few
  root clusters, accepted by the coverage and area checks that accept every level. Above the placements, one
  plant proxy asset: the whole plant merged and simplified to a root of at most a few clusters, with its own
  error. Merged clusters carry no per-part thinning flag.
- **Files.** `M:plant/build/src/{coarse.rs (new),levels.rs,cook.rs,acceptance.rs,report.rs}`,
  `M:vg/build/src/part_chains.rs`, `M:component/src/{clade_vg_cook.rs,clade_prepare.rs,clade_job.rs}`.
  The file layout itself is in the contracts package (section 4).
- **Cost after.** A placement: its root clusters when small. A plant past the proxy distance: the proxy's cut.
- **Verify.** Cook report: roots a prototype, triangles on the CPU cut at 15, 30, 60, 120 m. The 16-camera
  fidelity check at each (floor from M2.A). Area bound on every accepted level.

### R3. Plant-first compose

- **What changes.** `cs_list` decides per near Clade plant, from its projected size and the proxy's error,
  between one proxy instance and its placements. `cs_compose` tests each placement's sphere (frustum, last
  frame's depth pyramid, projected size under the part rule's floor) before reserving rows, and writes a
  count the cull seeds from. The plant in the band between the two draws both with the dissolve key it
  already carries, so the change is a dither, not a pop. `foliage.clade_max_placements` is removed once the
  A/B shows the bins never overflow without it; the cluster budget (`budget_tau_scale`, nearest last to
  coarsen) stays as the only valve.
- **Files.** `F:feature/place/shaders/stored_vg.wgsl`, `F:feature/place/src/stored_vg.rs`,
  `M:component/src/{owned_composed_host.rs,owned_geometry_host.rs}`.
- **Cost after.** Rows written: plants near enough x placements that pass. One instance for every other
  near plant.
- **Verify.** GPU tests beside `a_composed_type_writes_an_instance_a_placement_with_its_part_and_rank_words`:
  a placement outside the frustum writes no row; a plant under the proxy size writes one instance.
  `foliage.stored.vg_instances` against plants in view.

### R4. Every species has a cook; no full-mesh fallback

- **What changes.** (a) A mesh with no plant source gets one derived by the preparer: parts by connected
  components and fitted prototypes (the groundwork in `M:vg/build/src/parts.rs`), written to the Clade cache
  and cooked like an authored source. (b) In the stored cull, a near plant whose Clade is not resident, or
  that is past the cluster budget, draws by the cheapest resident representation that is bounded by pixels:
  the plain virtual-geometry asset of its mesh, else the impostor, and the classic drawer only inside a
  small radius set by a setting. The order is a setting (`foliage.near_fallback`), default as listed.
- **Files.** (a) `M:plant/build/src/{from_mesh.rs (new),source.rs}`, `M:component/src/clade_store.rs`
  (`source_for(mesh)`: beside the mesh, else the derived one). (b) `F:feature/place/shaders/stored_cull.wgsl`
  (with R5).
- **Cost after.** No near plant costs its source triangles.
- **Verify.** Fidelity harness on hazel_B and one aspen and alder derived cook against the floor. Frame:
  floor and canopy stations at `switch_pixels` 640 and 200, interleaved, against M0.1's table.
- **Decision to confirm.** A derived cook of a flattened mesh is less faithful than an authored source where
  twigs are fused to leaves (`VG_SHAPE_FIDELITY.md`: IoU 0.816 on a torn trunk). Accept derived cooks where
  the harness passes, and keep the authored route for the rest?

### R5. Stored cull at 4 M trees

- **What changes.** The plant stage writes near plants to a separate short list (indices into the visible
  list) so the compose and the classic near stage dispatch over near plants only. Cells and plants are tested
  against the previous frame's depth pyramid with a second chance for what it hid (the same two-pass rule the
  cluster cull uses), so plants behind terrain or a ridge are not listed. The cell stage dispatches over the
  layer's real cell count. Readers of the far list take their dispatch from the far count.
- **Files.** `F:feature/place/shaders/stored_cull.wgsl`, `F:feature/place/src/stored_pass.rs`,
  `F:feature/place/shaders/stored_near.wgsl`, `F:feature/place/src/stored_near.rs`,
  `F:feature/place/tests/stored_cull_gpu.rs`, `F:feature/place/tests/stored_near_gpu.rs`.
- **Cost after.** One pass over plants in visible cells; every later pass over its own class.
- **Verify.** `foliage.stored.*` counters before and after on the same camera; image identical for a still
  camera; a fast pan shows no plant arriving late by more than a frame. GPU ms of `StoredFoliageCull` and
  each reader at 0.5 M and 4 M trees.
- **Decision to confirm.** Occlusion of whole plants by last frame's depth can show a plant one frame late
  after a fast reveal. Accept with the second-chance pass, or keep frustum only?

### R6. Thinned parts leave before the raster

- **What changes.** The cull drops a composed cluster when every part of its bundle is thinned this frame (a
  bundle's parts share class and size, so the lead part's projected size bounds the test; clusters in the
  band where some survive stay). In the compute kernels the placement of each distinct part of a cluster is
  computed once into workgroup memory and indexed per vertex; the hardware vertex stage keeps the per-vertex
  form but reads the compact instance context.
- **Files.** `M:feature/vg-raster/shaders/{vg_bindings.wgsl,vg_sw_raster.wgsl,vg_sw_raster_masked.wgsl,vg_tile_raster.wgsl,vg_sw_bin.wgsl,vg_hw_raster.wgsl,vg_hw_raster_masked.wgsl,vg_raster_common.wgsl}`,
  `M:feature/vg-raster/src/*`. The cull side of the drop is in the R1 package (same file).
- **Verify.** `a_thinned_part_draws_nothing_and_its_cluster_neighbour_still_draws` still passes; pixel
  identity against the per-vertex form on the composed GPU tests; the Clade frame report's "thinned" count
  equals clusters dropped.

### R7. Bounded loops

- **What changes.** The compute raster's pixel loop is capped at the box the cull's edge rule already
  promises (a triangle larger than the cap is counted and left to the hardware bin by a cull-side check);
  the idle and slot spins in the traversal keep their caps and count what they cut. Constants shared with
  the CPU side and a test, as `SHADER_LOOP_AUDIT.md` asks.
- **Files.** In the R1 and R6 packages (same files). Add both sites to `SHADER_LOOP_AUDIT.md` when fixed.

### R8. Far tiers without atlases

- **What changes.** The cook writes each plant's mean look (albedo, coverage, height profile) into the
  cooked file; the host publishes it under the contract the points stage reads today for atlases, so a plant
  under the point size is a point with no atlas resident. Between the proxy and the point, far-only thinning
  by size applies to proxy instances as it does to impostors.
- **Files.** Cook side with R2; host side with R3; `F:feature/place/shaders/stored_points.wgsl` and
  `stored_points.rs` with R5's package (cull-side class decision).
- **Verify.** Clade-only forest at 0.5 M and 4 M trees draws every plant; mean colour of the far field
  against the impostor mix within the temporal floor.
- **Decision to confirm.** A Clade-only far field has no baked view-dependent look; it will read flatter than
  impostors beyond the proxy distance. Keep impostors as the recommended far tier and treat Clade-only as a
  supported, measured mode?

### R9. Shadow caster

As designed in `CLADE_PLAN.md` "M4 revised": a geometry variant in the shadow source lists, a face cull with
an orthographic error, a depth-only raster, the static cached layer. It edits the cull and raster files, so
it follows R1 and R6. Until then a Clade-only forest casts through the impostor tracer or not at all.

## 4. Work packages (disjoint file sets)

Two repositories are touched: `plugins/vendor/meshes` and `plugins/vendor/foliage` (submodules). A package
lists every file it may edit; a file appears in one package only. One builder owns builds; agents write code
and name the tests to run.

### P0. Contracts (first, alone, small)

Fixes the interfaces so P1 to P5 can run at once. No behaviour change: new fields are written as zero and
read by nobody yet.

- `M:api/src/owned_composed.rs` and its WGSL snippet: `OwnedComposed` gains `proxy_asset_slot`,
  `proxy_section_first`, `proxy_section_count`, `proxy_error`, `proxy_pixels` (size under which the proxy
  draws); `OwnedPlacement` gains `sphere` (centre, radius, plant space) and `max_error`.
- `M:vg/format/src/{composed.rs,run.rs,lib.rs}`, `M:vg/format/shaders/{vg_format.wgsl,vg_composed.wgsl}`:
  the run's instance count key (`vg_foliage_instance_count`, one `u32` word), `VgInstanceContext` (the
  compact per-instance row the cull writes and the raster reads: matrix 3x4, scale, tau, flags, part and
  rank base), `vg_composed_bundle_px` (the bundle's lead-part size, one function for cull and raster).
- `M:component/src/clade_vg.rs`: `.cladevg` version 3 layout (prototype root counts, placement spheres and
  errors, the proxy asset, the mean look); version 2 refused and recooked, as version 1 was.
- `F:api/src/stored_cull.rs` and its WGSL snippet: `STORED_NEAR_LIST` (array of indices into the visible
  list), counter words for near and far list lengths.
- `F:feature/place/tests/common/*`: any helper the new rows need, added here; P2 and P5 do not edit it.
- The WGSL snippets of both api crates (`M:api/src/shaders/*`, `F:api/src/shaders/*`) belong to P0.
- Tests: layout asserts, naga validation of the snippets, the round-trip test of `clade_vg.rs`.

#### As built, P0

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target); the
commands are under "To run". No behaviour changes: every new field is written as zero, no pass binds a new
buffer, and no reader reads a new word. The names below are the ones P1 to P7 use.

**Meshes api (`helio_mesh_api`, `M:api/src/owned_composed.rs`, snippet `//!use mesh_owned_composed`).**

| Rust | WGSL | Layout |
|---|---|---|
| `OwnedComposedRow` (32 B, was 16) | `OwnedComposed` | `placement_first`, `placement_count`, `object_rows`, `proxy_asset_slot`, `proxy_section_first`, `proxy_section_count`, `proxy_error: f32`, `proxy_pixels: f32` |
| `OwnedPlacement` (96 B, was 80) | `OwnedPlacement` | `transform` (3 rows), `sphere: vec4` (centre, radius, mesh space), `asset_slot`, `section_first`, `section_count`, `parts_base`, `rank_base`, `object_offset`, `max_error: f32`, pad |

- A mesh has a proxy when `proxy_section_count != 0` (`OwnedComposedRow::has_proxy`, WGSL
  `owned_composed_has_proxy`); a zeroed row has none, so `proxy_asset_slot` is read only then, and is
  `OWNED_GEOMETRY_NOT_READY` while the proxy is not resident. P2 writes a count of 0 until P1's cook makes
  one.
- `proxy_pixels`: the plant's width on screen under which it draws as its proxy; 0: never. `proxy_error`:
  metres in the mesh's space.
- `sphere.w == 0` and `max_error == 0` mean "not known": nothing may be culled by them. `max_error` is the
  error of the prototype's coarsest level, metres in the mesh's space (the placement's scale applied).
- A proxy is drawn as an ordinary instance (no `INST_COMPOSED`; its clusters carry no parts), one object
  row a proxy section.

**Virtual-geometry format (`helio_vg_format`).**

| Name | Where | What |
|---|---|---|
| `VgRun::instance_count: Option<&'static str>` | `run.rs` | `Some("vg_foliage_instance_count")` for `VgRun::FOLIAGE`, `None` for the other runs. A registry buffer of `INSTANCE_COUNT_WORDS` (4) `u32` words the instances' producer publishes; word `INSTANCE_COUNT_WORD` (0, WGSL `VG_INSTANCE_COUNT_WORD`) is the rows written this frame. The reader clamps it to the buffer's length; absent key: seed by capacity |
| `VgRun::instance_context: &'static str` | `run.rs` | `"vg_instance_context"`, `"vg_secondary_instance_context"`, `"vg_foliage_instance_context"`: `array<VgInstanceContext>` indexed like the run's instances, written by the run's cull |
| `GpuVgInstanceContext` (80 B) | `lib.rs`; WGSL `VgInstanceContext` in `vg_format.wgsl` | `model` (3 rows of the 3x4), `scale`, `err_scale`, `tau`, `flags`, `asset_slot`, `object_row`, `parts_base`, `rank_base` |
| `vg_context_written(c)`, `vg_context_matrix(c)`, `vg_context_of(inst, m, parts_base, rank_base)` | `vg_format.wgsl` | A written row has `VG_INST_ENABLED`; a zeroed row (never written, or the stand-in) does not. `vg_context_of` builds the row from an instance and its model (`tau` 0: the cull sets it and resolves the flags) |
| `instance_context_wgsl(name, instances, contexts, object, model, parts, rank)` | `lib.rs` | The one accessor: `fn {name}(id: u32) -> VgInstanceContext` returns the cull's row when written, else builds it from `{instances}[id]` and its first object row. `model`, `parts`, `rank` are WGSL expressions over the local `row` |
| `instance_context_stand_in()` | `lib.rs` | 80 zero bytes: what a pass binds while no cull publishes contexts |
| `vg_composed_bundle_px(r, row, m, vp, screen_height)` | `vg_composed.wgsl` | The lead part's width on screen in pixels (`mp_thin`'s `diameter_px`), for the cull's cluster test and the raster |

- P3's obligation: write the context of every instance whose clusters it emits, in the same frame, with
  `VG_INST_ENABLED` set; a row left from an earlier frame is then never read for another instance.
- The count is a field of `VgRun`, not of `VgInstanceSource::Registry`, because `M:feature/vg/src/lib.rs`
  matches that variant's fields in full.

**Composed file (`M:component/src/clade_vg.rs`), version 3.** Version 2 is refused by `peek` and `decode`
and cooked again (`prototype_content` hashes the version, so the assets get new ids too).

- `PrototypeAsset::root_clusters: u32` (0: not recorded).
- `ComposedPlacement::sphere: [f32; 4]`, `ComposedPlacement::max_error: f32` (plant space; 0: not known).
- `ComposedPlant::proxy: Option<PlantProxy>`; `PlantProxy { content, vgeo, triangles, error, pixels }`. Its
  clusters' materials are the plant's material indices, as a prototype's are.
- `ComposedPlant::mean_look: MeanLook`; `MeanLook { mean: helio_mesh_api::ImpostorMeanRow, profile: [f32;
  MEAN_PROFILE_BANDS] }` (`MEAN_PROFILE_BANDS` = 8, base first). `mean.albedo[3] == 0`: no mean look; its
  `views` are zero. The row is the one the far points read for an atlas (`helio_mesh_api::IMPOSTOR_MEAN`).
- `ComposedPlant`, `PrototypeAsset`, `ComposedPlacement` derive `Default`: build them with
  `..Default::default()` so a later field does not break a caller.
- Byte layout: in the module's doc. A file with bytes after its last field is refused.
- **P1 must raise a cook revision** (`helio_clade_build::COOK_REVISION` or `helio_vg_build::COOK_REVISION`)
  when its cook starts writing these values: a version 3 file written before then holds zeros and is
  otherwise read as current.
- Disk: the file stays in `.pulsar/cache/clade/` under `clade_store::CACHE`; no new folder or limit.

**Foliage api (`helio_foliage_api`, `F:api/src/stored_cull.rs`, snippet `//!use helio_foliage_stored_visible`).**

| Name (Rust and WGSL the same) | Value | What |
|---|---|---|
| `STORED_NEAR_LIST` (Rust only) | `"foliage_stored_near_list"` | Registry buffer of `u32` words: a header, then entries, each the index in the visible list of a plant listed with `CLASS_NEAR`. Unordered |
| `STORED_NEAR_LIST_HEADER_WORDS` | 4 | Words before the first entry |
| `STORED_NEAR_LIST_COUNT_WORD` | 0 | Entries written (never over the capacity) |
| `STORED_NEAR_LIST_OVERFLOW_WORD` | 1 | Near plants that found no room |
| `STORED_NEAR_LIST_CAPACITY` | 1,048,576 | Entries; `STORED_NEAR_LIST_BYTES` (Rust) is the buffer's size, 4 MiB + 16 B |
| `stored_near_list_word(entry)` (WGSL) | | The word holding entry `entry` |

- The cull binds the list `array<atomic<u32>>`, a reader `array<u32>`. The length of the far list is the
  existing `StoredCounters::far` (`C_FAR`), and of the points `StoredCounters::points` (`C_POINTS`):
  `StoredCounters` is unchanged (32 B), because `stored_vg.rs`, `stored_shadow.rs` and the tests assert its
  size.
- While P5 has not landed the key is absent: P2 then scans the visible list by class, as today.
- `F:feature/place/tests/common/mod.rs` needed nothing new (`upload` and `read` take any row).

**Outside P0's list, to keep the tree compiling (no behaviour change).** New fields break struct literals
that named every field, so three files of P1 and P2 had those literals changed to end in
`..Default::default()`: `M:component/src/clade_vg_cook.rs` (three), `M:component/src/owned_composed_host.rs`
(two, and its test's plant is `ComposedPlant::default()`), `F:feature/place/tests/stored_vg_gpu.rs` (two).

**To run (the builder).**

```text
cargo check -p helio-vg-format -p helio-mesh-api -p helio-foliage-api -p meshes_component \
            -p helio-pass-vg -p helio-pass-vg-cull -p helio-pass-vg-raster -p helio-pass-vg-shade \
            -p helio-pass-foliage-place -p helio-pass-foliage-gbuffer --tests
cargo test -p helio-vg-format                    wgsl_mirror_matches, the_instance_context_accessor_validates,
                                                 wgsl_validates_and_matches_the_rows, the run tests
cargo test -p helio-mesh-api                     rows_have_their_sizes, the_snippet_declares_the_rows_as_the_rust_does
cargo test -p helio-foliage-api                  the_snippet_names_the_near_list_words_as_the_rust_does
cargo test -p meshes_component clade_vg          the three round-trip and refusal tests
cargo test -p meshes_component owned_composed    the host's layout tests (row sizes changed)
cargo test -p helio-pass-foliage-place --test stored_vg_gpu --test stored_cull_gpu   (HELIO_TEST_FALLBACK_ADAPTER=1)
cargo test -p helio-pass-foliage-gbuffer --test shaders_validate
cargo test -p one_owner
```

Package names are as the plugins' manifests give them; check the two foliage pass names against
`F:feature/*/Cargo.toml` before running. Every `.cladevg` in a project's cache is cooked again on first load
(version 3), once.

**Report (helio-architecture).**

- **Design:** contracts only. Row ABIs and their WGSL twins in the consumer-facing api crates
  (`helio_mesh_api`, `helio_foliage_api`, `helio_vg_format`), the file layout in the meshes' component. The
  context accessor is generated in the format crate so the cull and the raster share one fallback. No
  kernel crate changes; no `static` in an api crate.
- **AAA comparison:** see section 2; P0 adds the seams (per-instance context written once by the cull, a
  producer-written instance count, a compact near list, a proxy and bounds a placement) that a cluster
  renderer with assemblies needs. Cost: 16 B more a placement row and a composed row, 80 B a walked instance
  once P3 writes contexts, 4 MiB for the near list once P5 allocates it.
- **Deleted:** nothing (the `_pad` words of the two rows became fields).
- **Verified:** by reading only. Not run: every command above, `just arch`, the render regression.

### P1. Cook hierarchy (R2, cook side of R8)

`M:plant/build/src/{coarse.rs (new),levels.rs,cook.rs,acceptance.rs,report.rs,lib.rs}`,
`M:vg/build/src/part_chains.rs`, `M:component/src/{clade_vg_cook.rs,clade_prepare.rs,clade_job.rs}`.
Reads P0's `.cladevg` v3; writes prototype roots, the plant proxy, spheres, errors, the mean look.

#### As built, P1

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target;
`rustfmt --check` parsed every edited file); the commands are under "To run". No measurement exists yet:
every number a cook reports is still to be read from a real plant.

**Owner decision applied.** There is no fallback to the full mesh. Nothing that fails a gate is written: a
merged level the acceptance refuses is left out, a proxy outside the floor is not made. What is written is
within its error, so it is saved and drawn; where the hierarchy fell short is an **error finding** (Problems,
Project tab, source `Clade cook#<source path>`, keys `clade-gate:prototype-roots:<i>`, `clade-gate:proxy`,
`clade-gate:mean-look`), an error line in the engine log and `gate: failed` in the cook task's details. A
current plant republishes its findings from the stored file when the project is scanned, so they survive a
restart until a cook passes.

**The cook (`helio_clade_build::coarse`, new).**

| Function | What |
|---|---|
| `prototype_levels(full, base, base_error, drawn_by_pieces, thin, foliage, opts)` | The merge levels of one prototype above its pieces' coarsest levels (`base`), finest first, each on vertices of its own, with every level tried and its verdict (`report::MergedReport`) |
| `halve(cur, foliage)` | One halving: bark simplified toward half (`levels::build_levels`' first step); foliage pieces paired along the prototype's principal axis, the smaller of a pair dropped and the other enlarged about its centroid by the pair's area (area-preserving pruning) |
| `two_sided(a, b)` | The distance a step moved the surface: the farthest vertex of either from the other's triangles (`levels::distance_to_surface`, parallel, the same on any thread count) |
| `proxy_source(forms, placements, max_triangles)` | Every placement at one form of its prototype (its base, or a merged level), the finest uniform choice under the triangle bound; its error the largest placed form error |
| `pixels_within_error(radius, error)` | The plant's width in pixels under which `error` projects under `PROXY_PIXEL_ERROR` (0.5 px, the cook's pixel error) |
| `gate(full, rep, pixels)` | The fidelity gate: 16 cameras (8 yaws, pitch 0 and -30), 8 resolved frames, `fidelity::within_floor` against the full plant moved a quarter pixel |
| `mean_look(plant)` | Albedo, coverage, facing normal, visibility and an 8-band height profile from the same 16 views |

- Steps of a chain: **regroup** (a base of at most 128 triangles as one cluster), **bounded** (edge collapses
  alone within 1.25, 1.5, 2 and 3 times the base's error: `levels::simplify_within`), then **halvings**
  (at most `MAX_HALVINGS` 24). A level is kept with a tenth fewer triangles than the one before.
- Acceptance of a level, against the **full** prototype at the pixel size where it is first chosen: the
  cook's coverage floor (`acceptance::measure`) and its covered area within `MAX_AREA_CHANGE` (3%,
  `Coverage::area_within`). A refused halving ends the chain.
- **A merged level is drawn whole, with no per-piece thinning.** So a level is kept only when it holds no
  more triangles than the pieces themselves draw where it takes over (`drawn_by_pieces`: each piece's level
  by `thinning::decide` times its thinning density under `Tuning::DEFAULT`, the CPU twin in
  `clade_vg_cook::drawn_by_piece`). Coarser steps on the way there are stepping stones: made, their error
  counted, not kept. A regrouped base must also hold no more than the pieces draw from any distance. Without
  this rule a leaf prototype's regrouped level (error 0) replaced its thinned pieces at every distance.
- Errors are totals against the full geometry (the error below plus the measured two-sided distance), so
  the cut's pixel threshold bounds the far field's error on screen.

**The asset (`helio_vg_build::part_chains`).** `PartChainsInput::merged: &[PartLevel]` (finest first, over
vertices no part uses; empty: as before, bit for bit). The bundles' roots are consumed in space-filling chunks
of one group's clusters by the first merged level, each merged level by the next; only the last is a root.
Every chunk of a level shares the asset's sphere and the level's error (they switch together, as a bundle's
lanes do); a level's triangles are shared out among the chunks in the same order, so each cluster names the
one group whose page it stands in for. `PartChainsAsset` gains `root_clusters` and `root_error`.

- A merged cluster still carries `FLAG_PARTS` (the flag is per asset, `pack.rs` is not P1's): its part row is
  a row of its own after the bundles' rows (`merged_row`), which `clade_vg_cook` writes as a part no rule
  thins or enlarges (`MP_KIND_SOLID`, no tube radius, widening 1, the prototype's bounds), and every merged
  vertex names offset 0. So "no per-part thinning" holds through the part rules, with no shader change.
- A crack between two chunks cannot open: every chunk of a level changes at once.
- Residency: a prototype's asset pins its merged levels and, as before, every bundle's coarsest level
  (`resident_levels = 1 + merged levels`, within `MAX_ROOT_PAGES`), so a prototype first seen from near is
  never drawn as a merged level while its pages arrive.

**The composed file (`clade_vg_cook::cook`, now `-> (ComposedPlant, HierarchyReport)`).**

| Field | Written as |
|---|---|
| `PrototypeAsset::root_clusters` | `PartChainsAsset::root_clusters` |
| `ComposedPlacement::sphere` | the prototype's `.vgeo` bounds placed (radius times the largest axis scale). It bounds the geometry as cooked; a thinned piece's survivors reach past it by what `vg_composed_growth_px` bounds, which a reader adds |
| `ComposedPlacement::max_error` | the asset's root error times the placement's largest axis scale |
| `ComposedPlant::proxy` | `proxy_source` under `PROXY_MAX_TRIANGLES` (262,144), gated at `pixels_within_error`, then half and a quarter of it (`PROXY_GATE_TRIES`); the first width that passes is `pixels`; built with `helio_vg_build::build_vgeo` (an ordinary asset, no parts), content id `proxy_content`. `pixels` is the plant's **bounding-sphere diameter** on screen |
| `ComposedPlant::mean_look` | `mean.albedo` = seen albedo and the share of the views' pixels covered (never 0 for a plant that covers a pixel), `mean.normal` = facing normal and visibility (1: nothing hidden), `mean.surface` = (1 - the normal's length, 1, 0, 0): a plant source holds no roughness, metallic or transmission, so the host that publishes the row may write its materials' |

- `helio_clade_build::cook::COOK_REVISION` is **5** (the plant's bytes are as revision 4's; every `.clade`
  and `.cladevg` is cooked again once, and prototype content ids change).
- The gate's failures: a prototype ending in more than `report::MAX_ROOT_CLUSTERS` (8) root clusters, no
  proxy, no mean look (`HierarchyReport::failures`).
- Disk: no new file or folder. The proxy adds at most the `.vgeo` of 262,144 source triangles to a
  `.cladevg`, which stays under `clade_store::CACHE` when it is not beside its source. The hierarchy report
  is not in the `.cladereport` sidecar: it goes to the task log (bounded: 64 prototype lines) and details.

**For the other packages.**

- **P2 (host):** a plant with `proxy: None` has failed its gate or has no merged levels yet: publish no proxy
  and compose placements. `sphere` and `max_error` are 0 only for an empty prototype.
- **P3 (cull):** `forced_level_draws` reads a bundle's coarsest level as `parent_error >= INF_ERR`. With
  merged levels a bundle's root has a finite parent error, so the forced-level view (`clade.force_level`)
  draws nothing for a piece whose chain is shorter than the forced level. The rule needs another test of
  "coarsest level of its piece" (a merged row's level is the pieces' deepest plus its index). Not fixed here:
  the shader is P3's.
- **P6 (derived cooks):** `prototype_levels` and the proxy take any `Clade`; nothing is specific to an
  authored source.

**Open.**

- Whether real plants reach few roots: beech's branch prototypes hold leaves that thin to a ninth of their
  triangles, so the first kept halving is far below the base; a refusal there leaves the bundles' roots
  (and a failing finding). Not measured.
- A merged level has no dissolve against the level below (the cut switches a prototype at once), as every
  level of the cut.
- The proxy's levels below its finest are the ordinary cluster builder's, whose simplifier is known to do
  badly on foliage at close range (`VG_SHAPE_FIDELITY.md`); only the proxy's finest level is gated here.
- `append_placed` in `coarse.rs` repeats the placement of a mesh that `source::merged_prototype` holds
  inline (P6's file); one of them should call the other once both packages are merged.
- The render regression case "a near Clade tree against its full mesh" (section 5.2) is not added.

**To run (the builder).**

```text
cargo check -p helio-clade-build -p helio-vg-build -p meshes_component --features meshes_component/prepare --tests
cargo test -p helio-clade-build coarse                the eight tests of the new module
cargo test -p helio-clade-build levels                a_bounded_level_stays_within_its_bound, the_distance_to_a_surface_is_the_farthest_points
cargo test -p helio-clade-build acceptance            coverage_tracks_area (area_within)
cargo test -p helio-clade-build report                the_hierarchy_report_names_each_way_the_gate_failed
cargo test -p helio-clade-build cook                  the cook's own tests (revision 5)
cargo test -p helio-vg-build part_chains              the two merged-level tests and the five before
cargo test -p meshes_component --features prepare clade_vg_cook     the hierarchy test, the pieces' twin, the bark test
cargo test -p meshes_component --features prepare clade_prepare     the two findings tests
cargo test -p meshes_component --features prepare clade_job
cargo test -p one_owner
CLADE_SOURCE=<a .plantsrc> cargo test -p meshes_component --features prepare cook_a_source_and_report -- --ignored --nocapture
```

The last one is the measurement the plan asks for (roots a prototype, clusters and triangles on the CPU cut
at 15, 30, 60 and 120 m, as placements and as the proxy); run it on beech_B and hazel_B before the editor
cooks them. The component's Clade tests need its `prepare` feature (the editor's selection has it): use the
builder's usual selection rather than a new feature set, which would rebuild the shared crates.

**Report (helio-architecture).**

- **Design:** the hierarchy above the pieces is made where the pieces' levels are made
  (`helio_clade_build`, pure CPU), expressed in the cluster asset by the builder that owns it
  (`helio_vg_build::part_chains`), and assembled by the meshes' component cook, which owns the composed
  file. Findings go through `pulsar_findings`. No kernel crate, no shader, no api crate changes.
- **AAA comparison:** cluster renderers draw instanced foliage as assemblies whose instanced sub-hierarchies
  end in merged coarse clusters, and prune aggregate detail under a pixel with area-preserving survivors
  (Cook, Halstead, Planck, Ryu, SIGGRAPH 2007). This is that shape: merged levels above the bundles, pruning
  in pairs with the pair's area kept, one proxy a plant. It is stricter than a plain error cut in two ways:
  every level is accepted by rendered coverage and area against the full prototype, and a merged level is
  kept only where it draws no more than the thinned pieces. Cost: cook time (a two-sided distance and a
  26-view coverage measure a level; 16 views times 24 renders a gate run), at most 24 halvings a prototype.
  Runtime: a small placement costs its root clusters, a far plant one instance.
- **Deleted:** the inline level validation of `part_chain_dag` (now `level_triangles`, shared with the
  merged levels), the serial loop of `levels::deviation` (now `distance_to_surface`), the cluster closure of
  `split_lanes` (now `cluster_by_material`).
- **Verified:** by reading, and `rustfmt --check` for syntax. Not run: every command above, `just arch`, the
  render regression, any real plant.

#### As built, P1, cook revision 7 (the chains made for the picture)

Written 2026-12-21. Replaces, in the section above: `halve`, `two_sided`, the regrouped and bounded steps,
`levels::simplify_within`, and "errors are totals against the full geometry". Measured on real plants with the
ignored tests of `M:plant/build/tests/merged_levels.rs` (`CLADE_COOKED=<a .clade>`; `chains`, `piece_chains`,
`gate_of_pieces`, `proxies`).

- **The error is the picture's** (`helio_clade_build::picture`). A level's error is the smallest pixel size from
  which on it passes the acceptance (coverage floor, covered area within 3%), times the pixel error. The
  farthest vertex, which it was, said 5.39 m for aspen_B's trunk and 5.69 m for beech_B's (a vertex-clustered
  tube), and two to four times too much for leaves.
- **Pieces** (`piece`): outlines of 2 to 6 triangles for leaves (`leaf`), tubes re-meshed around the bark's own
  curve (`skeleton`) beside the simplified levels, each judged by its picture. Such levels bring vertices of
  their own: a `.clade` mesh's `vertices` may continue past the ones level 0 uses. A reader deriving a shape from
  a mesh reads level 0's vertices only.
- **Merged levels** (`anatomy`, `coarse::prototype_levels`): each is made again from the full prototype for one
  cell size: tubes around straightened curves, neighbouring leaves gathered into one with their area, what is
  hidden gathered from farther. Bark, foliage and each direction are balanced to the full prototype's covered area
  by measurement. Bark stays closed tubes: the raster culls the back of a one-sided material.
- **The plant's own levels** (`coarse::proxy_levels`): the same over the whole plant, each gated at the width it
  takes over at. The gate reads every width from one 2048-sample picture: with the eight frames it had, the full
  plant's own area moved by a quarter pixel was off by up to 2.7% at 25 pixels, past the 1.5% bound.

Whole tree, unculled, 1440 pixels high, 60 degrees, half a pixel (share of the original mesh's triangles). "Before" is
the pieces as thinned; "after" the merged levels, or the pieces where none is allowed yet.

| Tree (original) | 25 m before | after | 60 m before | after | 150 m before | after | own levels |
|---|---|---|---|---|---|---|---|
| aspen_B (1.15 M) | 267 k | 49 k (0.04) | 88 k | 20 k (0.02) | 54 k | 6.9 k (0.006) | 28.6 k from 60 m to 2.3 k from 332 m |
| hazel_B (0.60 M) | 143 k | 31 k (0.05) | 86 k | 10.6 k (0.02) | 41 k | 5.6 k (0.009) | 8.4 k from 60 m to 1.0 k from 478 m |
| beech_B (2.00 M) | 3.03 M | 683 k (0.34) | 2.00 M | 260 k (0.13) | 408 k | 125 k (0.06) | 32.4 k from 499 m to 5.4 k from 1069 m |

Open: beech_B misses a tenth at 60 m and a fortieth at 150 m; a plant composed of merged levels clears coverage at
nearly every distance but not every view's colour and area bound of the whole-plant gate (its own levels do, all 16).

### P2. Compose and host (R3, host side of R8)

`F:feature/place/shaders/stored_vg.wgsl`, `F:feature/place/src/stored_vg.rs`,
`F:feature/place/tests/stored_vg_gpu.rs`, `M:component/src/{owned_composed_host.rs,owned_geometry_host.rs}`.
Reads P0's rows and near list key; writes the instance count word. Until P1's cook lands, a `.cladevg`
without a proxy publishes `proxy_asset_slot` not ready and every near plant composes placements (today's
behaviour, with the placement cull).

#### As built, P2

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target); the
commands are under "To run". Files: the five of the package, no other.

**Compose (`F:feature/place/shaders/stored_vg.wgsl`, `F:feature/place/src/stored_vg.rs`).**

| Stage | Lanes | Does |
|---|---|---|
| `cs_args` | 1 | The plants to read: the near list's count when `STORED_NEAR_LIST` is in the frame, else the visible list's |
| `cs_list` | one a near plant (near list) or a listed plant | An ordinary type: one instance. A composed type: one proxy instance, or a job |
| `cs_compose_args`, `cs_compose` | a workgroup a job, lanes over its placements | Tests each placement, reserves rows for those that pass (one shared atomic a round of 64), writes them |
| `cs_finish` | 1 | The rows written into the run's count buffer; sizes the trim |
| `cs_trim` | one a row between this frame's count and the last one's | Zeroes it |

- **Plant first.** A composed plant draws as one ordinary instance of its proxy when the proxy is resident, the
  plant is narrower than `proxy_pixels` (the width the stored cull measures) and `proxy_error`, at the plant's
  nearest point, projects under `PROXY_MAX_ERROR_PIXELS` (1.0). An error or a size of 0 (not known), a proxy
  not resident, or a view whose height is not known never passes: the plant draws as placements. Nothing falls
  to the full mesh here.
- **Placement tests, before any row is reserved** (`placement_hidden`): narrower than `PLACEMENT_FLOOR_PIXELS`
  (1.0); outside the five frustum planes; behind the last frame's depth pyramid (`helio_frame_api::depth::HIZ`,
  `hiz_box_occluded` with `prev_view_proj`, `read_optional`: no test on a frame without one, on the first frame,
  or on a frame whose world origin stepped). The sphere is grown by `PLACEMENT_GROWTH_PIXELS` (8) for the frustum
  and depth tests. `sphere.w == 0` is never hidden, so a `.cladevg` whose cook wrote no bounds draws as before.
- **Packed rows and the count.** Rows are reserved for what passes only, so every row under the count is this
  frame's and every row past it is zero. The count is published under `VgRun::FOLIAGE.instance_count` (word 0;
  words 1 and 2 are this pass's: where the next trim starts, where this one ended). A reserved row that cannot
  be written (no object rows left) is written disabled. The whole-buffer instance clear is gone: `cs_trim`
  costs the difference between two frames' counts. A cull that seeds by capacity (P3 not landed) draws the same.
- **Loop bound** (`SHADER_LOOP_AUDIT.md`): `cs_compose` walks at most `MAX_PLACEMENTS` (65,536, 1024 rounds) of a
  plant, `MAX_PLACEMENTS_PER_PLANT` in Rust, tied by `the_shader_s_words_and_loop_bound_are_the_pass_s`; the
  rest are counted in `W_CUT`. Not added to the audit's table (not a file of this package).
- **Buffers.** Jobs are 8 B and grow from the readback as instances and object rows do (`MIN_JOBS` 1024;
  `MAX_COMPOSED_PLANTS` is deleted). Uniforms are 64 B and written in `execute` (what the frame offers is known
  only there). New work words: `W_CULLED`, `W_PROXIES`, `W_CUT`, exposed as `StoredVgBuffers::W_*` because
  `place/src/lib.rs` (the export list) is in no package.
- `OwnedComposedRow::object_rows` and `OwnedPlacement::object_offset` are no longer read by this pass (rows are
  packed by what passes); the host still writes them.

**Host (`M:component/src/owned_composed_host.rs`, `owned_geometry_host.rs`).** `lay_out` writes each placement's
`sphere` and `max_error` from the `.cladevg`, and the proxy's slot, sections (the plant's, as a prototype's),
error and pixels. The holder asks the runtime for the proxy asset with the prototypes and releases it with
them; the plant lands when its prototypes are resident, the proxy's slot follows (`OWNED_GEOMETRY_NOT_READY`
until then). A proxy whose asset does not read is left out with a warning. The proxies' section firsts are
offset with the placements' when the plants' sections are appended.

**Not done, and why.**

- **R8 host side (mean look).** `IMPOSTOR_MEAN` is indexed by an atlas slot of `IMPOSTOR_READY` and has one
  publisher (`M:component/src/impostor_mean_reduce.rs`, not in this package). A plant with no atlas has no slot,
  and P0 defined no key that ties an owned geometry row to a mean row. Needed first: a contract in
  `helio_mesh_api` (for example one `ImpostorMeanRow` a row of `OWNED_GEOMETRY`, same index, as
  `OWNED_COMPOSED` is), then the host fills it from `ComposedPlant::mean_look` and P5's points stage reads it.
- **The proxy-to-placements cross dissolve.** R3 asks for both to draw in a band with "the dissolve key it
  already carries". The only key an instance carries is `VG_INST_IMPOSTOR` (geometry against the impostor);
  nothing lets two instances of one plant take complementary shares of a pixel, and adding it is a raster
  change (P4's files). The switch is instead placed where the proxy's error is under a pixel, per plant.
- **`foliage.clade_max_placements`** is still read by the stored cull (P5's file); this pass has no word of it.
- **`clade_store::source_for`** (P6): the holder still calls `plant_source_of`.
- `helio_mesh_api` does not re-export `INSTANCE_COUNT_WORDS`, so the pass sizes the count buffer with its own
  `RUN_COUNT_WORDS` (4).

**Trade-offs to confirm (each is one constant in `stored_vg.rs`).**

1. **Occlusion of placements by the last frame's depth has no second chance.** A placement hidden last frame
   and revealed this frame is drawn one frame late. `uniforms.hiz_valid = 0` turns it off.
2. **`PLACEMENT_FLOOR_PIXELS` = 1.** The part rules keep a thinned bundle's area by enlarging survivors, so a
   prototype under a pixel still contributes coverage that this drops. Position error is under a pixel;
   coverage is not bounded. 0 writes every placement.
3. **`PLACEMENT_GROWTH_PIXELS` = 8** is a constant, not the part table's own bound (`vg_composed_growth_px`),
   which `helio_mesh_api` offers no snippet for. It covers the default tuning (2 px leaf, 6 px needle); a plant
   whose exponents enlarge more can lose enlarged parts at the screen edge or beside an occluder.

**To run (the builder).**

```text
cargo check -p helio-pass-foliage-place -p helio-pass-foliage-gbuffer -p meshes_component --tests
cargo test -p helio-pass-foliage-place stored_vg                       the pass's unit tests
cargo test -p helio-pass-foliage-place --test stored_vg_gpu            (software adapter; skips without one)
cargo test -p helio-pass-foliage-gbuffer --test shaders_validate
cargo test -p meshes_component owned_composed
cargo test -p meshes_component owned_geometry_host
cargo test -p one_owner
cargo clippy -p helio-pass-foliage-place -p meshes_component -- -D warnings
```

`stored_vg_gpu` has 11 tests (4 changed, 7 new): the two R3 names
(`a_placement_outside_the_frustum_writes_no_row`, `a_plant_under_the_proxy_size_writes_one_instance`), the size
floor, the depth test, the trim, the near list, the loop bound, a disabled row for a plant without object rows.

**Report (helio-architecture).**

- **Design:** the plant list's consumer stays in foliage (`F:feature/place`), the rows it reads in the meshes'
  host; they meet at `helio_mesh_api` rows, `VgRun` keys, `helio_foliage_api` list keys and the frame's `HIZ`.
  Frustum and depth tests are the foliage visibility snippet's; no copy. No kernel crate changes.
- **AAA comparison:** assemblies draw one instance a plant and descend to instanced sub-hierarchies only where
  the error asks, with instance culling before any hierarchy walk. This is that, one level deep (proxy or
  placements), with the cut left to the run's cull. Cost: near plants, then placements of plants past the proxy
  size, then rows that pass. Weaker than a two-pass cull by trade-off 1.
- **Deleted:** the per-frame whole-buffer instance clear, `MAX_COMPOSED_PLANTS`, the up-front reservation of
  every placement's rows, the uniform write in `prepare`.
- **Verified:** by reading only. Not run: every command above, `just arch`, DX12, the hardware smoke start, the
  render regression. Not checked: that the graph accepts a written key no pass reads while P3 is not merged;
  the Hi-Z's texture format against the layout's non-filterable float; `wgpu` 30's `create_texture_with_data`
  signature in the test.

### P3. Cluster cull (R1, cull side of R6 and R7)

`M:feature/vg-cull/shaders/vg_cull.wgsl`, `M:feature/vg-cull/src/*`, `M:feature/vg-cull/tests/*`,
`M:feature/vg/src/lib.rs`. Reads the count key (a run without one seeds by capacity, as today); writes
`VgInstanceContext`.

#### As built, P3

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target): the
WGSL and the Rust were checked by reading only, so **`shader_validation` below must pass before this stays in
the tree**, then a hardware smoke start. Files: `M:feature/vg-cull/{shaders,src,tests}` (one new shader,
`shaders/vg_cull_seed_args.wgsl`), `M:feature/vg/src/lib.rs`, and one bullet of `SHADER_LOOP_AUDIT.md` (R7 asks
for it).

**What changed.**

| Item | Where | What |
|---|---|---|
| Instance job (R1) | `vg_cull.wgsl` `job_instance`, `ctx_resolve`, `ctx_load`, `instance_bound` | One object row read an instance. The job resolves model, scale, error scale, threshold and flags, tests the whole instance, then writes its `VgInstanceContext` row (binding 25) before pushing any job. Hierarchy and cluster jobs read that 80 B row (`ctx_load`), where each read the 16 B instance and its 240 B row before (`load_inst`, deleted). A job whose row is not written does nothing |
| Whole-instance tests (R1) | `job_instance` | Bound: the sphere holding the root node's child spheres (what the walk tests one by one, so a frustum rejection leaves the cut unchanged; the header's `bounds` holds only the root clusters and is not used). Frustum; size (below); the phase's occlusion policy, with deferral of the instance as one job. They run before the root shortcut loads a root cluster |
| Size drop | `VgCullConfig::min_instance_px` (default `INSTANCE_MIN_PX` 1.0; `CullParams` word 23, was a pad) | An instance that is not composed and narrower than 1 px at its nearest point draws nothing. A composed instance is never dropped for its size: its small parts are thinned and enlarged to hold the plant's coverage, so dropping sub-pixel placements would remove a far plant. The far plant's bound is the proxy (P2 writes it as an ordinary instance, which this test then covers) |
| Contexts published | `VgCullBuffers::contexts` (80 B a row of the instance buffer, powers of two), `pass.rs` | Registry buffer `run.instance_context`, written by the early pass, read by P4's raster |
| Counted seeding (R1) | `vg_cull_seed_live.wgsl` (`cs_seed_live`), `core.rs` (`seed_buf`), `cs_seed_instances` | One thread reads `run.instance_count` word 0, clamps it to the buffer's rows and writes the live count; the queue starts with that many jobs taken as read (`queue_seeds`), so no job is written an instance and no row past the count is read. No count buffer: the CPU writes the buffer's rows, as before. `feature/vg` reads the key with `read_optional` |
| Identity | `inst_identity` | Marks (visibility, refine hysteresis, software/hardware class) name an instance by its row in a run with a tree, and by translation, one rotation term and asset in a run that seeds its instances, whose rows change order every frame. Before, the foliage and portal runs' hysteresis followed the row, so it was noise whenever the list changed |
| Two-pass occlusion (owner decision) | `occlusion_policy`, binding 27 `hiz_aux_tex`, `VgCullConfig::two_pass_over_current_hiz`, `record_phase_over`, `feature/vg` (`VgHizLateFoliage` added to the foliage run) | Foliage run only. Early phase: drop what this frame's depth before the run hides (exact, as before); keep what was visible last frame and last frame's pyramid (`hiz`, old view-projection) does not hide; defer the rest. Late phase: retest the deferred work against the depth before the run and the pyramid of the run's own early depth, both exact. Nothing this frame's depth leaves visible is missing. Follows the existing `two_phase_occlusion` setting; the portal run keeps one phase |
| Thinned cluster drop (R6, cull side) | `try_cluster` | A composed cluster of one part (no `VG_CLUSTER_FLAG_PARTS`) whose part does not survive this frame is not emitted (`stats_ext::CLUSTERS_THINNED`). Same function and frame as the raster's collapse, so the pixels are the same |
| Software bound (R7, cull side) | `choose_bin`, `SW_MAX_EDGE_PX` (128) | A cluster whose longest edge can cover more than 128 px (since 2026-12-22; its sphere's width before) takes the hardware bin whatever asked for the software one (tier lock, edge rule), counted in `stats_ext::SW_TOO_LARGE`. P4's box cap is 256 px, so no software triangle reaches it. `reference::choose_bin` has the same rule |
| Spin caps (R7) | `WAVE_MAX` in `lib.rs`, generated into the shader | One budget for the whole dispatch: 2^15 waves a workgroup, working or idle (2^20 a wait did not end before the driver's watchdog), shared with a test; the spin on one queue slot (`SLOT_SPIN_MAX`) is gone since 2026-12-24, a slot that is taken and not written yet is waited for by whole waves. A dispatch that is cut is counted (`stats_ext::SPIN_CUT`) |
| Counters | `state::STATS_EXT` (word 160, 8 words), `stats_ext`, `VgCullStats` | Instances rejected by frustum, occlusion, size; instances walked; clusters thinned; clusters kept off the software tier; waits cut. `state::WORDS` is 168 |
| Device limit | `STORAGE_BUFFERS` (23, was 22), `virtual_geometry_supported` | One more storage buffer (the contexts) and one more sampled texture; the seed block is a uniform |

**Not done, and why.**

- **A bundle of several parts is not dropped when all its parts are thinned.** The density has a floor
  (`1 / max_boost^2`), so no size makes "all thinned" certain: it needs each part's rank, and a cluster does
  not say how many part rows its bundle has. Real leaf clusters are mostly bundles, so today's drop is the
  small share of single-part clusters. To finish it: the cook writes the bundle's row count into the lead
  row's `kind` (bits 16 and up are free), a format change for P0 and P1's files; the cull then tests up to a
  fixed number of rows.
- **The node and instance tests do not grow a composed bound by the parts' enlargement** (only the cluster
  test does, as before). An enlarged part at a screen edge or behind an occluder's edge can be cut by a few
  pixels; unchanged from the node test that existed.
- **`min_instance_px` is a pass setting, not a project setting** (`helio-settings` is outside the package).
- **`VgHizLateFoliage` runs whenever the foliage run does**, also with `two_phase_occlusion` off (the pass has
  no settings source; P4's file).
- `CLADE_PLAN.md` is not edited (main session). `.agents/SHADER_LOOP_AUDIT.md`: only the cull's bullet.

**For the builder and the main session.**

- The existing GPU tests use a synthetic asset 128 units wide; at their farthest ordinary camera (100 km) it
  is 1.2 px, above the drop. `flush_history` (10,000 km) now draws nothing, which is what it is for.
- If the pass-list comparison (`installed_plugins`: `plugin_pass_lists`) stores the foliage run's passes,
  `VgHizLateFoliage` is new there.
- P4 asserts that a triangle of `helio_pass_vg_cull::SW_MAX_EDGE_PX` edges fits `SW_MAX_EXTENT_PX`.
- Memory: contexts are 80 B a row of the instance buffer's capacity (10 MiB at 131,072 rows). Count it against
  the 64 MiB per-frame gate once P2's buffers grow.

**To run (the builder).**

```text
cargo check -p helio-pass-vg-cull -p helio-pass-vg -p helio-pass-vg-raster -p helio-pass-vg-shade --tests
cargo test -p helio-pass-vg-cull --test shader_validation        FIRST: naga on both modules, struct sizes,
                                                                 23 storage buffers, FXC (Windows)
cargo test -p helio-pass-vg-cull --lib                           the_shader_s_bounds_are_the_rust_constants,
                                                                 the_seed_block_covers_the_live_rows_within_the_dispatch_limit,
                                                                 the_second_counter_block_is_inside_the_read_back,
                                                                 reference::instance_tests, budget_tests
cargo test -p helio-pass-vg-cull --test gpu_cull --test cut_simulation --test real_asset
                                                                 hardware adapter (DX12), then again with
                                                                 HELIO_TEST_FALLBACK_ADAPTER=1
cargo test -p helio-pass-vg --test virtual_geometry_graph
cargo test -p helio-pass-vg-raster -p helio-pass-vg-shade        readers of the cull's buffers
cargo test -p one_owner
cargo clippy -p helio-pass-vg-cull -p helio-pass-vg --tests -- -D warnings
```

New GPU tests (`gpu_cull.rs`): `the_instance_job_writes_a_context_for_each_instance_it_walks_and_none_for_one_it_rejects`,
`an_instance_narrower_than_a_pixel_draws_nothing`, `seeding_follows_the_producer_s_count_and_reads_no_row_past_it`,
`a_two_pass_run_over_current_depth_defers_replays_and_drops_what_a_pyramid_hides`,
`a_seeded_run_s_marks_follow_the_instance_when_its_rows_change_order`,
`a_cluster_wider_than_the_software_bound_takes_the_hardware_raster`,
`a_composed_cluster_whose_one_part_is_thinned_out_is_not_emitted`. Then `just render-regress` and a hardware
smoke start. Frame: `VgCullEarlyFoliage`, `VgHizLateFoliage`, `VgCullLateFoliage` and both foliage raster
passes, interleaved, `two_phase_occlusion` on against off, at the forest stations.

**Report (helio-architecture).**

- **Design:** cull-side only, in the meshes' `vg-cull` pass crate and the graph glue of `feature/vg`. The
  context row, the count word and the run keys are P0's contracts (`helio_vg_format`), named through `VgRun`;
  the part rule stays `vg_composed_survives` (its one owner). No kernel crate changes, no new setting key.
- **AAA comparison:** cluster renderers cull instances before clusters, hierarchically and in two passes
  against a depth pyramid (last frame's visible set first, the rest against the new depth), and keep one
  compact row an instance for every later stage. This brings the cull to that shape for instances. Cost
  after: a rejected instance is one row read and one node read; a walked one adds an 80 B write; seeding is
  the live rows; the two-pass run adds one pyramid build and a second traversal dispatch. Where it is weaker:
  the foliage run has no instance tree (seeding is linear in live rows; R3 and R5 shorten the list instead),
  and thinned bundles still reach the raster.
- **Deleted:** `load_inst` (an instance and object row read a job), the capacity-sized seeding dispatch for a
  run that counts its rows, the literal spin bounds in the shader, the forced single phase of the foliage
  run.
- **Verified:** by reading only. Not run: every command above, `just arch`, the render regression, any frame
  or timing. The gains are estimates until the passes are timed.

### P4. Raster (R6 and R7, raster side)

`M:feature/vg-raster/shaders/*`, `M:feature/vg-raster/src/*`, `M:feature/vg-raster/tests/*`. Reads
`VgInstanceContext` when the cull published it, else the object row as today (one accessor in P0's format
crate decides, so the fallback is not a private copy).

#### As built, P4

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target): the
WGSL was checked by reading only, so **the shader-validation tests below must pass before this stays in the
tree**, then a hardware smoke start. Files: `M:feature/vg-raster/{shaders,src,tests}` only.

**What changed.**

| Item | Where | What |
|---|---|---|
| Instance context | `vg_bindings.wgsl` (group 0 binding 9 `vg_contexts`), `shaders.rs::scene_bindings`, `pass.rs` (`VgRasterInputs::contexts`, stand-in), `graph.rs` | Every kernel reads a cluster's instance through `vg_context(id)`, generated by P0's `instance_context_wgsl`: the cull's 80 B row when written, else the same row built from the object row. The graph binds the registry buffer `run.instance_context` when present (`read_optional`), else `instance_context_stand_in()`. Only a section's material (`vg_material_of`) and the dissolve still read an object row |
| Parts placed once | `vg_cluster_place.wgsl` (new), used by `vg_sw_raster.wgsl`, `vg_sw_raster_masked.wgsl`, `vg_sw_bin.wgsl` | A composed cluster's vertices elect one thread a part (an atomic store of the thread index in the part's slot); that thread evaluates `vg_part_transform` into its own row of workgroup memory; every vertex reads its part's row. Two more barriers a workgroup. A part byte of 128 and up has no slot and is evaluated per vertex. The hardware vertex stages and the tiled kernel keep the per-vertex form (`vg_vertex_transform`) |
| Thinned corners not decoded | `vg_placed_point` (`vg_bindings.wgsl`), all kernels | A placement whose linear part is zero (a part thinned out this frame) puts every vertex at its last column, so the position bit stream is not read. Exactly the old product |
| Pixel-box cap (R7) | `vg_raster_common.wgsl` (`VG_SW_MAX_EXTENT` 256, `VG_TRI_OVERSIZE`), `abi.rs` (`SW_MAX_EXTENT_PX`, `SW_MAX_TILE_SPAN`, `stat::OVERSIZE_TRIS`, `sw_cluster_extent_px`), `reference.rs` (`Kind::Oversize`) | A software triangle whose box on screen, after the viewport clamp, is 256 px or more on a side is counted (stats slot 3) and not drawn by any software kernel. The cull's edge rule bounds a software cluster's diameter to 19 px at the default edge (2 px), so the cap is 13 times above ordinary input. `vg_sw_bin`'s tile loops are bounded by the span of such a box (17 tiles an axis) |
| Tile list cap | `vg_tile_raster.wgsl` (`VG_TILE_BIN_CAP_MAX` 4096), `abi::TILE_BIN_CAP_MAX`, `VgRaster::tile_bin_cap` | The tiled kernel walks at most 4096 entries a tile whatever the uniform says; the configured cap (default 1024) is clamped to it |
| No workgroup clear | `pass.rs::raster_kernel` | The four software kernels are built with `zero_initialize_workgroup_memory: false`: the clear is one thread writing every shared word before a workgroup starts (2 KB before, 11 KB with the placements). Each kernel reads only what a thread of the same workgroup wrote; a triangle naming a vertex past the cluster's count is skipped and counted as clipped (it read zeros before, and was counted the same) |

**Behaviour.** Output for an instance that is not composed is the old output: the context holds the object
row's matrix (3x4; the fourth row of an object matrix is 0, 0, 0, 1). Composed output is the per-vertex
form's, bit for bit (same function, same inputs). The one intended change: an oversize software triangle
draws nothing. Until P3's cull-side check lands, a cluster locked to the software tier (`VG_INST_TIER` 2) or
drawn under a forced software mode loses triangles over 256 px; `stats[OVERSIZE_TRIS]` shows it.

**Not done, and why.**

- The cull-side half of R6 and R7 (dropping a wholly thinned cluster, routing an oversize triangle's cluster
  to the hardware bin) is P3's.
- No early-out against the current key before the alpha sample in `vg_sw_raster_masked.wgsl`: it needs a
  64-bit atomic load, which the min/max-only capability the kernel is validated for does not cover on every
  backend. The alpha texture is still sampled only after coverage, the Tier 1 depth, the dissolve and the
  chain clip.
- The masked hardware bin still shades every fragment that reaches it (alpha test and discard, so no
  guaranteed early depth); what goes there is the cull's choice.
- `vg_chain_clip.wgsl`'s loops over a chain's stages and holes are bounded by counts the portals publish,
  with no constant to share; left as they are (the foliage run is not chained).
- `SHADER_LOOP_AUDIT.md` is not edited here (outside the package): its doubt on `vg_sw_raster.wgsl` is
  answered by the pixel-box cap; the main session should move it to the fixed list.
- `VgRasterInputs` gained a field (`contexts`); it is constructed only inside this package.

**To run (the builder).**

```text
cargo check -p helio-pass-vg-raster -p helio-pass-vg -p helio-pass-vg-shade --tests
cargo test -p helio-pass-vg-raster --lib            abi (the_software_cap_is_above_what_the_cull_routes,
                                                    the_shaders_bounds_are_the_rust_constants), reference
                                                    (a_triangle_over_the_pixel_box_cap_is_counted_and_not_drawn,
                                                    no_triangle_walks_more_than_the_cap_squared)
cargo test -p helio-pass-vg-raster --test shader_validation     FIRST: naga on every module, workgroup memory
                                                                under 16384 B, binding 9 everywhere
cargo test -p helio-pass-vg-raster --test fxc                   (Windows; slow)
cargo test -p helio-pass-vg-raster --test gpu_composed --test gpu_bounds --test gpu_raster \
           --test gpu_masked --test gpu_composed_masked         on the hardware adapter (DX12, empty instance
                                                                flags: the tests set them), then again with
                                                                HELIO_TEST_FALLBACK_ADAPTER=1
cargo test -p helio-pass-vg-shade                               readers of the raster's targets
cargo test -p one_owner
cargo clippy -p helio-pass-vg-raster --tests -- -D warnings
```

New GPU tests: `parts_placed_once_draw_what_parts_placed_per_vertex_draw` (64-bit kernel against the tiled
one, kept and thinned parts, a part with no slot), `an_instance_context_draws_what_its_object_row_draws`
(context equal to the row: same pixels; context moved: what a moved row draws),
`a_triangle_over_the_cap_is_counted_and_the_rest_of_its_cluster_draws`. Then `just render-regress` (the
meshes' and foliage's cases unchanged) and a hardware smoke start before the shaders stay.

**Report (helio-architecture).**

- **Design:** raster-side only, in the meshes' `vg-raster` pass crate. The context row and its fallback are
  P0's contract (`helio_vg_format`), read through its one generated accessor; no private copy of the
  fallback, no new key literal. The part rule stays `vg_composed_place` (its one owner); the raster only
  chooses how often to evaluate it.
- **AAA comparison:** cluster renderers rasterise small triangles in compute with per-cluster shared vertex
  transforms and keep per-instance data in one compact row read once a cluster; assemblies evaluate a
  sub-part's transform once, not once a vertex. This brings the software tier to that shape. Cost after: a
  cluster reads one 80 B row; a composed cluster evaluates the part rule once a part (a leaf card is 4 to 10
  vertices); a thread's pixel loop is at most 256 x 256; no serial clear a workgroup. Where it is weaker:
  the hardware tiers still evaluate the rule per vertex (no shared memory in a vertex stage), and masked
  hardware fragments are still shaded before depth.
- **Deleted:** `vg_to_clip`, `vg_asset_of`, the per-vertex instance and object-row reads of
  `vg_vertex_transform`, the zero-initialisation of the software kernels' workgroup memory.
- **Verified:** by reading only. Not run: every command above, `just arch`, the render regression, any
  frame or timing. The gain is an estimate until `VgRasterEarlyFoliage`/`VgRasterLateFoliage` are timed
  interleaved on the forest stations.

### P5. Stored cull (R5, cull side of R4 and R8)

`F:feature/place/shaders/{stored_cull.wgsl,stored_near.wgsl,stored_points.wgsl}`,
`F:feature/place/src/{stored_pass.rs,stored_near.rs,stored_points.rs,settings.rs}`,
`F:feature/place/tests/{stored_cull_gpu.rs,stored_cull_expand_gpu.rs,stored_near_gpu.rs,stored_points_gpu.rs}`,
`F:feature/gbuffer/src/feature.rs`.
Writes the near list and the counts. `stored_expand.*` and `stored_shadow.*` are not touched (they keep
reading the visible list by class).

#### As built, P5

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target); the
commands are under "To run". Built: R5. Not built: the cull side of R4 and of R8 (below, "Open").

**Owner decision applied:** occlusion is two passes, the last frame's depth first, then this frame's depth
for what the first hid. A plant is left out only when both hide it.

**What changed, by file (`F:feature/place` unless said).**

| File | Change |
|---|---|
| `shaders/stored_cull.wgsl` | `cs_cell_args` (the cell stage's dispatch from the layers' real cell counts). `cs_cells` and `stored_decide` test against the depth pyramid and set aside what it hides (`late_cells`, `late_plants`). The near list. The second half: `cs_late_args`, `cs_late_cells`, `cs_late_instances`, `cs_late_plants`. The listing round is one function (`stored_list_round`) for both halves |
| `src/stored_pass.rs` | `StoredCullBuffers`, `StoredCullStages::{record, record_late, buffers, open_depth, W_*}`, `StoredCullPass::late_pass` returning `StoredCullLatePass`, `StoredCullPass::LATE_HIZ`. Publishes `STORED_NEAR_LIST` |
| `shaders/stored_near.wgsl`, `src/stored_near.rs` | The classic near stages run one lane a near-list entry (binding 19); they no longer scan the visible list. Section loops capped at the draw count |
| `src/settings.rs` | `foliage.stored_cull_occlusion` (toggle, default on) |
| `F:feature/gbuffer/src/feature.rs` | Node `foliage_stored_cull_late` (drawer order 10: a mid-frame pyramid, then the second half). With the setting on, the impostor expansion and the far points' raster are built by twin nodes inside the phase (orders 11 and 12) and not by their nodes before it |
| `tests/stored_cull_gpu.rs`, `stored_cull_expand_gpu.rs`, `stored_near_gpu.rs` | Rewritten or extended; see "To run" |

`stored_points.*` needed no change: the points already dispatch from `C_POINTS`.

**How the two passes fit the frame.**

| Step | Where | What |
|---|---|---|
| 1 | before the G-buffer phase | Cells, then plants of surviving cells, against the view. With depth: a cell or a far plant that the frame's pyramid (the last frame's depth, read through `prev_view_proj`) proves hidden is set aside, not dropped |
| 2 | before the phase | The near plants' passes read the list (classic near stage, the virtual-geometry compose) |
| 3 | drawer orders 0 and 5 | The meshes' batch and the classic near plants are drawn |
| 4 | drawer order 10 | A pyramid of this frame's depth so far. Cells and plants set aside are tested against it; what it does not hide is appended to the same list and counters |
| 5 | drawer orders 11, 12 | The impostor expansion and the far points' raster read the complete list |
| 6 | drawer orders 21, 25 and later | The far drawers draw |

- A plant listed with `CLASS_NEAR` is never set aside, and neither is a cell that can hold one
  (`stored_may_be_near`: the switch rule applied to the cell's widest possible plant at its nearest point).
  Its drawers read the list at step 2. So no near drawer runs twice and no near plant is ever missing.
- A cell or plant the late lists have no room for is listed at step 1, untested. The capacity
  (`LATE_CELL_CAPACITY` 65,536 cells, `LATE_PLANT_CAPACITY` 1,048,576 plants, 16 MiB) bounds what depth can
  save, never what is drawn.
- The first half sets nothing aside unless a second half exists (`late_pass` was taken), the pyramid holds a
  frame's depth (not frame 0, not after a resize), and the frame's world origin is the last frame's.
- **A list that is kept is not cut by depth.** With `foliage.stored_reuse_lists`, the dispatch whose list
  will be kept runs without the depth test: a kept list is read on frames that test nothing, and a near tree
  that sways or an object that moves would uncover a plant the list no longer holds. Depth cuts the list on
  frames where the camera, the pools or the settings moved.

**What it scales with, after.**

| Stage | Scales with |
|---|---|
| Cell stage | cells of the layer with the most cells (was 32,768 lanes a layer) |
| Plant stage | plants of cells in the view that the last frame's depth did not hide |
| Second half | cells and plants set aside |
| Classic near stages | near plants (was every listed plant, three dispatches) |
| CPU | nothing per cell or plant; 13 buffer handles a frame |

**Limits and trade-offs (each is a reading, not a measurement).**

- **What the second pass culls by.** At drawer order 10 this frame's depth holds the meshes and the classic
  near plants. It does not hold impostors, far points or virtual-geometry plants, which draw later. A far
  plant that only those hid last frame is listed again by the second half. So the final cut is by terrain,
  meshes and classic near plants; the last frame's foliage depth only decides which plants take the second
  test. To cut by far foliage too, each far drawer needs a second draw after its first (the impostors have
  one: `ImpostorLateSources`). That is outside this package's files.
- **Fixed cost with the setting on.** One mid-frame pyramid a frame (a depth copy and its mip chain), built
  even on frames the list is kept, and one more break in the G-buffer phase's fused render pass. Not timed.
- **No depth cull where every plant is near.** With no switch size (impostors off) every plant is
  `CLASS_NEAR`, so nothing is set aside. A Clade-only forest gets the cell dispatch and the near list, not
  the depth cull.
- **Storage buffers.** The cull's bind group holds 22 storage buffers (18 before). Not checked against the
  limits of the mobile targets.
- A plant in a recovered cell that would be near is listed far for that frame (`late_stage`). It can occur
  only where a type's size understates its mesh.

**Open (not built here).**

- R4 cull side: `foliage.near_fallback` and the order of near representations. It needs the proxy rows P2
  publishes and a decision on the classic radius.
- R8 cull side: far tiers without atlases. The points still need `IMPOSTOR_MEAN`; no change was needed in
  `stored_points.*` for P2 to publish the cook's mean look under that contract.
- `stored_expand.wgsl` and `stored_vg.wgsl` still scan the visible list by class (P2 reads the near list).
- `F:feature/place/src/lib.rs` is not in the package: `StoredCullBuffers` and `StoredCullLatePass` are not
  exported by name (they are reached through `StoredCullStages::buffers` and `StoredCullPass::late_pass`).
  Add them to the `pub use stored_pass::{..}` line.
- The hidden and recovered counts (`work` words) are not published as frame stats.
- `FOLIAGE_STORED_PLAN.md` and `SHADER_LOOP_AUDIT.md` are not updated (not in the package).

**To run (the builder).**

```text
cargo check -p helio-pass-foliage-place -p helio-pass-foliage-gbuffer --tests
cargo test -p helio-pass-foliage-place --lib stored_pass      the_shader_s_loop_bounds_are_the_rust_s,
                                                              the_shader_s_work_words_are_the_rust_s,
                                                              the_late_point_mark_is_a_free_bit_of_an_entry,
                                                              the_list_key_ignores_the_depth_flag
cargo test -p helio-pass-foliage-place --lib settings         every_setting_reaches_the_configuration
cargo test -p helio-pass-foliage-gbuffer --test shaders_validate
HELIO_TEST_FALLBACK_ADAPTER=1 cargo test -p helio-pass-foliage-place \
    --test stored_cull_gpu --test stored_cull_expand_gpu --test stored_near_gpu --test stored_points_gpu
cargo test -p one_owner
cargo test -p installed_plugins                               plugin_pass_lists, render_acceptance (the pass
                                                              list changes: three nodes added, two moved)
just render-regress                                           foliage and meshes cases, still camera: identical
```

Then, before the shader stays in the tree: a hardware start on the forest with the setting on and off, a
fast pan (no plant arriving late), and `StoredFoliageCull`, `StoredFoliageCullHiZ`, `StoredFoliageCullLate`,
`StoredFoliageNear` and the expansion timed at 0.5 M and 4 M trees, interleaved, setting on against off.

**Report (helio-architecture).**

- **Design:** the stored cull stays in the foliage plugin's place crate and stays GPU-only. The near list is
  the P0 contract in `helio_foliage_api`. The depth test is the one copy in `helio_foliage_visibility`
  (`hiz_box_occluded`); the pyramids are the frame's (`helio_frame_api::depth::HIZ`) and a mid-frame one
  from `helio-pass-hiz`. No kernel crate changes; no kind is named outside the plugin.
- **AAA comparison:** two-pass hierarchical occlusion against a depth pyramid is the published shape of
  GPU-driven culling: test against the last frame's depth, draw, rebuild, test the rejected set again. Ours
  applies it at two levels (128 m cells, then plants) and never drops on the first test, so latency cannot
  show. It is weaker than the full form in one way, stated above: the second depth holds no far foliage,
  because the far drawers draw once.
- **Deleted:** the cell stage's fixed `MAX_CELLS_PER_LAYER / 64` dispatch; the per-frame CPU write of the
  cell arguments; the classic near stages' scan of the whole visible list; the hand-built cull bind groups
  of three tests (one helper now).
- **Verified:** by reading only. Not run: every command above, `just arch`, the render regression, any
  frame. Unverified by reading too: that a compute node at drawer order 10 to 12 leaves the later drawers'
  render passes as they were, and that `prev_view_proj` is the matrix the frame's pyramid was drawn with on
  every path (it is assumed from `foliage_visibility.wgsl`'s own note).

### P6. Derived cooks (R4a)

`M:plant/build/src/{from_mesh.rs (new),source.rs}`, `M:component/src/clade_store.rs`,
`M:vg/build/src/parts.rs`. Offers `clade_store::source_for(mesh)`; P2's host calls it after P6 lands (until
then `plant_source_of` as today). `source.rs` is P6's; P1 does not edit it.

#### As built, P6

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target); the
commands are under "To run". Nothing calls the new code yet: the host still uses `plant_source_of`, so
behaviour is unchanged until the host is switched ("For the host").

**Owner decision (replaces R4's "Decision to confirm" and R4b's fallback order).** Every plant gets a Clade
derived from its existing mesh, and there is **no fallback to the full mesh**: a derived cook passes the
fidelity gate or it is not stored, and the failure is an error in the Problems panel, so the cook gets
fixed. Nothing is written that could be drawn in its place.

**The path.**

```text
clade_store::source_for(mesh)              two small reads: the stamp, the mesh's metadata
  <mesh>.plantsrc beside the mesh          Authored
  .pulsar/cache/clade/<id>.plantsrc        Ready | Missing | Failed(reason)
clade_store::derive(project, &source)      a job on the preparation thread (Missing only)
  group   helio_vg_build::group_parts: connected pieces fitted onto prototypes (rotation, uniform scale,
          translation); Grouping::placement(i) gives each member's 3x4 transform
  source  from_mesh::source_from_mesh: the remainder as prototype 0 placed once, each prototype placed once
          a member; refused unless every triangle is the remainder's or stands behind one member
  cook    cook_asset_reported, CookOptions::DEFAULT: the authored cook, the same key
  gate    from_mesh::check: the cooked plant drawn as the runtime chooses it (levels by projected error,
          Thinning::DEFAULT, survivors rotated every frame) against the flat mesh at the harness's 48
          cameras (plan_views), 768 px, 16 resolved frames; pass = within_floor at every camera
  pass    <id>.plantsrc, <id>.clade, <id>.cladereport, then the stamp <id>.cladederived
  fail    every derived file of the mesh removed, the reason kept in the stamp, a finding published
```

| Name | Where | What |
|---|---|---|
| `from_mesh` | `M:plant/build/src/from_mesh.rs`, module `helio_clade_build::source::from_mesh` | `FlatMesh`, `Grouping { prototypes, instances, remainder }`, `source_from_mesh`, `DeriveStats`, `DeriveError`, `Gate` (`Gate::plan()`), `check` -> `GateReport { views, instancing }`, `DERIVE_REVISION` (1) |
| `Grouping::placement(i)` | `M:vg/build/src/parts.rs` | Instance `i`'s transform, prototype onto member; the leading piece's is the identity |
| `source_for(mesh_asset) -> Option<PlantSourceFor>` | `M:component/src/clade_store.rs` | `PlantSourceFor { path, mesh, name, state }`; `SourceState::{Authored, Ready, Missing, Failed(String)}`; `None` without a project |
| `derive(project, &source) -> Option<Ticket>` | the same, feature `prepare` | Queues the derivation; `None` unless `Missing`. `derive_and_store` is the job's body with the gate given (tests use a small one) |
| `derived_path`, `derived_state`, `source_in`, `DerivedStamp`, `derive_failure(name)` | the same | The parts of the above, for a host or a test |

- The module is declared in `source.rs` (`#[path = "from_mesh.rs"] pub mod from_mesh;`) because `lib.rs`
  is P1's file. Moving the declaration to `lib.rs` later changes the path to `helio_clade_build::from_mesh`
  (four paths in `clade_store.rs`).
- The grouping is handed over, not made in `helio_clade_build`: that crate does not depend on
  `helio_vg_build`, and no manifest is in a package. `meshes_component` has both and joins them.
- On a failed gate the report says which stage lost the picture: the derived source drawn whole (nothing
  simplified or thinned) is measured at the worst camera (`GateReport::instancing`). Outside the floor
  there: the grouping (the fit's 6% tolerance, fused pieces). Within: the levels or the thinning.
- A derived source has one material a mesh section, in section order (role foliage when the imported
  surface is cut out or seen from both sides). It names no albedo: the gate draws both sides with the
  materials' base colours, as the cook's own tuning does.
- A failure lasts as long as its cause: the stamp carries `DERIVE_REVISION`, `COOK_REVISION` and the mesh's
  size, time and content hash. The next session publishes the finding again from the stamp without running
  anything; a changed mesh or a raised revision tries again. **Raise `DERIVE_REVISION` with any change of
  `group_parts`, its default options, `source_from_mesh` or `Gate::plan()`.**
- The derived job stores the `.clade` it gated, under the preparer's own key, so `clade_prepare` finds it
  current and only builds the `.cladevg`. If P1's cook changes its key (options hash, revision), the
  preparer cooks again: correct, and the time of one cook lost.

**Findings.** Source `"Clade"`, one `Severity::Error` in `Category::Project` a failed mesh, key
`clade-derive:<mesh>`, subject the mesh, the detail the gate's numbers (cameras failed, the worst camera's
coverage, area, colour and p99 beside its floor, the stage) and what to do. It stays until that mesh
derives. `tracing::error!` says the same once.

**Disk.** No new folder: derived files are in `.pulsar/cache/clade/` (already declared), at most five a
mesh (source, stamp, cooked plant, composed plant, report), one name a mesh
(`fnv1a64("derived:" + the mesh's path in the project)`), each rewritten in place through `*.tmp`. The
folder is held to `clade_store::CACHE` (8 GiB, 1 024 entries) after every save: `Store::save` now enforces
it for any file written into the cache folder, not only the fallback. The source is bounded by
`MAX_SOURCE_BYTES`, the stamp by `MAX_STAMP_BYTES` (16 KiB; a reason is cut at 2 000 characters).
`.agents/DISK_USAGE.md` and `.agents/PROBLEMS.md` say the same.

**For the host (P2's `owned_composed_host.rs`, the switch named under "Order").**

1. `ComposedHolder::of`: `clade_store::source_for(mesh_asset)` in place of `plant_source_of`.
2. `Missing`: a stage holding `clade_store::derive(root, &source)`'s ticket; when it answers, call
   `source_for` again. `Ready` and `Authored`: load, then prepare, as today.
3. `Failed`, and the existing "drawn as its mesh" branch of `Stage::Off`: these are where the owner's rule
   has to be enforced on the drawing side. P6 guarantees no derived Clade exists and the finding is up; what
   the stored cull draws for that type (R4b, P5's `foliage.near_fallback`) must not be the full mesh.
4. `is_derived()`: map material `i` to section `i`. `map_materials` would put every foliage material on
   the first leaf-like section.

**Open.**

- **Packaging and games.** Derived files are in the project cache, which does not ship, and a game has no
  `prepare` feature. `source_for` in a game finds a stamp only if the packager copied the cache's five
  files. Nothing does that yet: a packaged game has no derived Clades.
- **Which meshes.** `source_for` answers for any mesh it is asked about, so a rock held by a foliage type
  gets a one-prototype source and is gated like a plant. No test decides "this is a plant".
- **Roles from imported surfaces only.** A graph material that cuts out with its own mask on a slot whose
  imported surface says neither cut out nor two-sided is cooked as bark (no thinning, tube rules). The gate
  still judges the result.
- **Cut-outs are not in the gate.** Both sides are drawn without albedo, so a leaf card counts as its whole
  quad on both.
- **The gate measures the `.clade`, not the `.cladevg`.** The composed form's cluster hierarchy (and P1's
  merged levels and proxy) is not in the CPU harness.
- **Cost.** The gate is three resolved pictures a camera, 48 cameras, on the preparation thread, once a
  mesh content. Not timed.
- **Cache pressure.** 1 024 entries is about 200 derived plants; past that the oldest idle files are
  removed and derived again when asked.

**To run (the builder).**

```text
cargo check -p helio-vg-build -p helio-clade-build -p meshes_component --tests
cargo check -p meshes_component --features prepare --tests
cargo test -p helio-vg-build --lib parts::                a_placement_takes_its_prototype_onto_the_member
cargo test -p helio-clade-build --lib from_mesh           six tests: the source, the refusals, the gate passing
                                                          and failing with its cause named
cargo test -p meshes_component --lib clade_store          paths, stamp, states (no feature needed)
cargo test -p meshes_component --features prepare --lib clade_store
                                                          also: a stamp of another revision, derive-cook-gate-store,
                                                          a refused cook removes its files and is reported
cargo test -p engine_fs --test disk_budget_gate
cargo test -p one_owner
cargo clippy -p helio-vg-build -p helio-clade-build -p meshes_component --features meshes_component/prepare
```

The feature spelling follows the workspace (if `-p meshes_component --features prepare` is refused with
several `-p`, use the `meshes_plugin` feature that enables it). On real plants, after the host switch: open
the forest, read the `clade:` lines of `engine.log` and the Problems panel's Project tab for hazel_B, one
aspen and one alder (R4's verify), and time the "Derive Clade source" tasks.

**Report (helio-architecture).**

- **Design:** the derived source and its gate are CPU cook code in the meshes plugin's Clade builder
  (`helio_clade_build`), beside the measure they use; the grouping stays with its one owner
  (`helio_vg_build::parts`), which gained only the transform accessor; where files live, the stamp, the
  job and the finding are the store's (`meshes_component::clade_store`). No kernel crate, no api crate, no
  shader, no pass and no setting changes. Per-frame cost: none (a holder's creation reads two small files).
- **AAA comparison:** engines that draw foliage as assemblies get the instancing from the authoring tool
  and have no path for a flattened tree; offline instance recovery by rigid registration of connected
  components (Horn's closed form on corresponding vertices) is the published way to get it back, and it is
  what the existing grouping does. What is added to it here is the acceptance: the recovered plant is
  measured as it will be drawn against the mesh it came from, with the noise floor of the picture itself as
  the bound, and refused otherwise. Cost: one cook and 144 resolved CPU pictures a mesh content, offline;
  it scales with the mesh's triangles and never with the level.
- **Deleted:** nothing. `plant_source_of` goes when the host switches (P2's file).
- **Verified:** by reading only. Not run: every command above, `just arch`, the render regression, any
  real plant. Not known: whether hazel, aspen or alder pass the gate, and how long the gate takes.

#### As built, P6b

Written 2026-12-20. Nothing was compiled or run by the package's author (one builder owns the target); the
commands are under "To run". This is the host switch named under "Order", with the owner's rule enforced on
the drawing side.

**Measured before (the owner's editor, `forest_ref_layout`, camera high over the canopy):** GPU 22 to 29 ms, of
which `GBufferClassicSources` (the near plants' full meshes) 18 to 22 ms; the Clade passes (cull, raster,
shade) under 0.3 ms. Cause: the host asked `plant_source_of` (authored sources only), and the cull gave every
near plant without a resident Clade to the classic drawer.

**Owner decision applied: no fallback to the full mesh.** A plant of a layer that asked for virtual geometry
(`StoredFoliageComponent::virtual_geometry`: the layer draws Clades) is drawn near as its Clade and as nothing
else. The Clade is the authored source's, else the mesh-derived one's (P6).

| The plant's Clade is | What draws |
|---|---|
| resident | its proxy or its placements (P2) |
| being derived, cooked, loaded or streamed | its far representation: the impostor, or nothing where the type has no atlas |
| refused by the derived cook's gate (P6) | the same; the Error finding `clade-derive:<mesh>` stays in the Problems panel |
| over `foliage.clade_max_placements`, or the run's pipelines still compile | the same |

A layer that did not ask for virtual geometry is unchanged: the classic near drawer draws its near plants.
That is the one place a stored plant's mesh is still drawn, and it is the layer's own switch.

**What changed.**

| File | Change |
|---|---|
| `M:component/src/owned_composed_host.rs` | `ComposedHolder::of` asks `clade_store::source_for`. New stage `Deriving` (holds `clade_store::derive`'s ticket; when it answers the source is asked for again). `Failed`, a missing source where nothing derives (a game), and a derivation that ended without a source are `Off`: no Clade. A source is derived at most once a holder. `material_sections`: a derived plant's material `i` draws with section `i` (`derived_sections`), an authored one's by what it is. `is_off`. The store, the derivation, the preparation and the loader are reached through four function pointers (`Hooks`) so the stages are tested without a project. `plant_source_of` is deleted |
| `M:component/src/owned_geometry_host.rs` | A holder is given a plant only when an owner wants the mesh composed and Clade is on (`wants_plant`), made in the sync's holder loop (so a layer's switch or the Clade setting turned on later makes it). A sync settles when every plant is resident or `Off` (it never settled while any holder had a plant) |
| `M:api/src/owned_geometry.rs` | `OwnedGeometryWant::composed(mesh, materials)`, `wants_composed()`. Not part of the key |
| `F:component/src/stored_host.rs` | A layer's wants are composed ones when its `virtual_geometry` is set; flipping it remakes the wants (the layer's file key does not change) |
| `F:feature/place/shaders/stored_cull.wgsl` | `stored_decide`: a layer that asked draws a near plant only with `stored_ready_geometry` (a resident Clade), else lists it far. The three paths to the classic drawer (not resident, past the budget, pipelines compiling) are gone |
| `F:feature/place/shaders/stored_near.wgsl` | `near_geometry` draws nothing of a layer that asked, whatever a list says |
| `F:feature/place/shaders/stored_vg.wgsl` | no `CLASS_CLASSIC` test |
| `F:api/src/stored_cull.rs`, `F:api/src/shaders/{stored_visible,stored_geometry}.wgsl` | `CLASS_CLASSIC` and `stored_near_draws_vg` are deleted |
| `F:feature/place/src/settings.rs` | `clade_max_placements`: past it a plant is listed far; default 4096 -> **0** (no limit). New `clade_placement_depth_cull` (toggle, default off) |
| `F:feature/place/src/stored_vg.rs`, `F:feature/gbuffer/src/feature.rs` | `StoredVgPass::with_placement_depth_cull`; the node passes the setting |
| `F:feature/place/src/lib.rs` | exports `StoredCullBuffers`, `StoredCullLatePass` (P5's open item) |

**The derived cook is an editor task.** `clade_store::derive` queues one `asset_preparation::Job` a mesh
content (`.agents/ASSET_PREPARATION.md`): it runs on the preparation thread as a task titled
"Derive Clade source: <mesh>" (category `asset.preparation`, long), with phases (reading, grouping, cooking,
measuring against the mesh at N cameras, saving), cancellation between phases, and its gate. The frame thread
only polls the ticket. Nothing new is written to disk: the five files a mesh of P6, in the declared Clade
cache, under `clade_store::CACHE`.

**Which meshes are derived.** Only meshes a virtual-geometry layer names. A rock or a tuft of a layer drawn
classically is never given a source, costs no preparation and can fail no gate (it closes P6's "Which meshes").
With `clade.enabled` off no plant is made, and a virtual-geometry layer then draws its near plants far.

**P2's gaps.**

- **Second chance for placements.** The compose's test against the last frame's depth dropped a placement
  with no second test, so a placement uncovered this frame was a frame late. P5's mid-frame pyramid
  (`StoredCullPass::LATE_HIZ`) cannot give the second test: at drawer order 10 it holds the terrain, the meshes
  and classic near plants, and no foliage, so it would recover nearly every placement the first test hid behind
  other plants, at the cost of a second pass. The second test that exists is the meshes' foliage run's own
  cull, two passes over the instances (the last frame's depth, then this frame's with the run's early phase in
  it, plants included). So the compose no longer tests depth by default and the run decides; the compose still
  drops what is outside the view or under the size floor. `foliage.clade_placement_depth_cull` turns the
  one-frame-late prefilter back on where its row savings are wanted. Not timed.
- **The proxy and placements switch.** Read again: a plant is exactly one of the two in every frame (never
  both, never neither), each plant decides alone, and the proxy draws only where its error at the plant's
  nearest point is under a pixel and the plant is narrower than the width at which the cook gated the proxy
  against the full plant as drawn (`coarse::gate`). No cross dissolve was added (it needs a raster key, P4's
  files); the switch is below what a pixel shows. A new GPU test holds the exactly-one rule over a sweep of
  errors. Not looked at on hardware: the size is in render pixels, so with an upscaler a pixel of error is more
  than one output pixel.

**Trade-offs to confirm (each one setting).**

1. **`foliage.clade_max_placements` default 0.** With the old 4,096 and no mesh fallback, every near tree past
   the first few would be an impostor at near size. 0 makes every near plant a Clade, bounded by P2's proxy and
   placement tests, P3's whole-instance tests and the run's cluster budget, none of which was timed on the
   forest. If the frame runs long, set it back (the plants past it are then impostors, not meshes).
2. **`foliage.clade_placement_depth_cull` default off** (above).
3. **Near plants as impostors while their Clade is made.** A first open of a level derives and cooks every
   plant type once (the gate is 144 CPU pictures a mesh); until then those types are impostors at every
   distance, and a type with no atlas is not drawn near.

**Open.**

- **Games.** A game derives nothing and the cache does not ship (P6, "Packaging"): a plant with no authored
  source has no Clade in a packaged game and draws far. Packaging has to derive and ship the files.
- A plant whose derivation was cancelled is not queued again by the same holder; it is when the holder is
  made again (the layer rebinds, the editor restarts).
- `foliage.clade_max_placements` and its bins (`cs_clade`) are still there, off by default; remove them once
  the forest's timings allow ("Order").
- The classic near stages still run one lane a near-list entry and skip the Clade plants there.
- `CLADE_PLAN.md`, `CLADE_EDITOR_PLAN.md` and `FOLIAGE_STORED_PLAN.md` still describe the classic fallback and
  `CLASS_CLASSIC` (the main session's files).

**To run (the builder).**

```text
cargo check -p helio-mesh-api -p meshes_component -p helio-foliage-api -p foliage_component -p helio-pass-foliage-place -p helio-pass-foliage-gbuffer --tests
cargo check -p meshes_component --features prepare --tests
cargo test -p helio-mesh-api --lib owned_geometry
cargo test -p meshes_component --lib owned_composed_host       11 tests, 4 new: derived once then loaded; refused or
                                                               unfinished ends with no Clade; the start by the
                                                               store's state; a derived plant's sections by order
cargo test -p meshes_component --features prepare --lib owned_composed_host
cargo test -p meshes_component --lib owned_geometry_host       a_mesh_is_given_a_plant_only_where_an_owner_draws_it_as_one
cargo test -p meshes_component --features prepare --lib clade_store
cargo test -p foliage_component --lib stored_host              a_layer_that_draws_with_virtual_geometry_wants_its_meshes_as_composed_plants
cargo test -p helio-pass-foliage-place --lib settings          every_setting_reaches_the_configuration, host_defaults_are_the_default_settings
cargo test -p helio-pass-foliage-place --lib stored_vg         placements_are_tested_against_the_last_depth_only_where_the_setting_asks
cargo test -p helio-pass-foliage-place --lib stored_pass
cargo test -p helio-pass-foliage-gbuffer --test shaders_validate
HELIO_TEST_FALLBACK_ADAPTER=1 cargo test -p helio-pass-foliage-place --test stored_cull_gpu --test stored_near_gpu --test stored_vg_gpu
        stored_cull_gpu  a_layer_with_the_flag_lists_a_type_without_a_resident_clade_far_and_never_as_its_mesh
                         the_clade_budget_keeps_the_nearest_plants_as_placements_and_lists_the_rest_far
                         while_the_virtual_geometry_pipelines_compile_every_plant_they_would_draw_is_listed_far
        stored_near_gpu  a_layer_that_asked_for_virtual_geometry_draws_no_plant_here_resident_or_not
        stored_vg_gpu    a_plant_is_drawn_as_its_proxy_or_as_its_placements_never_both_and_never_neither
cargo test -p one_owner
cargo test -p installed_plugins                                 plugin_pass_lists, render_acceptance (no node changed)
cargo clippy -p helio-mesh-api -p meshes_component -p helio-foliage-api -p foliage_component -p helio-pass-foliage-place -p helio-pass-foliage-gbuffer -- -D warnings
just render-regress                                             foliage cases with a virtual-geometry layer change by design
```

Then, on hardware before the shaders stay: open `forest_ref_layout`, watch the "Derive Clade source" and
"Prepare Clade" tasks end, read the Problems panel's Project tab, and time `GBufferClassicSources` (expected
near zero for the trees layer), `StoredFoliageVg` and the foliage run's cull, raster and shade, interleaved
against the build before, with `clade_max_placements` 0 and 4096 and `clade_placement_depth_cull` off and on.
A fast pan for placements arriving late, and a slow dolly through the proxy switch for a pop.

**Report (helio-architecture).**

- **Design:** which representation a near plant takes is the stored cull's decision (foliage, `F:feature/place`);
  whether a mesh has a Clade is the meshes' host's (`M:component`), from the store's states. They meet at the
  existing rows (`OWNED_GEOMETRY`'s slot: not ready means no Clade) and at one new word of intent on the want
  (`OwnedGeometryWant::composed`) in `helio_mesh_api`. No kernel crate, no new key, buffer, pass or loop.
- **AAA comparison:** cluster renderers for foliage draw an assembly or its stand-in and never the source
  mesh, and stream toward detail from a coarse resident level, so a plant that is not ready shows coarser
  rather than costing its full triangle count. Here the stand-in while a Clade is made is the impostor the far
  field already holds. Cost after: no near plant of a Clade layer costs its source triangles; the cull's work
  is unchanged; derivation is offline, once a mesh content.
- **Deleted:** `plant_source_of`; `CLASS_CLASSIC` (Rust and WGSL); `stored_near_draws_vg`; the cull's three
  branches to the classic drawer; `ComposedHolder::section_overrides`; the compose's default depth prefilter.
- **Verified:** by reading only. Not run: every command above, `just arch`, the render regression, any frame.
  Not known: the forest's frame time with every near plant a Clade, which plant types pass the derived gate,
  and how long their derivation takes.

#### As built, derived plants from imported trees (derive revision 2, cook revision 11)

Written 2026-12-23, measured on the CPU harness with `plant/build/examples/derive_plants.rs` (the editor's
grouping, source, cook and gate on the command line). Nothing was drawn by the renderer yet.

- **A leaf matches by its shape, not by the order its file lists it in** (`helio_vg_build::parts::canonical`): a
  piece's corners get an order from their uvs and what surrounds them. `PartsOptions::plant_source` also leaves out
  the second uv set (a Clade's vertices have one; imported trees keep a pivot a leaf there) and lets a part be placed
  by any affine map, at 2% of the part's size.
- **Every reader takes a 3x4 placement.** Normals go by the cofactor or inverse transpose, a mirrored matrix flips
  the winding, the normal cone is not tested where the scale is not uniform, bounds and errors read the longest axis.
  A shear reaches further than its longest axis says, so a fit where it does by more than 10% (`MAX_SHEAR`) is refused.
- **Only a part that fills a cluster is placed** (`from_mesh::MIN_PLACED_TRIANGLES`). A smaller one is a piece of the
  plant's own prototype: its levels are cooked once a kind, and it costs no placement, no rows and no cluster of its
  own. The placed twig stays the unit the plan asks for; a single leaf never was.
- **What is left of a plant of leaves only is one piece per connected piece.** It was one piece for the whole plant,
  which could be neither thinned nor coarsened leaf by leaf.
- **A strip of bark is no tube** (`cook::MAX_OFFSET_RATIO`): its widening moved it instead, without limit.

### P7. Shadows (R9), after P3 and P4

`M:feature/shadow/src/*`, `M:api/src/shadow_proxies.rs` (the source seam), `F:feature/place/src/stored_shadow.rs`,
`F:feature/place/shaders/stored_shadow.wgsl`, then the cull and raster files once P3 and P4 are merged.

### Order

```text
P0 ──► P1  P2  P3  P4  P5  P6   (all six at once)
            │   └───┴──► P7
            └─ after P6: switch the host to source_for
then: remove foliage.clade_max_placements (P5's settings.rs, P2's shader word) once the A/B allows
```

- P0 lands and is built before anything else starts.
- P1 to P6 share no file. Their merges are independent; each keeps today's behaviour when its neighbour has
  not landed (stated in each package).
- P7 starts when P3 and P4 are merged.
- Docs: each package updates its "As built" paragraph here; `CLADE_PLAN.md` is edited by the main session
  only, so packages do not collide on it.

## 5. Verification gates

1. **Per package, before merge:** the plugin's tests for the crates touched (software adapter with
   `HELIO_TEST_FALLBACK_ADAPTER=1`, and DX12 with empty instance flags for every raster or cull pipeline
   change, the configuration that hid the first-instance fault), `cargo test -p one_owner`, clippy on the
   crates touched, naga validation of every changed shader, then a hardware smoke start before the shader
   stays in the tree.
2. **Images:** `just render-regress` through the GPU lock (`RENDER_REGRESSION.md`): the meshes' and foliage's
   gate cases unchanged for P0, P3, P4, P5 (non-composed output is bit-identical by construction). A new
   case, a near Clade tree against its full mesh, is blessed with P1.
3. **No visible quality drop:** the 16-camera fidelity check at 15, 30, 60 and 120 m against the pixel floor
   (M2.A), and the in-editor A/B sheets (Clade | classic | difference) at the suite's stations. Still-camera
   shimmer no higher than the 2026-12-11 pair (0.07 to 0.10 of the plant's pixels looking up).
4. **Frame time, interleaved A/B with pipelined frames, 2560x1440, TSR balanced, 4090:**
   - `forest_ref_layout` floor and canopy at `switch_pixels` 640 and 200: gate (b) of `CLADE_PLAN.md` 1.3,
     at most +1.0 ms at 200 over 640.
   - Clade-only (impostors off) at 0.5 M and at 4 M trees: GPU frame at most 10 ms at every station.
   - Impostor mix at the bench's settings: no worse than before the change at any station.
   - The plant sweep (0, 1, 100, 1000 plants in view): intercept and slope of each foliage pass.
5. **Scale:** the cull's counters show jobs and emitted clusters flat (within 10%) when the tree count
   behind the camera's view doubles and the view does not change.
6. **Memory:** Clade per-frame buffers within the 64 MiB setting, resident data within 512 MiB
   (`CLADE_PLAN.md` 1.3). Anything the cook writes stays inside the declared Clade cache budget
   (`DISK_USAGE.md`).

## 6. Unverified

- Every cost in section 1.2 marked "code" is a reading, not a timing. The seven list passes, the compose and
  the capacity-sized seed were never timed alone.
- The run's fixed overhead (depth pyramid, clears, resolve) with nothing in view: planned in item 5, not
  measured.
- Whether the foliage run's per-vertex part rule is a large share of the raster time: not measured; R6's
  rank depends on it.
- The alpha-test share of the hardware raster, and vertex setup against raster (no GPU counters; M2.E).
- The cost numbers of iterations 1 to 3 were taken with the trunk missing and with a tool that could average
  idle readings; `CLADE_PLAN.md` says they must be measured again.
- The offline iteration 4 results (roots 4/5/5, area 0.75 to 0.85) are from code that is not in the tree.
- Whether a 4 M-tree level keeps every tree in the visible list: the list holds 4,194,304 entries and the
  level 4,007,012 trees, so a view of the whole forest is at the limit.
- A derived cook's fidelity on aspen and alder: not tried.
- The 3 km forest's device reset (`SHADER_LOOP_AUDIT.md`): cause not confirmed; R7 bounds two candidate
  loops and does not claim to fix it.
- `just arch` cannot run from the agent shell on this machine (no Python); layer placement was checked by
  hand: every file listed is in the plugin layer.

## Report (helio-architecture)

- **Design:** a plan only. The cook and format changes live in the meshes plugin, the plant list in foliage,
  the cut, raster and shade in the meshes' virtual-geometry passes; the two plugins meet at
  `helio_mesh_api` and `helio_vg_format`. No kernel crate changes.
- **AAA comparison:** assemblies with instanced sub-hierarchies and merged coarse clusters, hierarchical
  two-pass occlusion, a pixel-error cut, compute raster of small triangles and a visibility buffer are the
  published shape of cluster renderers for foliage; the passes for the last three exist here, and this plan
  adds the first two. Cost after: clusters on the cut, bounded by covered pixels.
- **Deleted:** nothing by this document. Planned: `foliage.clade_max_placements` and its depth-bin budget
  stage, the per-frame whole-buffer instance clear, the full-mesh near fallback as a default.
- **Verified:** nothing built or run. Read in full: the skill, `stored_cull.wgsl`, `stored_expand.wgsl`,
  `stored_vg.wgsl`, `stored_pass.rs`, `vg_cull.wgsl`, `vg_composed.wgsl`, `vg_bindings.wgsl`,
  `vg_sw_raster.wgsl`, `vg_sw_raster_masked.wgsl`, `vg_hw_raster_masked.wgsl`, `vg_raster_common.wgsl`,
  `feature/vg/src/lib.rs`, `vg/format/src/run.rs`, `SHADER_LOOP_AUDIT.md`. Read in part: `vg-cull/src/core.rs`,
  `vg-raster/src/pass.rs`, `stored_vg.rs`, `stored_shadow.rs`, the shadow drawer, `owned_geometry_host.rs`,
  `owned_composed_host.rs`, `CLADE_PLAN.md` (1.3, 2, 3.4, M0.1, M2.D, M2.E, M3, M4, items 3 to 5, as built
  window 3), `RENDER_REGRESSION.md`. Not read: `vg-shade` beyond its dispatches, `vg-dense`, `stored_near.rs`
  and `stored_points.rs` beyond their headers, the cook crates' bodies, `MESH_IMPOSTOR_PLAN.md`,
  `ASSET_PREPARATION.md`.

#### As built, flicker fix

Symptom: leaves of Clade trees flash in and out on a still camera, with thinning off (`clade.min_part_px`
and `clade.min_twig_px` 0), `clade.temporal` off, and `foliage.stored_cull_occlusion` on or off.

Read and cleared (nothing in them depends on the frame, so a still camera gets the same answer each frame):
the group refine rule with its hold band (`group_refines`), `inst_identity` (translation, one rotation term,
asset: stable while nothing moves), the size floor and the placement depth test of `stored_vg.wgsl`
(`placement_hidden`: pure functions of the placement and the previous depth), the proxy/placements switch
(`plant_proxy_draws`: pure function of the plant's distance, no per-plant state), the two-phase policy (a
deferred job is only moved to the late phase, never dropped). Row order from `cs_compose` varies with atomic
order, but rows are named by `inst_identity`, not by position, so it does not change a decision.

Cause found: the cull's `budget_scale` controller (`next_budget_scale`, `VgCullCore::begin_frame`). When a bin
is at its ceiling and overflows, tau is raised for every instance so the cut fits. The cut is discrete, so
raising it makes the demand fall far under half the capacity (a cliff); the controller then relaxes by 5% per
read-back until the demand jumps over the capacity, rises again, and so on: a limit cycle with no memory (the
tile valve had the same shape and got a park, the budget did not). Every composed piece's level choice moves
with it, so leaves flash with thinning, temporal and occlusion all off. It needs a bin at `max_bin_capacity`,
which a dense forest with thinning off reaches. Not confirmed on hardware (no run was made): confirm with
`VG_DEBUG=1`, whose `budget_scale` and `overflow(vis ..)` columns should cycle before and sit still after.

Fix: `BudgetMemory` in `core.rs`. A relax step that is followed by an overflow has found the cliff: the scale
returns to the one that fit and parks, holding while the demand stays within `BUDGET_PARK_BAND` (1.5) of what
it was at the park; demand outside that band releases the park (camera, streaming, edits).

Tests: `budget_tests::a_still_camera_settles_on_one_scale_across_a_demand_cliff`,
`budget_tests::a_content_change_releases_the_park` (unit, `core.rs`) and
`cut_simulation::a_still_camera_accepts_the_same_clusters_every_frame` (CPU cut over 8 frames, many
distances and thresholds).

Open: the stored host's own buffers (`grown_capacities`) have no ceiling, so they cannot drop rows at steady
state. A GPU frame-to-frame test of the whole cull on a still camera (accepted bins identical over frames,
`tests/gpu_cull.rs` style) is not written.

Commands:
`cargo test -p helio-pass-vg-cull --lib budget_tests`,
`cargo test -p helio-pass-vg-cull --test cut_simulation`,
`cargo test -p helio-pass-vg-cull --test shader_validation` (WGSL is unchanged).

### As built, raster perf

Written 2026-12-20, after a 24 ms editor frame with `VgRasterEarlyFoliage` at 10.7 ms. Files:
`M:feature/vg-raster/{shaders,src,tests}` only. Nothing was compiled or run by the author (one builder):
the WGSL was checked by reading, so **`shader_validation` must pass first**. The gain below is a cost
model, not a measurement.

**What the read found (ranked by what a forest frame pays).**

| # | Cost | Where | Verdict |
|---|---|---|---|
| 1 | Per-pixel setup of an integer triangle: three edge products, a bbox test and a division for every pixel center a thread tests | `vg_tri_depth_at`, `vg_tri_cover_at` called per pixel in both 64-bit kernels | **Fixed** (below) |
| 2 | Tile counters (`VG_FLAG_COUNT_TILES`, on while Tier 3 or a debug view is on, the default): one global `atomicAdd` a triangle and tile and one a row of hits, every cluster of a tile on the same two words | both 64-bit kernels | **Fixed** (below) |
| 3 | Mip setup (three reciprocals, uv area, `vga_lod_for_area`) for every triangle, also those that cover no pixel center or lose every depth test | `vg_sw_raster_masked.wgsl` | **Fixed**: set up at the first pixel that reaches the alpha test |
| 4 | Hardware tier: a vertex invocation a triangle corner decodes and places its vertex again (3x the vertex work of a shared vertex), bins of 32/64/96/128 launch invocations that return at once for the unused triangles, masked fragments sample alpha before depth and 2x2 quads of a sub-pixel triangle are shaded whole | `vg_hw_raster*.wgsl` | **Not changed**: only the cull can route small triangles to the software tier and finer bins are its arguments |
| 5 | Visibility buffer atomics: one 64-bit `atomicMax` per covered pixel, no early-out against the key already there | both 64-bit kernels | **Not changed**: a 64-bit atomic load is outside the min/max capability the kernels validate for (see P4 "Not done") |
| 6 | Dispatch sizing | `pass.rs` | **Already by survivors**: both software dispatches and every hardware draw are indirect from the cull's counts; nothing is sized by capacity |
| 7 | Workgroup of 128 for a cluster with fewer triangles | software kernels | Idle lanes; a narrower group needs the cull's dispatch arguments (P3's file) |

**What changed.**

| Item | Where | What |
|---|---|---|
| Incremental integer walk | `vg_raster_common.wgsl` (`VgIntWalk`, `vg_int_walk_begin`, `vg_int_walk_cover`), `vg_sw_raster.wgsl`, `vg_sw_raster_masked.wgsl` | The edge functions are linear: the values at the box's first pixel and their steps give every pixel's values by integer adds (a multiply and add a pixel, no edge products, no bbox test, no division: the barycentric scale `1 / abs(a2)` is hoisted). Values are multiplied by the winding sign so "covered" is the sign bit of `e.x \| e.y \| e.z`. **Same numbers**: integers do not round, and `(-w) * (1 / abs(a2))` equals `w * (1 / a2)` bit for bit. A float triangle (box over 64 px; rare) keeps the per-pixel function |
| Tile counters in workgroup memory | `vg_tile_count.wgsl` (new), both 64-bit kernels, `shaders.rs::TILE_COUNT` | A cluster is under about 20 px on screen, so it touches a few tiles. A 4 x 4 block of tiles anchored at the least tile of the cluster's vertices is counted in workgroup atomics (136 B: 32 counters and 2 anchors) and written once a tile (16 threads, one barrier) when the workgroup ends. A tile outside the block (a cluster locked to the software tier) adds to the global counter as before. **Same sums.** One more `workgroupBarrier` at the end, none new before the triangles (the anchor is folded in by the existing vertex barrier). Off entirely when the flag is off |
| Lazy mip setup | `vg_sw_raster_masked.wgsl` | See row 3 |

**Cost model (a forest frame).** Let T be software triangles that reach the pixel loop, P the pixel centers
they test (box area), H the hits (covered, past the Tier 1 depth), C the clusters.

- Before: `T*setup + P*(3 edge products + 3 compares + division + 3 mul) + H*(atomicMax + tile bookkeeping) +
  (T*tiles + rows*runs)` global atomics on a handful of addresses per tile, masked adds `T*mip setup`.
- After: `T*setup + P*(3 adds + 3 imul + 3 compares + 3 fmul) + H*atomicMax + ~4 global atomics a cluster`
  (workgroup atomics for the rest), masked pays mip setup for triangles with a hit only.
- Expected: the pixel loop's ALU about halves (about 35 to 45 % fewer instructions a tested pixel); with
  Tier 3 on, the counter atomics go from thousands of same-address adds a tile to a few a cluster. If the
  raster is bound by the 64-bit atomic throughput (row 5) these do not move it; then the next step is
  the cull's, not this package's. **Estimated 10 to 25 % of `VgRasterEarlyFoliage`** (1 to 2.5 ms of 10.7),
  not the 2x the 100 fps target needs. The rest is the hardware tier (row 4) and the instance count.

**What this does not do, and the next steps.**

- The target needs the cull's side: route triangles under 1 to 2 px of a cluster to the software tier in bulk
  (`sw_edge_px`), finer hardware bins (24/48), and fewer clusters per instance at distance (Clade's levels).
  The raster would then see fewer, smaller workgroups; a 64-lane variant for clusters under 64 triangles
  needs the cull's dispatch arguments in lanes.
- A 64-bit atomic load (row 5) would allow skipping the alpha sample and the race for pixels a nearer triangle
  already holds. It needs `SHADER_INT64_ATOMIC_ALL_OPS` or a separate 32-bit depth plane the kernels also write.
- Measure first: `VgRasterEarlyFoliage` with `foliage tier3 off` (counters off) against on shows what the
  counter fix is worth; the Tasks/profiler per-pass split of the opaque and masked software dispatches shows
  which one carries the 10.7 ms.

**To run (the builder).**

```text
cargo check -p helio-pass-vg-raster --tests
cargo test -p helio-pass-vg-raster --lib            the_incremental_integer_walk_equals_the_per_pixel_evaluation (new),
                                                    reference::tests (tile counters, watertight grid)
cargo test -p helio-pass-vg-raster --test shader_validation     FIRST: naga on every module, workgroup memory
                                                                under 16384 B, the_64_bit_software_kernels_aggregate_their_tile_counters (new)
cargo test -p helio-pass-vg-raster --test fxc                   (Windows)
cargo test -p helio-pass-vg-raster --test gpu_raster --test gpu_composed --test gpu_masked \
           --test gpu_composed_masked --test gpu_bounds         pixels and per-tile counters against the reference
                                                                (raster_matches_reference compares every counter);
                                                                then HELIO_TEST_FALLBACK_ADAPTER=1
cargo clippy -p helio-pass-vg-raster --tests -- -D warnings
```

Then `just render-regress` and the interleaved A/B on `forest_ref_layout` (`VgRasterEarlyFoliage`,
`VgRasterLateFoliage`, with Tier 3 on and off).

**Report (helio-architecture).**

- **Design:** raster side only, in the meshes' `vg-raster` pass crate. The walk lives beside the setup and
  coverage functions it replaces for the integer path (`vg_raster_common.wgsl`, the one owner of triangle setup);
  the counter block is one file used by the two 64-bit kernels. No new key, setting or contract.
- **AAA comparison:** software rasterisers of micro-triangles step edge equations incrementally and sum
  per-tile statistics in shared memory before one global write; this brings the kernels to that shape. They
  still lack a hierarchical early-out against the current visibility key (needs the 64-bit load) and a
  bulk bounding-box setup shared by a cluster's triangles.
- **Deleted:** the per-pixel integer edge evaluation and division on the integer path of both 64-bit
  kernels, the per-triangle global tile atomics, the per-triangle mip setup of triangles that draw nothing.
- **Verified:** by reading, plus a new CPU test that mirrors the walk against `depth_at` bit for bit. Not run:
  every command above, any frame or timing; the 10 to 25 % is an estimate.

#### Cook revision 8 (one chain from piece to plant)

Written 2026-12-21. `clade_vg_cook` now takes the levels above: a piece's chain ends where its prototype's merged
levels begin (`coarse::pieces_below`), and the proxy is the finest of the plant's own levels that is within the gate
at some width (`coarse::proxy_levels`; `proxy_source` is gone). The `.cladevg` (version 5) also holds the share of the
sky the crown hides for every placement and for the proxy (`helio_mesh_api::crown_sky_light`), so near plants darken
inside the crown as their impostors do.

The Clade editor shows these levels and counts them (`clade_editor::composed`): it decodes the `.cladevg` and cuts it
with the cull's and the thinning's CPU twins, so its numbers are the renderer's. beech_B from 10, 25, 60 and 150 m:
2.6 M, 714 k, 260 k and 125 k.

#### Cook revision 9 (branches stay where they grow)

Written 2026-12-21. A level drew branches the plant does not have: the twig that stood for a group of short ones was
moved to the group's middle, off any branch, and nothing bounded how far bark moved, because coverage does not see it
(a twig a few pixels beside its place covers as much as in it). Two rules now:

- the longest twig of a group stands for it in its own place, with its own bends, as wide as the group's area asks up to
  `Recipe::thick` of the cell (`anatomy`);
- a level takes over only from the pixel size at which its bark is within `coarse::MAX_BARK_MOVE` (0.75 pixels) of the
  full branch's, whatever its coverage (`coarse::chain`).

Measured on the CPU (`merged_levels::stray_bark`, the share of bark drawn farther than a pixel from the original): the
beech branch at 14 m went from 10.1% (up to 6.8 pixels off) to none (0.7 pixels). Nine branches, three a species, are
within about a pixel from 2 m out; aspen's first level is still up to 5.4 pixels off at about 1 m, on 1.7% of its bark.

Triangles of beech_B, uncut by culling, revision 8 then 9: 10 m 2.25 M, 2.28 M; 25 m 685 k, 696 k; 60 m 264 k, 294 k;
150 m 127 k, 144 k. At 10 m it is still 1.14 times the original mesh (2.0 M). A measuring grid twice as fine does not change that
(-3% at 10 m, +2% at 15 m, 60% more cook time), so it was not kept.

`cull_shader_compiles_under_fxc` is not confirmed: FXC took 13 minutes on `cs_traverse` alone (the editor compiles
with DXC or for Vulkan).

### As built, near passes (2026-12-22)

What draws near plants, after the levels: choosing the clusters (`VgCullEarlyFoliage`), drawing them
(`VgRasterEarlyFoliage`), colouring them (`VgShadeFoliage`). Same pictures before and after.

| What | Where |
|---|---|
| A group's clusters share their parent's sphere and error, so whether the parent is refined is asked once a group (`parent_refines` in `do_group`) and not once a cluster. A dense canopy view tested 1.29 M clusters to draw 230 k; 508 k of them failed only this test. It tests 785 k now. The cook's tests assert the shared sphere and error | `vg_cull.wgsl` (`do_group`), `dag.rs`, `part_chains.rs` tests |
| The job queue moves by fetch-add (a counting semaphore, `state::Q_AVAIL`), never by compare-exchange, which let one workgroup claim a memory round trip. A claim waits for work, not for a turn | `vg_cull.wgsl`, `reference::queue_model` |
| A seeded run's instances are the first slots of the queue as they stand; nothing is written for them | `queue_seeds` |
| The shade lists the pixels in 8 x 8 tiles, so a workgroup shades neighbours; the resolve decodes no vertex, the shade solves the barycentrics from the triangle it places anyway | `vg-shade` |
| A material whose colour texture has no hole is not cut out, whatever it says (`MATERIAL_IMPORT.md`), and the cut-out raster reads uv and alpha only for materials that are | `materials`, `vg_*_raster_masked.wgsl` |

**Timings.** In the editor on `forest_ref_layout`, near plants on, the performance upscaling preset, a 4090; the same
build and trees with the old and the new shader files, each number the median of a run, three runs a side, the editor started again
for each. A run differs from the next by up to half a millisecond and more in the dense view, so only the first row is a finding.

| ms | Dense canopy, old | new | Middle distance, old | new |
|---|---|---|---|---|
| Choosing (`VgCullEarlyFoliage`) | 2.95, 3.47, 3.26 | 1.26, 2.22, 2.31 | 2.70, 2.67, 2.64 | 1.88, 1.92, 1.88 |
| Drawing (`VgRasterEarlyFoliage`) | 2.02, 2.02, 2.02 | 2.02, 2.02, 2.03 | 1.72, 1.59, 2.26 | 1.34, 1.34, 1.34 |
| Colouring (`VgShadeFoliage`) | 2.57, 2.80, 2.92 | 2.81, 2.42, 2.41 | 1.90, 1.66, 1.64 | 1.82, 1.57, 1.57 |
| Whole GPU frame | 13.5, 13.6, 14.0 | 12.2, 13.4, 12.5 | 13.6, 13.2, 14.1 | 12.5, 12.0, 13.1 |

The old side ran before the last build (the seeding clean-up), the new side after it. Both sides have the opaque leaf
materials, so what those save is not in the table. 512 workgroups
(`VgCullConfig::max_groups`) beat 256 in both views (dense 1.9 against 2.7, middle 1.9 against 2.3).
The 10 ms target is not met.

**Leaves drawn from one side.** The forest's tree meshes were imported before a mesh kept its source's sidedness, so
their leaves read as one-sided and are missing where the camera sees their back; the glTF says two-sided. All near
clusters therefore go through the opaque raster. Tried with a shader override: crowns fill out and pale leaf
undersides show, and `VgRasterEarlyFoliage` costs about 1 to 1.5 ms more in the dense view, because a two-sided material takes the
cut-out raster. A re-import of the meshes is what turns it on. Not done: a two-sided opaque bin, which would avoid
most of that cost.

#### Lossless ideas tried after that (2026-12-22)

Shader variants in the editor, dense view of `forest_ref_layout`. The screen was off, so the card stayed at about
1.1 GHz with slow memory: the milliseconds are two to three times too high and compare only with each other. The
shipping version read 3.2 to 5.9 for drawing and 4.4 to 5.2 for colouring in these runs.

| Idea | Result |
|---|---|
| Hidden clusters tested against finer depth (up to eight times finer than the covering mip) | 996 of 235 k clusters hidden, against 215: nothing to gain, as the CPU study said |
| Small leaf clusters to the software raster (edge estimate divided by 4 and by 8) | drawing 5.3 and 6.4; in a small window 2.2 and 2.1 against 1.6. Not faster |
| Object rows read four words at a time in the shade | no change (4.5) |
| One read a texture instead of up to eight (`d-iso`) | no change (4.5, 4.6) |
| Colouring without the material | 1.3 to 1.4; with all seven targets written, 2.0. The cause was not the evaluation but the texture notes in it: next section |

#### The texture notes were most of colouring (2026-12-22, built)

Every texture read of a compute stage noted the mip it wanted in one shared atomic word a texture, so a screen of
leaves waited on a few words. A stage's points now take turns (`texture_demand_take_turn`,
`materials/api/shaders/texture_demand.wgsl`: one in 16 a frame, each within 17 frames; the host holds a level 4 s).
Used by the leaf shade (`vg_shade.wgsl`) and the surfaces rays hit (`mesh_hit_surface.wgsl`). GPU ms on a 4090 at full
clocks, 3456 x 1374 window:

| | before | after |
|---|---|---|
| `VgShadeFoliage`, dense view | 2.45 to 2.88 | 0.43 |
| `VgShadeFoliage`, middle view | 1.61 to 1.86 | 0.32 |
| `MeshHitSurfaces gi`, dense view, GI on | 0.61, 0.62 | 0.08, 0.10 |
| Frame, dense view | 13.1 to 13.6 | 10.5 to 11.1 |
| Frame, dense view, GI on | 14.4, 14.4 | 11.8, 12.3 |

Two pictures of the change differ as two pictures of one version do (about 1.3 of 255: temporal noise). The decals'
collect still notes from every pixel: its uniforms have no frame number, and no level here has decals to time.

Looked for the same waste elsewhere, and found none: the streaming notes of the choosing step (2.25 without them, 2.2 to
2.5 with), far plants drawn as points (0.35, and 0.30 drawing none), the river's spectrum (its ripples read it). GI,
reflections and ray fog already add up in the workgroup; the sun page requests already take turns. A pass's own time
moves by up to 1 ms between runs, so trust the frame and repeats.

Open, none measured: starting the walk nearer the level
an instance needs (554 k of the 785 k clusters tested are levels that are then refined); a tighter proxy for the
impostors (`IMPOSTOR_HULL_PLAN.md`), the largest pass at middle distance. Time them with the screen on.
