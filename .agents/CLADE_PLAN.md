# Clade plan: instanced plant parts for close-range foliage

Sections 1 to 10 are the design as written before any building. What was built and measured since, the gate
results and the design revisions they forced are in "As built" at the end; read it first (it changes the visual
gate of 1.2, the ground truth, the cook's input and the order of M1). Written 2026-12-10 after reading the plans and
code named in section 9.
No source file, build, editor or GPU was touched for it. Every number marked "measured" comes from an
earlier session's record (the file and section are named); everything else is arithmetic or a target.

Clade is the foliage counterpart of virtual geometry. A plant is split into a trunk and branch skeleton
and a small set of swappable pieces: twig clusters, leaf clusters and needle shoots. Each piece is cooked once
into a short chain of levels and instanced thousands of times per plant and millions of times per frame. Close
up the result must look like the source plant; the cost must follow screen coverage, not the plant count or the
source triangle count. Clade also closes the species gap. The same-map forest uses stand-ins for spruce,
pine, oak and birch and has no heather, because those meshes are not in our assets; section 6 adds a species
generator, and the same cook takes imported species when they arrive.

## 1. Goal and success criteria

### 1.1 Goal

Inside the impostor hand-over, a stored plant (and later any mesh object flagged as a plant) draws as a
Clade: trunk and branches as real geometry, every twig or leaf cluster as an instance of a cooked prototype
at the level its projected error allows. Every level is real geometry: the source pieces, simplified pieces
drawn grown back to their area, or fewer pieces thinned by rank and enlarged. Flat cards are not a level (the
user's direction, "As built", M1). Past the hand-over the impostor and far points take the plant over, unchanged
(`.agents/MESH_IMPOSTOR_PLAN.md`, `.agents/FOLIAGE_STORED_PLAN.md`).

### 1.2 Visual criterion (the gate every phase that changes pixels must pass)

**Indistinguishable from the source geometry at the hand-over distance**, measured by an image difference
against the full-geometry plant:

- **Harness:** a CPU harness, `plugins/vendor/meshes/plant/build/tests/plant_fidelity.rs`. It extends
  `vg/build/tests/shape_fidelity.rs` with alpha-tested textures, albedo and a fixed directional light. It renders
  the full plant and its Clade at the same camera.
  - Cameras: 8 yaws (45 degree steps) times 2 pitches (0 and -30 degrees).
  - Distances: the plant at 100%, 50% and 25% of its hand-over distance. The hand-over is the shared pixel-width
    switch (`impostors.switch_pixels`, `representation.wgsl`), not a metre value.
  - Image: 768 px high, 2x supersampled.
  - Dithered pixels are resolved by averaging 8 frames of the dither sequence, which stands in for the temporal
    pass.
- **Thresholds (per camera):**
  - coverage IoU >= 0.985;
  - mean absolute difference <= 2.0 levels (8-bit, all three channels);
  - 99th percentile of the per-pixel difference <= 24 levels;
  - covered area within +-1.5% of the full plant's.

  The IoU and area values are taken from the existing smart-parts regression gate
  (`smart_parts_group_identical_leaves_and_keep_coverage`: IoU >= 0.985 and area within 3% at near and mid),
  tightened on area. The colour values are the "changes under a level are noise" rule of the parity passes plus
  a margin.
- **In-engine check:** a render regression case (`tools/render_regress`) with Clade on and off at a fixed
  camera on one plant at its hand-over. The stored reference is the "off" image (full geometry). The case passes
  when the "on" image is within the case's blessed noise floor plus 2 levels mean.
- **Same map:** at the six stations of `forest_ref_layout.level`, the image difference against the reference
  pictures (`bench\tools\imgdiff.ps1`, the third and fourth parity passes' method) must not get worse at any
  station. "Worse" means by more than the 1-level repeat noise recorded in "Fourth parity pass".

### 1.3 Performance criteria

| Measure | Target | Why this number |
|---|---|---|
| GPU ms per 1,000 visible close plants (cull, expansion, G-buffer; 2560x1440, RTX 4090, trees of the forest's species mix) | <= 0.25 ms | 8,192 plants (`near_max_plants`) x 0.25 = 2.0 ms, the most the near field may take (next row) |
| Shadow casting of the same plants | <= 0.10 ms per 1,000 | shadow levels are one or two levels coarser (section 3.6) |
| Near field, whole frame | <= 2.0 ms at the worst station | see the forest budget below |
| 4M-tree forest (`forest_ref_layout.level`, 4,007,012 trees), whole GPU frame, 2560x1440, TSR balanced, RTX 4090 | <= 8.3 ms at every station | the user's 120 fps target |
| Near-field triangles drawn, whole frame | <= 8 M | screen bound, below |

**Forest budget, with the arithmetic.**

- The fourth parity pass measured 2.1 to 4.4 ms at 0.9 MP (1247x720 internal). It estimated, without
  measuring, 7.5 to 8.0 ms at the worst station (canopy) at 2560x1440 balanced. So at today's switch distance
  there is 0.3 to 0.8 ms of headroom, and the near field cannot simply be added on top.
- Moving the switch to the references' distances (`switch_pixels` 200: trees to about 50 m, grass to about 25 m)
  measured +7 ms, with `GBufferClassicSources` at 7.6 ms. It gained 1.3 levels at the floor and was rejected
  ("Fourth parity pass", item 1, ledger row 16).
- Clade therefore has two gates:
  - **(a) Cost-neutral or better at today's switch:** near-field GPU ms <= 50% of the full-geometry near drawer at
    the floor and canopy stations.
  - **(b) The references' hand-over within budget:** with `switch_pixels` 200, at most +1.0 ms over today's switch
    with full geometry, at the floor and canopy stations.

  Meeting (b) is what lets the default switch move and close the 1.3 levels.

**Why the near field is screen bound.**

- With every part at about 1 px of projected error, a level's triangles are a few pixels each. The near field's
  triangle count then follows the covered pixels times the depth complexity, not the plants.
- 2560x1440 is 3.69 MP; at TSR balanced the internal frame is about 1.64 MP. With foliage depth complexity about
  4 (crowns seen through crowns), that is about 6.6 M covered fragments.
- At 1 to 2 px per triangle that gives 3.3 to 6.6 M triangles; with margin, the 8 M row above.
- The web reference reports the same thing: its cost stops falling below about 15 M triangles because leaf
  fragments remain ("Reference comparison for the near drawer").
- So the second lever is fragments: alpha-tested overdraw. Sections 3.3 and 3.5 cut it by turning cut-outs into
  geometry, and occlusion culling (3.4).

**Memory and disk limits (declared, section 3.8):**

- resident VRAM for Clade data: <= 512 MiB (setting);
- per-frame buffers: <= 64 MiB (setting);
- cooked `.clade` file: <= 256 MiB per asset (cook fails with a finding above it).

## 2. Audit: what exists and where it stops

### 2.1 Near geometry of stored plants (built, `FOLIAGE_STORED_PLAN.md` "Near geometry, as built")

- **Path:**
  - `stored_cull.wgsl` lists a plant NEAR when the meshes hold its type's sections (`OWNED_GEOMETRY`).
  - `StoredNearPass` (`plugins/vendor/foliage/feature/place/src/stored_near.rs`, `shaders/stored_near.wgsl`)
    counting-sorts near plants into one indirect draw per section row.
  - It writes one 208-byte `GpuInstanceData` per (plant, section) and offers them through
    `helio_mesh_api::ClassicSources`.
  - The shared classic G-buffer drawer draws them.
- **Hand-over:**
  - Rows carry the plant's `stored_sphere` (`stored_instance.wgsl:78-80`) and `INSTANCE_FLAG_IMPOSTOR_READY`.
  - The drawer computes the same `mesh_dissolve_level`/`mesh_dissolve_key` as the impostor, so the two keep
    complementary pixels.
- **Per-section culling:** each section has a bounding sphere found once from its vertices
  (`owned_geometry_host.rs`). `section_visible` in `stored_near.wgsl` tests it against five planes.
- **Leaf alpha:** `foliage.near_leaf_alpha` `hashed` (default) sets `RASTER_FLAG_HASHED_ALPHA`
  (`helio_mesh_api::owned_geometry`, bit 14) on alpha-tested opaque sections, read by `gbuffer.wgsl`. The bench
  uses `test`.
- **Limits, read from the code and the ledger:**
  1. **Whole plants at full detail.** Nothing coarser than the asset's level 0 exists. A beech is a 2.0 M-triangle
     flattened mesh and hazel 891 k ("Reference layout A/B" 2; `VG_SHAPE_FIDELITY.md`). The measured cost:
     `GBufferClassicSources` 7.6 ms at `switch_pixels` 200 on 0.9 MP.
  2. **A "section" is a material split** (bark, leaves), not a spatial part. Per-section culling does not cull
     the far half of a crown ("Line-for-line: near geometry", part culling row).
  3. **208 B per (plant, section)** and `ROWS_PER_PLANT` 4. Per-part rows at this size are impossible: 16 k parts
     x 8 k plants x 208 B = 27 GB. The row size is fine per section and a wall per part.
  4. **No near-geometry shadows.** Near plants cast through their impostor proxies ("Near geometry, as built" (d)).
  5. **No wind** on stored plants (rows had `prev_transform == transform`; the plant tier has been built since, 3.6
     "As built").
  6. **Blended and forward-only sections draw nothing here.**
  7. **Plane cards seen from behind are not flipped** (`plane_cards_double_sided` not built).
  8. **Brighter than the impostor.** The mesh lacks the impostor's baked occlusion and sky visibility. The web
     reference measured 11.6 levels for the same mismatch; ours is not measured.

### 2.2 Impostors and far points (built, measured)

- **Impostors:** hemi-octahedral 12x12-view atlases, about 69 MiB each before the texel-size change (42
  resident: 2.9 GB, "Where the 2.8 GB went"). The atlases are baked from the full mesh.
- **Bake:** AO (6 rays) and sky visibility (12 rays) are folded into the occlusion channel
  (`impostors.bake_visibility_rays`).
- **Lighting:** the broad crown transmission lobe (`SURFACE_FLAG_BROAD_TRANSMISSION`, setting
  `shadows.leaf_transmission_lobe`).
- **Far points:** below `far_point_pixels` (2; bench 6) plants are points from the atlas mean.
- **Cost:** 2.1 to 4.4 ms for the whole forest at 0.9 MP (fourth pass).
- **Clade does not change this tier.** It must hand over to it without a seam: the same sphere, the same
  dissolve, lighting that matches (section 3.7).

### 2.3 Virtual geometry on trees (built, opt-in, breaks on trees)

- **The user's verdict (2026-12-09):** VG "breaks horrendously" on trees. It is opt-in per volume
  (`virtual_geometry`, default off), and benchmarks use impostors only.
- **Cause, measured on the CPU** (`VG_SHAPE_FIDELITY.md`):
  - **Geometry is not the failure:** at tau 1 px every class keeps IoU >= 0.989.
  - **Thin leaves are.** A leaf replaced by anything other than itself moves by a leaf size (a Hausdorff error),
    so hazel's mid cut stays at about 64% of the source, about 50 triangles per covered pixel.
  - **The shading term** in the stored error ran up to 100x the position error (fixed in cook revision 14).
  - **Merged leaf cards** took unscaled member attributes.
- **Smart parts** (`vg/build/src/parts.rs`, blob `VGPT` v2; consumer `vg/format/src/parts.rs`, `PartsAsset::plan`):
  - Extraction: connected components; leaf-like at most 512 triangles, at most 25% of the diameter.
  - Prototypes: Horn-fitted, tolerance 6%.
  - Levels: halving with an area `grow`.
  - Thinning: by a stable `rank` with `1/sqrt(d)` enlargement.
  - Result on hazel: 17,376 leaf-like pieces become 16,567 instances of 340 prototypes; the mid cut halves
    (570 k to 290 k) at IoU 0.972.
  - **Limit: the trunk remainder.** 221,884 triangles, of which 151,670 are twigs fused to leaves. Connectivity
    cannot split them, and smooth-patch segmentation tore bark (IoU 0.816).
  - **CPU only.** The GPU consumer is not built.
- **Clade takes this over** (section 7, Deleted). Smart parts is its groundwork, and one concept may not have
  two owners.

### 2.4 Stored foliage and the volume plan (built / designed)

- **Storage:** 16-byte `StoredInstance` records (32 for a plant that hangs, is stretched or mirrored) in 128 m cells (`helio_foliage_api::stored`). A type is a mesh
  asset plus material overrides.
- **Representation requests:**
  - `OwnedGeometryWants` (`helio_mesh_api::owned_geometry`) asks the meshes' host for classic geometry with no
    entity.
  - `ImpostorWants` asks for atlases.
- **Volume plan:** `FOLIAGE_VOLUME_PLAN.md` makes `FoliageVolume` the one component. It has `virtual_geometry`
  (default off) and `smart_parts` (default off, under `virtual_geometry`).
- **What Clade changes:**
  - **The volume:** `smart_parts` is replaced by a `clade` per-volume toggle (section 3.9). It does not live
    under `virtual_geometry`, because Clade does not need VG.
  - **Wants:** one want follower serves classic, Clade and VG requests. Both plans already ask for that
    ("Overlap" in "Type to atlas"; slice 7's note on one follower).

### 2.5 The stand-in species problem (measured)

- **The same-map level** (`forest_ref_layout.level`, "Reference layout A/B"): 4,007,012 trees in eight reference
  species. We hold beech, hazel and grass (2.86 M trees). The stand-ins:

  | Species | Stand-in |
  |---|---|
  | Pine (690,204 trees) | aspen_A |
  | Oak (134,769) | aspen_B x1.64 |
  | Spruce (25,141) | beech_A x1.08 |
  | Birch (447,893) | alder_C x1.07 |
  | Heather (27,099) | none: dropped |

- **What they cost, read from the parity passes:**
  - single pale far pixels are whole stand-in trees ("Second structural parity pass");
  - plants' light over albedo is 0.6 to 0.8 of the reference's at ridge and far, "not separable while the species
    are stand-ins";
  - the remaining aerial and far differences after every engine fix are listed as "the stand-in species".
- **No source exists on disk.** `fab-forest\zips` holds alder, hazel, aspen, beech and grass. The low-poly
  `BirchTree_*` meshes are another art style.
- **Import audit, unverified:**
  - Our beech is 2.0 M triangles. The reference counts 27.4 M after expanding instances.
  - So either the asset carries instancing that our import flattens or drops, or we imported another cut. Not
    verified (section 8). The USD loader is `solid_usd::UsdLoader` (`plugins/vendor/meshes/asset-compat/src/lib.rs:166`).
  - Whether it keeps `PointInstancer` / instanceable prims is not known. M0 answers it, because an asset already
    authored as instances is the best possible Clade input.

## 3. Target design

### 3.0 Design note (helio-architecture step 3)

**How the industry solves close-range foliage (techniques, described generically; sources in section 10):**

1. **Authored instancing in the asset.** Procedural tree modellers and scanned-plant libraries build a plant from
   a branch skeleton plus a few twig and leaf prototypes placed many times. Engines that keep that structure draw
   leaves as instances, not as one flattened mesh. Cost: memory per prototype and per instance record. Breaks
   when the importer flattens.
2. **Leaf and twig cluster instancing with per-cluster LOD.** Each cluster switches from geometry to fewer
   triangles to a few textured planes by projected size. Cost: transitions that pop unless dithered. Breaks when
   a cluster's planes are seen edge-on.
3. **Billboard clouds** (Décoret et al. 2003). A cluster is replaced by a handful of planes chosen to cover its
   geometry, with baked colour, normal and opacity. Very cheap. Breaks at grazing angles and when baked lighting
   is wrong; our bake stores material data only, so lighting stays dynamic.
4. **Volumetric and voxel aggregates** (Decaudin and Neyret 2004; recent production voxel-brick foliage described
   in public talks and documentation). Far foliage becomes a filtered density volume, so thin structure keeps its
   coverage. Cost: memory per species and a separate raster or march path. Breaks close up, where leaves must be
   surfaces.
5. **Multiview (octahedral) impostors.** We have them (`MESH_IMPOSTOR_PLAN.md`).
6. **Alpha handling.**
   - Hashed alpha with temporal accumulation (Wyman and McGuire 2017) keeps coverage under minification.
   - Alpha-to-coverage costs MSAA bandwidth (+4 ms measured in the web reference).
   - Opacity-aware simplification and alpha-trimmed card polygons cut overdraw.
   - Converting cut-outs to real leaf outlines removes the alpha test and restores early depth.
7. **GPU-driven culling and compaction** (Haar and Aaltonen 2015, and later talks). Per-instance and per-cluster
   frustum, size and two-phase Hi-Z occlusion; compaction into indirect draws grouped by geometry.
8. **Wind through vertex-animated instances** (Zioma, GPU Gems 3 ch. 6; Habel 2009). A hierarchy of pivots: trunk
   sway, branch bend and leaf flutter evaluated in the vertex stage from per-instance pivot and stiffness data,
   with the previous frame's displacement for motion vectors.
9. **Transitions without popping.** Per-pixel stochastic dissolve between representations (we have it), and
   geomorphing where topology allows (a cluster DAG within the trunk).
10. **Leaf lighting.** Thin-surface transmission (Habel et al. 2007), per-instance baked occlusion, and crown-normal
    blending so a mid-distance crown shades like a volume.

**Why ours is at least as good for our constraints:**

- **It keeps the tiers we already have.** The impostor and points beyond the hand-over are measured within budget.
  Clade covers only the range inside the hand-over, where the competitor-class voxel approach does not apply
  either.
- **It is generic.**
  - A Clade is a mesh representation owned by the meshes plugin, offered to any owner: stored plants first,
    mesh objects later.
  - No kind name enters core or the editor.
- **It scales with covered pixels**, through a projected-error level choice per part, not with plants or source
  triangles.
- **A modest GPU drops levels by setting.** `clade.pixel_error` 1 to 4 px and `near_max_plants` lower; no
  separate code path.
- **A voxel tier is not proposed.** Our impostor already fills that distance at 2 to 4 ms for 4 M trees. Adding
  one would be a second far representation (one-owner rule) without a measured need. It is recorded as an
  alternative in the risks (section 5).

**What scales with what:**

| Cost | Scales with | Not with |
|---|---|---|
| CPU per frame | nothing per plant or per part; per frame a fixed handful of dispatches and one bind group per (prototype, level) bucket in use (at most `MAX_BUCKETS` 4096) | anything else |
| GPU cull | near plants x (branches + surviving parts) | the file's plant count |
| GPU raster | covered pixels x depth complexity (above) | |
| Memory | resident species x (prototypes + part table + trunk) plus a per-frame list bounded by a budget | |
| Disk | per asset, bounded | |
| Edits | an edit to a stored volume changes records only | Clade data is per asset |

**Where it lives:**

- **Meshes plugin.** It already owns mesh representations: classic, impostor, VG, owned geometry, and the
  smart-parts cook this replaces. That covers the cook, the format, the host, the expansion pass and the drawer
  change.
- **Foliage plugin.** It asks for Clade for its types and lists near plants, as it does for classic geometry.
- **Species generator: a new editor-only plugin** (section 6). Authoring a species is not drawing one, and a game
  links none of it.
- **Helio core:** nothing new. The frame, draw phases and G-buffer are used as they are.

### 3.1 How a plant is decomposed

A Clade asset has three layers, cooked from one `.mesh` (plus its materials):

```text
Clade
  skeleton   trunk and branches as solid geometry (opaque, manifold-ish): drawn as real geometry with its own
             levels (classic levels from the cook's simplifier, or a VG cluster DAG when virtual_geometry is on)
  branches   a node per branch segment: pivot, axis, length, parent, stiffness, phase: wind and per-branch culling
  parts      instances of prototypes, each attached to a branch node: a twig with its leaves, a leaf cluster, a
             needle shoot, a flower raceme
  prototypes a few hundred per species, each a chain of levels:
             L0 source geometry (cut-outs converted to outlines where cheaper, 3.3)
             L1 simplified geometry, error measured on rendered coverage (opacity-aware)
             L2.. coarser simplified geometry (vertex clustering where topology stops the simplifier), drawn
                grown back to L0's area
             L3 thinning: the coarsest level, fewer instances by stable rank, survivors enlarged so the
                expected covered area is kept
             (no flat cards or billboard clouds at any level: "As built", M1)
```

**Rules:**

- **Classification is geometric, then by fit.**
  - Pieces are connected components (the smart-parts extractor, kept).
  - A piece that is not leaf-like but holds leaf-like regions is a **fused twig**, cut by **thickness along its
    stem** (section 3.2). The remainder of the twig, not the leaves, joins the skeleton.
- **The twig cluster is the main unit, not the single leaf.**
  - A hazel leaf is about 25 triangles: 8.5 k triangles over 340 prototypes, `VG_SHAPE_FIDELITY.md`.
  - At 16,567 instances per plant, per-leaf instancing pays a cull lane and an 8-byte list entry per 25
    triangles.
  - A twig cluster of 10 to 60 leaves pays them per 250 to 1,500 triangles, and gives the cull a
    second level (cluster sphere, then its pieces).
  - The cook builds clusters bottom-up: leaves attached to the same twig form a cluster. Clusters with the same
    topology class fit one prototype (Horn's closed form, as now) at tolerance 6% of the cluster size. A cluster
    that fits nothing is split into leaf parts, which do fit, rather than left in the skeleton.
- **Mirror images fit.** `parts.rs` rejects mirrored leaves. The cook fits a reflection (determinant -1) and
  stores a mirror bit; the drawer flips the winding (section 3.4, bit `PART_MIRROR`). This about doubles the fit
  rate on bilateral leaves. Not measured: an estimate from leaf symmetry.
- **Assets authored as instances are taken as they are.** A `.plantgraph` sidecar (section 6) or preserved USD
  instancers are ground truth and skip the fitting.

### 3.2 How swappable pieces are chosen and generated (offline preparation)

All of it runs in the **`AssetPreparer`** registration (`crates/core/asset_preparation`), so the editor and
packaging prepare and a game prepares nothing:

- **Registration:**
  - `meshes_component::clade_prepare` registers `AssetPreparer { origin, id: "clade", label: "Plant parts",
    jobs }` under the `prepare` feature of `meshes_plugin` / `meshes_component`, next to `impostor_prepare` and
    `virtual_geometry_host::jobs`.
  - `jobs` returns one `Job` for a `.mesh` whose import settings have `clade` on and whose `.clade` is missing
    or stale.
  - Job key: `clade:<source hash>:<COOK_REVISION>:<options hash>:<VG COOK_REVISION>` (section 3.8, "What the
    cook's cache key holds").
- **Cook stages:** crate `helio-clade-build`, the successor of `vg/build/src/parts.rs` (moved, not copied).
  Each stage is a task phase with progress, and checks for cancellation.
  1. **Load** the mesh and its material slots (as `impostor_owned.rs` loads a source).
  2. **Extract** pieces: connected components by exact position (kept). Classify leaf-like, fused twig, or
     skeleton.
  3. **Split fused twigs by thickness.** Per piece, build the stem axis: the medial path of the piece's longest
     geodesic. Mark faces whose local thickness, the distance to the axis, exceeds `twig_max_radius` (default 1.5%
     of the plant height) or that lie within `leaf_min_distance` of the axis as stem; the rest are leaf regions.
     This replaces the smooth-patch rule that tore bark.
  4. **Cut-outs to geometry.** For an alpha-tested leaf card, trace the opacity texture's contour at the
     material's threshold (marching squares at the card's texel size), simplify it to `outline_max_vertices`
     (default 12), and triangulate. Accept when:
     - the outline adds at most `outline_max_tri_ratio` (default 4x) triangles over the card;
     - its coverage IoU against the alpha mask is >= 0.98 at the L0 size.

     An accepted card becomes opaque geometry: no alpha test, early depth works. A card holding many leaves
     yields one outline per leaf, which then cluster as leaves.
  5. **Cluster and fit prototypes:**
     - twigs: a stem plus the leaves attached to it;
     - leaves left alone;
     - Horn fit with reflection; tolerances `PartsOptions` (kept: 6%, uv 1e-3, normal 25 degrees);
     - `min_instances` 3 (kept).
  6. **Levels per prototype:**
     - **L1** from meshoptimizer simplification with an error measured on rendered coverage, not geometry. Render
       the prototype from 26 directions (cube faces, edges and corners) at the size where the level would be used;
       accept the lowest triangle count whose coverage IoU >= 0.97 and mean normal error <= 15 degrees. Prototypes
       are few, so this is affordable: 340 prototypes x 26 views x a few candidates, tens of seconds per species.
       Not measured.
     - **L2 and coarser:** simplified geometry by halves, then by vertex clustering (meshoptimizer's sloppy
       simplifier) where topology stops the edge-collapse simplifier; foliage levels drawn grown back to L0's
       area, bark levels not grown. No billboard or card level (removed on the user's direction, "As built", M1).
     - **L3:** thinning by rank of the coarsest level (real pieces, survivors enlarged).
     - **Errors:** each level stores its object-space error (the projected-error input) and its area `grow`
       (kept from `ProtoLod`).
  7. **Bake per-part occlusion and sky visibility**, consistent with the impostor:
     - Per part instance: 12 rays from the part centre over the sphere (the impostor bake's
       `bake_visibility_rays` count) against the whole plant's geometry. Store `skyVis` (8 bits).
     - Per prototype vertex: AO over the prototype alone (6 rays, `bake_ao_rays`'s count).
     - At draw time `ao = vertex_ao x mix(0.3, 1, skyVis)`, the impostor bake's formula ("Fourth parity pass"
       item 2). The near plant then darkens inside its crown as its impostor does, which closes limit 2.1 (8).
     - The CPU path traces through the cook's BVH; the GPU bake queue the impostor bake uses (`bake_trace.wgsl`)
       is the alternative if CPU time is over budget (decide by measurement at M1).
  8. **Skeleton levels:**
     - With `virtual_geometry` off: two classic levels (50% and 12.5% triangles, meshoptimizer, normal error
       bounded).
     - With it on: the skeleton is cooked to `.vgeo` (the existing VG builder). Trunk and branches are solid
       geometry, where VG holds IoU >= 0.989 (`VG_SHAPE_FIDELITY.md` findings).
  9. (Removed: the card atlas. Levels are geometry only, "As built", M1.)
  10. **Write** `<mesh>.clade` beside the mesh (section 3.8) with an FNV-1a 64 checksum. Write to `*.tmp`, then
      rename.

### 3.3 The file: `.clade` version 1 (byte layout)

All little-endian, 16-byte aligned sections. Owner: `helio-clade-format` (api level: `Pod` rows, parse, WGSL
snippet; no statics).

| Section | Bytes | Content |
|---|---|---|
| Header | 128 | magic `MPLT`, version u32 (1), cook_revision u32, flags u32; source mesh hash [u32;4]; materials hash [u32;4]; bounds min [f32;3], max [f32;3]; height f32, crown radius f32; counts u32 x 8 (prototypes, levels, parts, branches, skeleton levels, atlas bytes, vertices, indices); section offsets u64 x 4 (proto table, part table, geometry, atlas) |
| `ProtoRow` table | 32 each | `first_level` u32, `level_count` u32, `size` f32 (median extent, object units), `material_slot` u32, `flags` u32 (`TWO_SIDED`, `CUTOUT`, `TRANSMISSIVE`, `NEEDLE`), `sphere` [f32;3] (prototype-local centre; reach in `size`) |
| `ProtoLevel` table | 32 each | `first_index` u32, `index_count` u32, `first_vertex` u32, `error` f32 (object units), `grow` f32, `flags` u32, reserved u32 x 2 (no card kind: levels are geometry only) |
| `BranchNode` table | 32 each | `pivot` [f32;3]; `parent` u16, `depth` u16; `axis_oct` u32 (octahedral 2x16); `length` f32; `stiffness` f32; `phase` f32 |
| `BranchBounds` | 16 each | sphere of the branch's subtree (centre, reach), in plant space: the second cull level |
| `PartInstance` | **16 each** | word 0: x u16, y u16; word 1: z u16, scale u16 (log2 in 1/4096 steps about 1.0); word 2: quaternion smallest-three (2 bits index, 3 x 10 bits); word 3: prototype u12, branch u12, `sky_vis` u8. Position normalised to the header bounds: a 30 m tree is 0.46 mm a step. `PART_MIRROR` is the scale sign bit. Rank is `rank_of(index)` (kept), not stored |
| Geometry | | prototype levels' and skeleton levels' vertices (the shared pool vertex format) and u32 indices |
| Footer | 8 | FNV-1a 64 of everything before |

**Size, by arithmetic:**

- Parts: hazel-like at 16 k parts is 16 k x 16 = 256 KiB. A beech-like crown with twig clusters is about 5 k
  parts, 80 KiB.
- Prototypes: hazel's 8.5 k triangles with levels is about 1.2 MB (`VG_SHAPE_FIDELITY.md`).
- Skeleton: 222 k triangles is about 13.9 MB as `.vgeo`, about 10 MB classic for two levels.
- **Total: about 30 MB per tree asset**, against 52 MB for hazel's `.vgeo` today.

### 3.4 The instanced data layout and the GPU-driven pipeline

**Rows the meshes' host publishes (contracts in `helio_mesh_api::clade`, consumer-owned ABI):**

| Key | Row | Bytes | Notes |
|---|---|---|---|
| `clade_assets` | `CladeAssetRow` | 64 | by `owned_geometry_key`, sorted: `proto_first`, `proto_count`, `part_first`, `part_count`, `branch_first`, `branch_count`, `skeleton_section_first`, `skeleton_section_count` (rows of `OWNED_GEOMETRY_SECTIONS`), `bounds_min`/`extent` (decode of `PartInstance`), `height`, `flags` |
| `clade_protos` | `ProtoRow` | 32 | as the file, `first_level` rebased |
| `clade_levels` | `ProtoLevel` | 32 | indices rebased into the shared pools |
| `clade_parts` | `PartInstance` | 16 | as the file |
| `clade_branches` | `BranchNode` + `BranchBounds` | 48 | |

Rows are written once per resident asset (content-interned like the stored columns), never per frame.

**Per-frame buffers (owned by the pass, sized by budget):**

| Buffer | Bytes | Capacity |
|---|---|---|
| `NearPlant` | 64 each: model 3x4 f32 (48, frame-relative), sphere reach f32, tint seed u32, asset row u32, flags u32 (impostor ready, dissolve band, wind on) | `near_max_plants` (8,192): 512 KiB |
| `PartVisible` | 8 each: near-plant slot u32; part index u24, level u4, flags u4 (`FADE_IN`, `FADE_OUT`, `SHADOW`) | `clade.part_row_budget_mb` (64 MiB): 8.4 M parts |
| Bucket table | 16 each: asked, first, room, written | `MAX_BUCKETS` 4096 |
| Indirect draws | 20 each | 4096 x 20 = 80 KiB |

**Pipeline (all GPU; nodes in `helio-pass-clade`, meshes plugin):**

```text
stored_cull (foliage)          lists a plant NEAR_PARTS where the type's clade row is resident
foliage_stored_near (foliage)  writes NearPlant rows for NEAR_PARTS plants (instead of 208 B section rows)
     │  offers CladeSource { near_plants, count } through helio_mesh_api::CladeSources (by name)
     ▼
clade_cull (meshes)        one workgroup per near plant:
     1. branches: sphere vs 5 planes; projected size; a branch whose subtree projects under min_part_px
        is skipped (its parts thin, 3.5)
     2. parts of surviving branches: sphere vs planes; level = coarsest with error x scale x px_per_m <= pixel_error;
        in a level's fade band, list it twice (FADE_OUT on the finer, FADE_IN on the coarser)
     3. thinning at L3 by rank (survives(rank, density)) with 1/sqrt(density) enlargement (kept from parts)
     4. optional Hi-Z test (clade.part_occlusion, off by default; current-frame pyramid as the stored cull)
     5. count per (prototype, level) bucket in workgroup memory, one global add per bucket per workgroup
clade_layout               one 256-lane workgroup: prefix scan of buckets -> first/room; capacity clamp
clade_fill                 second pass over the same plants (same decisions, deterministic): write PartVisible
                               into its bucket; indirect args = (index_count, written, first_index, 0, first)
skeleton                       the skeleton's levels go through the existing classic path: one OwnedSection
                               per skeleton level, rows written by foliage_stored_near as today (or VG run)
     ▼
classic G-buffer drawer (meshes, feature/gbuffer)   draws the buckets with the prototype's material pipelines,
                               vertex stage fetches through mesh_instance_fetch (below)
shadow drawer (meshes)          the same buckets from a shadow cull with shadow_pixel_error (3.6)
```

**The one structural change to a shared drawer: `mesh_instance_fetch`.**

- The classic vertex stage today reads `GpuInstanceData` (208 B) at `instances[visible[i]]`. A private Clade
  drawer would duplicate the G-buffer drawer, which the skill forbids.
- Instead, the drawer's vertex stage gets one fetch function, `mesh_instance_fetch(i) -> InstanceXform`
  (model, normal matrix, previous model, sphere, flags, material instance word).
- It has two forms selected by a pipeline override constant `INSTANCE_FETCH`:
  - 0: the row, as today;
  - 1: composed. It reads `PartVisible[i]`, then `NearPlant` and `PartInstance`, and composes
    `plant_model x part_local`; wind is applied after (3.6).
- Owner: `helio_mesh_api` (WGSL snippet `mesh_instance_fetch`, beside `draw_rows.wgsl`). The drawer's pipeline
  key gains one bit.
- Only materials drawn by a Clade source compile the composed form, about two per species (bark, leaf).
- `ClassicSources` gains the flavour on `ClassicInstanceSource` (`fetch: InstanceFetch::{Row, Composed}`), so one
  offer API serves both.

**Plant-level hand-over (unchanged rule):**

- `NearPlant` carries the plant sphere (`stored_sphere`) and `IMPOSTOR_READY`. The composed fetch returns them,
  so the vertex stage computes the same `mesh_dissolve_level`/`mesh_dissolve_key` as the impostor drawer.
- Every part of a plant shares the plant's key, so the plant dissolves as one against its impostor.

**Fallback order per type** (decided by the cull, so a type never vanishes):

1. Clade resident;
2. else classic sections resident (today's near path);
3. else impostor.

### 3.5 LOD transitions without popping

- **Part levels:**
  - A part in its level's fade band (the last `clade.level_fade_band` = 25% of a level step, in log2 of the
    projected error) is listed at both levels.
  - Both copies call `mesh_dissolve_mask` with a key from (plant key, part index), against a level from its
    position in the band. They keep complementary pixels by construction, as `mesh_dissolve_keeps_geometry` /
    `_keeps_impostor` do today.
  - The function is the shared one in `representation.wgsl`, extended with a per-part key argument. No second
    dither.
  - Cost: parts in a band are drawn twice. At 25% band width, about a quarter of parts double: +25% part
    instances. That is the price of no pop, and is inside the 0.25 ms target's arithmetic (unmeasured).
- **Thinning at L3:**
  - The stable rank (`rank_of`) means a falling density removes parts in a nested order, and survivors grow by
    `1/sqrt(d)`. The same plants and parts every frame, so there is no flicker.
  - Kept from smart parts. Its far IoU loss (0.84) only matters inside the hand-over, where L3 is used by the
    smallest parts only.
- **Plant to impostor:** the existing per-pixel dissolve over `impostors.dissolve_band` (unchanged, section 3.4).
- **Skeleton levels:**
  - Classic levels cross-fade with the same per-pixel dither, plant-keyed.
  - VG skeletons morph by the cluster DAG's own continuity.
- **Temporal stability:**
  - The dither is static per pixel today. The web reference measured a frame-varying hash with the temporal pass
    at 0.84 levels against 27 without.
  - If that variant is adopted it is adopted in `representation.wgsl` for every drawer at once (its setting
    belongs to the meshes' impostor group), not for Clade alone.
- **Hysteresis:** none. A level is a pure function of distance and the setting, so a still camera never changes
  level. A moving camera crosses bands smoothly.

### 3.6 Shadows and wind

**Shadows:**

- **Source:** a `ShadowCasterSource` (the existing seam, `helio_mesh_api`) offered by the Clade pass. Per
  shadow face job it runs the same cull with the face's orthographic planes and `clade.shadow_pixel_error`
  (default 2 px of the face's texel size, which is coarser than the view's), and lists buckets the shadow drawer
  draws with the composed fetch.
- **What casts in the shadow pass:**
  - Leaf cut-outs: the material's fixed alpha test (hashed alpha is meaningless in a depth map).
  - Opaque outlines (3.2 step 4): no test at all.
- **Which plants cast as geometry:**
  - Near plants inside the hand-over cast as Clade.
  - Plants in the dissolve band cast as both, the union (the rule already chosen for the near drawer: "near
    plants cast without dissolve; in the band both cast").
  - The stored shadow source (`stored_shadow.wgsl`) skips plants the Clade source lists.
- **Cost target:** <= 0.10 ms per 1,000 plants (section 1.3).
  - Shadow cascades covering the near field are small: the near field is inside the first two cascades at 1440p
    (estimate).
  - Static-layer caching (`shadows` static layer) cannot hold wind-moving geometry. With wind on, near plants draw
    into the dynamic layer each frame; with wind off, into the static layer.
- **Traced sun shadows** (`impostors.traced_shadows`, `foliage.stored_traced_shadows`): near plants keep tracing
  through their impostor atlas in v1.
  - The mismatch is a shadow shape from the atlas for plants within the hand-over.
  - Setting `clade.shadow_source` (`geometry` default, `impostor`) chooses whether near plants use the shadow
    maps or the tracer.
- **The ray scene and GI** do not see parts in v1. They see the per-cell canopy volumes and impostors as today.

**Wind:**

- **Source of the wind:** the level's `WindComponent` (foliage plugin) through the `foliage_wind` row.
  - The meshes plugin reads it via `helio_foliage_api` as an optional requirement (`pulsar.foliage.api`, optional,
    in `plugins/vendor/meshes/pulsar-plugin.toml`).
  - `helio-foliage-api` does not depend on `helio-mesh-api` (its `Cargo.toml` depends on `helio-core` and,
    optionally, `helio-components`), so there is no crate cycle.
  - If the layer gate refuses a meshes-to-foliage api edge, the wind row's contract moves to a kind-neutral
    frame-input contract in Helio's frame api in the same change (M5 decides from `just arch`).
- **Evaluated in the composed vertex fetch, three tiers:**
  1. **Plant sway:** bend about the base, amplitude ~ wind speed^2 x height / stiffness, from the plant's tint
     seed phase.
  2. **Branch bend:** walk the part's branch node and up to `wind_branch_depth` (default 3) parents. Each rotates
     about its pivot and axis by `stiffness`, `phase` and the gust value at the pivot's world position.
  3. **Leaf flutter:** per vertex in the prototype's frame, weighted by the vertex's distance from the prototype
     origin (the petiole), phase from the part rank.
- **Previous frame:** evaluated at `t - dt` as well, written as the previous position, so motion vectors and TSR
  hold.
- **Cost:** about 40 to 80 ALU per vertex per evaluation, twice. At <= 8 M near-field triangles (about 5 M
  vertices) that is about 0.8 G ALU ops, a few hundredths of a millisecond on a 4090. Arithmetic, not measured.
- **Impostor consistency:**
  - The impostor is static, and a swaying near plant handing to a still impostor shows a step in the band.
  - Plant sway (tier 1 only) is applied to the impostor box's vertices and its march frame by the same function
    (`mesh_wind_sway` in `helio_mesh_api`, used by both drawers). Branch bend and flutter fade out over the
    dissolve band.
  - Setting `clade.impostor_sway` (default on).
- **Off:** `clade.wind` (default on). Off makes near plants static and lets their shadows go to the static
  layer.

#### As built: the plant tier of the wind (Plugin_Meshes #47)

- **One wind:** the level's `foliage_wind` row as the foliage placement resolves it (also with no grass), handed to
  the stored passes (`StoredWind`). No meshes-to-foliage edge was needed.
- **Sway is a shear of the model about the base**, along the plant's own upright axis (a plant that hangs swings from
  its root; `stored_lean`), written by the row producers (`stored_near.wgsl`,
  `stored_expand.wgsl`, `stored_vg.wgsl`) with one function (`helio_foliage_stored_sway`), not by a drawer: classic geometry, virtual geometry
  (ordinary types, Clade placements and proxies) and the impostor get the same matrices, so no `mesh_wind_sway` in the drawers and no change to the impostor march. It
  replaces the tiers' amplitude formula above with the sway band of the grass wind model, at most 0.08 m a metre.
- **Previous frame:** the row's previous transform is the lean at `t - dt`. A ground-conforming row keeps the change
  of the lean in the field that holds the ground (`instance_prev_model`).
- **Setting:** `foliage.stored_sway` (default 0, off; 1 is the full sway). No wind or 0: rows are kept and unchanged.
- **Bounds:** the stored cull's frustum tests and the near sections' test pad by the lean bound while it blows. The
  bounds sphere that keys the hand-over does not lean with the wind (it follows the plant's own upright axis).
- **Virtual geometry (Plugin_Meshes #47).** Every drawer of the foliage run reads the object row's matrices, so the
  culls, rasters and shade follow with no new pass or binding; motion vectors come from the previous transform as
  for any row. Three things had to know:
  - The foliage run names instances by where they stand, so a leaning one would be new every frame (no occlusion
    history, no level hysteresis). Its instances carry `VG_INST_SWAYS` while the wind blows and are named by what a
    horizontal shear leaves alone (`sway_identity`, `vg_cull.wgsl`: one more row read a job, only then).
  - A sheared matrix stretches a sphere past its longest column, so the instance context's `scale` is a stretch
    bound where the columns are not orthogonal (`vg_model_stretch`; upright rows keep their value).
  - The expansion's placement test and the `clade.cull = plant` sphere are widened by the lean.
- **Does not sway:** shadow casters (`stored_shadow`, traced sun; so a leaning plant's shadow, and its shadow on
  itself, is the upright plant's), the ray scene, far points (under a few pixels), and placed objects that are not
  stored plants.
- **Not built:** branch bend and leaf flutter (M5's remaining work).
- **Not checked:** in the editor (look, motion vectors under TSR, shimmer at the hand-over, cost).

### 3.7 Lighting and transmission consistent with the impostor and point tiers

All three tiers shade the **same material graph** through the deferred lighting pass. Only what each tier knows
differs:

| Term | Clade (near) | Impostor | Point |
|---|---|---|---|
| Albedo, roughness, transmission | material graph per part (leaf, bark) | baked from the same graph | atlas mean |
| Occlusion | `mix(0.3, 1, skyVis)` per placement ("Crown sky occlusion") | baked AO x sky visibility | atlas mean |
| Normal | leaf normal, blended toward the crown normal by distance (below) | baked per-texel normal | crown mean |
| Transmission lobe | leaf cosine near; broad crown lobe on the coarsest geometry levels | broad crown lobe (`SURFACE_FLAG_BROAD_TRANSMISSION`) | broad |
| Per-plant tint | `treeTint` from the record's variant (the impostor's, `INSTANCE_FLAG_TINT_SEED`) | same | own brightness (ledger: to switch) |

**Crown-normal blend** (`clade.crown_normal_blend`, default 0.5):

- A part's shading normal is `normalize(mix(n_leaf, n_crown, w))`, where `n_crown` points from the plant sphere
  centre to the part.
- `w` ramps from 0 at L0 to `crown_normal_blend` at the hand-over. At the hand-over the near plant then shades
  like its impostor's baked normals, which come from the full leaves filtered over a texel, so they are already
  partly crown-like.
- The blend value is set by the M6 harness: the value minimising the image difference between Clade and
  impostor across the dissolve band. 0.5 is a placeholder default until measured.

**Transmission flag:** parts drawn at their coarsest geometry levels or thinned set `SURFACE_FLAG_BROAD_TRANSMISSION`, like the impostor's
two-sided texels. Back-lit crowns then glow alike across the hand-over.

**The 11.6-level "mesh brighter than impostor"** (web reference) is the target of these three changes. M6's gate
measures it across the band.

### 3.8 Residency, disk and memory limits

**Disk (`.agents/DISK_USAGE.md`):**

- **Beside the asset.**
  - `<mesh>.clade` is written beside the `.mesh`, like `<mesh>.impostor`. It is rewritten in place when the
    mesh, materials or cook options change, so it never accumulates (`DoesNotAccumulate` in kind; `assets/` is not
    gated).
  - Bounded per file: the cook refuses above `clade.max_asset_mb` (default 256) with a finding naming the
    asset and its size.
- **Cache fallback.**
  - An unwritable asset folder keeps the file in `.pulsar/cache/clade/`, capped by
    `clade_store::CACHE` (8 GiB, 1,024 files, enforced after each save, as `impostor_store::CACHE`).
  - `crates/core/engine_fs/src/disk_budget/locations.rs`: the `cache` entry's `LimitedByOwner` text gains
    "clade/: trimmed by the meshes' clade store after a cook".
  - The gate `disk_budget_gate.rs` must pass with no allow-list change.

**What the cook's cache key holds** (as built, `meshes_component::clade_prepare`). A plant is current, and nothing
is cooked, when both of its files are:

| Input | `<name>.clade` | `<name>.cladevg` (the composed form) | Changes when |
|---|---|---|---|
| Source hash: FNV-1a 64 of the `.plantsrc` file's bytes | yes | yes | the source is written with other bytes |
| `helio_clade_build::cook::COOK_REVISION` | yes | yes | a build whose Clade cook changed |
| Options hash: `OPTIONS_HASH ^ Layer::cook_hash()` of `<name>.plantedit` (0 when it changes nothing cooked; the level bias is not in it) | yes | yes, in a layer block a plant without a layer does not have | a placement edit, a material override (its `section` too) or a tuning override of the plant |
| `helio_vg_build::COOK_REVISION` | no | yes | a build whose virtual geometry cook changed |
| File format version (`cooked::VERSION`, `clade_vg::VERSION`) | yes | yes | a build with a new format |

No project setting is in it: `clade.toml`, `rendering.toml`, `impostors.toml` and the other settings files choose
levels and draw, they do not cook. Two projects with the same `.plantsrc` share the cook by carrying the two files
beside it (`plugins/vendor/meshes/tests/clade_prepare.rs` changes every project setting and compares the bytes). A
project that holds a `.clade` but no current `.cladevg` still gets a job: it reads the stored `.clade` and only builds
the composed form.

**Memory:**

- **RAM.** Cooked bytes go through `pulsar_scenedb::Residency<T>` (`.agents/MEMORY.md`), counted against
  `streaming.cpu_cache_mb`. There is no second cache.
- **VRAM.** Resident Clade data (rows of 3.4, the prototypes' and skeleton's geometry in the shared pools, the
  ) is bounded by `clade.residency_budget_mb` (default 512).
  - Arithmetic: 8 species x about 30 MB = 240 MB fits; 16 species fit; 42 types (the 10 km level) would not at
    30 MB each.
  - So residency follows demand: an asset is resident while some near plant of its type was listed within the
    last `clade.residency_frames` (default 300). Least recently listed goes first when over budget.
  - An evicted type falls back to classic geometry or the impostor (3.4 fallback order).
  - Requests go through the want (`OwnedGeometryWant` gains a `clade` flag), and the host loads on a
    `helio_tasks` job.
  - The cull's NEAR_PARTS count per type is read back two frames late (the existing readback pattern) to mark
    demand. There is no CPU scan.
- **Per frame.**
  - `PartVisible` grows to need up to `clade.part_row_budget_mb` (default 64 MiB, 8.4 M parts). Parts past
    it are dropped from the farthest plants first and counted (`clade.overflow`).
  - Shrink delay as the impostor rows' `impostor_row_shrink_frames` pattern.
- **Stats:** `clade.plants`, `.parts`, `.parts_faded`, `.buckets`, `.overflow`, `.resident_mb`,
  `.evictions`, `.triangles`. All are read from the GPU counters, a frame or two late; none are logged per frame.
- **The VRAM tracker** stamps the pass's buffers with the owner `helio.pass.clade` (`.agents/VRAM.md`).

### 3.9 Settings (quality-first defaults; real settings, no environment variables)

**Project settings, group `clade`** (owner: `helio-pass-clade` in the meshes plugin, declared through
`helio-settings`, documented in `.agents/SETTINGS.md` when registered; each registered only when its consumer
lands):

| Key | Default | Range | What |
|---|---|---|---|
| `enabled` | true | | Clade on: its foliage runs draw with the VG machinery whatever the project's virtual geometry mode (with the mode off the machinery runs for Clade alone and ordinary meshes stay classic); off: Clade layers draw with the classic near drawer. Decided by the user, 2026-12-10 |
| `pixel_error` | 1.0 | 0.25..4 px | a part's level is the coarsest whose error projects under this |
| `level_fade_band` | 0.25 | 0..0.5 | share of a level step over which two levels dissolve; 0 pops |
| `min_part_px` | 1.5 | 0.5..8 px | parts below this thin by rank (was `PartsTuning::min_leaf_px`) |
| `max_boost` | 2.0 | 1..4 | largest survivor enlargement (density floor 1/max_boost^2) |
| `temporal` | off | | thinned survivors rotate every frame for the temporal resolve to average; off, a still camera draws identical frames (on flickers without TSR: 22-50 % of a beech's pixels, and under TSR still about twice classic's). Default **off**, decided by the frozen-animation, one-build TSR-on A/B (`clade_ab	mp_false` kept as `control_onesided_beechB`, and `tmp_true`, beech_B, 2026-12-11): off, Clade shimmers no more than classic (still-camera flicker share looking up 0.07-0.10 against classic 0.10-0.11 at 2-40 m); on, about twice classic's (0.13-0.17 against 0.08-0.09 up, 0.07 against 0.04 level at 10-40 m) |
| `part_row_budget_mb` | 64 | 8..1024 | per-frame part list memory |
| `residency_budget_mb` | 512 | 64..8192 | resident Clade data |
| `residency_frames` | 300 | 1..100000 | frames a type stays resident after its last near plant |
| `part_occlusion` | off | | two-phase Hi-Z test per part; off until M3 measures a gain (the reference measured at most 1.4 ms at the plant level) |
| `shadow_source` | geometry | geometry, impostor | near plants cast as parts or through their atlas |
| `shadow_pixel_error` | 2.0 | 0.5..8 px | shadow level choice, in the face's texels |
| `wind` | true | | near plants move in the level's wind |
| `wind_branch_depth` | 3 | 0..6 | branch nodes walked per part |
| `impostor_sway` | true | | impostors sway with the plant tier so the hand-over does not step |
| `crown_normal_blend` | 0.5 | 0..1 | shading normal blend toward the crown at the hand-over |

**Cook options** (stored in the file; a change re-cooks; mesh import settings, meshes plugin):

| Key | Default |
|---|---|
| `clade` | false for a mesh; true for a mesh imported or generated as a plant |
| `twig_max_radius` | 0.015 of the plant height |
| `outline_max_vertices` | 12 |
| `outline_max_tri_ratio` | 4.0 |
| `prototype_tolerance` | 0.06 |
| `uv_tolerance` | 1e-3 |
| `normal_tolerance` | 25 deg |
| `min_instances` | 3 |
| `max_asset_mb` | 256 |

**Per volume** (`FoliageVolume.render`, foliage plugin): `clade` (bool, default true: a type with a cooked
Clade uses it), replacing `smart_parts`. `virtual_geometry` keeps its meaning (VG for the skeleton) and
default (off).

### 3.10 How it registers as a plugin feature (no kind names in core or editor)

- **Meshes plugin root** (`meshes_plugin`):
  - registers the `clade` render nodes (`clade_cull`, `clade_layout`, `clade_fill`, the shadow
    source) through its feature registrar;
  - registers the settings group;
  - registers the `AssetPreparer` (feature `prepare`);
  - registers the `.clade` asset loader (`AssetLoaderRegistration`, kind `pulsar.meshes.clade`);
  - adds the rows to its descriptor's `pulsar.meshes.rows` members (`clade_assets`, `clade_protos`,
    `clade_levels`, `clade_parts`, `clade_branches`);
  - offers the debug views `pulsar.meshes` reserves for it (ids taken at M2 from the meshes' debug view table; none
    claimed here).
- **Foliage plugin root:**
  - sets the `clade` flag on its `OwnedGeometryWants`;
  - registers the NEAR_PARTS classification and the `NearPlant` writer in `foliage_stored_near`;
  - offers `CladeSource`.
- **Helio core, `crates/core`, `crates/editor`:** nothing. `architecture/kind-names.txt` does not grow; `just arch`
  must pass unchanged.
- **Species generator:** its own editor-only plugin (section 6), `editor_only = true`, reaching meshes only
  through the asset import seam. A game never links it.
- **Every registration** carries `origin: pulsar_plugins::origin!()` and is iterated with
  `pulsar_plugins::registered::<T>()`.
- **Absent plugins.** With meshes absent, foliage lists every plant as an impostor-less far plant, as today. With
  foliage absent, Clade still draws plant mesh objects (M9). `plugins/installed/tests/absent_plugins.rs`
  covers both.

## 4. Phases and gates

**Rules for every phase:**

- Load the helio-architecture skill first, and end with its report section.
- Delete what the phase replaces.
- Every phase runs the standard gates: `just arch`, `cargo test -p one_owner`, `cargo test -p installed_plugins`,
  the touched crates' tests, clippy on touched crates, and naga validation of new WGSL before the user builds.
- GPU tests run on a software adapter only, skipping where there is none (the `stored_near_gpu.rs` pattern,
  `--test-threads=1`). Tests never use the real GPU.
- Real frames are the user's run, or a `render_regress` run under the GPU lock, as `.agents/RENDER_REGRESSION.md`
  says.
- The same-map A/B uses `forest_ref_layout.level`, the six stations in `bench\cameras\forest_ref_layout.json`,
  `bench\tools\imgdiff.ps1` and the fourth parity pass's capture settings (1861x1074, TSR balanced). It runs only
  when the user allows a real render.

| Phase | What | Deletes | Gate |
|---|---|---|---|
| **M0** Baseline and ground truth | (1) The CPU harness `plant_fidelity.rs` (full plant vs representation, alpha, colour, metrics of 1.2), run on hazel, beech and the stand-ins for today's full near geometry and today's smart parts. (2) Audit of the USD path: does `solid_usd` keep `PointInstancer`/instanceable prims; why beech is 2.0 M against 27.4 M. (3) A render regression case in `plugins/vendor/foliage/regression/cases.toml`: one stored volume, a fixed camera on hazel and beech at the hand-over and at 25% of it, near geometry on. (4) Recorded baselines: `GBufferClassicSources` GPU ms and near plant count (`foliage.stored.near`) at floor and canopy at default `switch_pixels` and at 200 (the user's run). | nothing | the harness and case are blessed (3 runs, noise recorded); this doc gains a "Baseline" section with the numbers; the import finding is written here |
| **M1** Format and cook | `helio-clade-format` (rows, parse, WGSL snippet, layout tests Rust/WGSL), `helio-clade-build` (stages 1-10 of 3.2), `clade_prepare` preparer, `clade_store` with its cache cap, the disk-budget text | `vg/build/src/parts.rs` and `vg/format/src/parts.rs` move into the new crates (git mv, then changed); `VGPT` blob writer and its `.vgeo`-side hook | unit tests: blob round trip and determinism (same input, same bytes), Horn fit with reflection, thickness split on a synthetic twig (stem and leaves recovered exactly), outline trace IoU >= 0.98 on a synthetic leaf; `plant_fidelity.rs`: the CPU plan of every level meets 1.2 on hazel and beech at the three distances; size within `max_asset_mb`; `disk_budget_gate` passes unchanged |
| **M2** GPU expansion and composed fetch | `helio_mesh_api::clade` rows and `CladeSources`; `mesh_instance_fetch` snippet with both forms; the classic drawer's `INSTANCE_FETCH` constant and `ClassicInstanceSource::fetch`; `helio-pass-clade` cull/layout/fill; foliage NEAR_PARTS class and `NearPlant` writer; host residency and wants flag | nothing yet (classic near path stays as fallback) | software-adapter tests: cull equals the CPU plan for a set of cameras (same parts, same levels, same buckets); no part listed twice outside a fade band and none dropped under capacity; overflow counted; frame-origin step leaves rows frame-relative; the row form of the drawer unchanged (pass lists, `plugin_pass_lists`, `render_acceptance` unchanged); naga |
| **M3** Transitions | per-part fade band through the shared `mesh_dissolve_*` with a part key; L3 thinning; optional `part_occlusion` | the parts' CPU-side `PartsAsset::plan` (its rules now live in the shader and its CPU twin used by tests) | software adapter: complementary pixels for every pair in a band (no pixel kept twice or by none); render_regress temporal measures on a slow dolly through the hand-over (speckle pixels, mean change) within the blessed noise of the case with Clade off; the user's run: no visible pop at floor and canopy |
| **M4** Shadows | Clade `ShadowCasterSource`; stored shadow source skips Clade plants; `shadow_source` setting | the near plants' impostor-proxy casting while `shadow_source = geometry` | software adapter: face cull lists by face planes; render_regress case with a sun shadow of a near tree against full geometry (difference within noise + 2 levels); shadow GPU ms per 1,000 plants recorded |
| **M5** Wind | `mesh_wind_sway` (plant tier, shared with impostors), branch and flutter in the composed fetch, previous-frame evaluation, wind row access (or the frame-input contract if the gate refuses the edge) | `prev_transform == transform` assumption for near plants | unit test of the CPU twin; software adapter: previous position equals the current at `dt = 0`; zero wind leaves vertices bit-equal; render_regress motion-vector case (TSR on, wind on) within noise; the user's run: no shimmer at the hand-over |
| **M6** Lighting consistency | part AO and sky visibility (cook step 7), crown-normal blend, broad transmission flag from L2 | nothing | harness across the dissolve band: Clade vs impostor mean difference at the band's middle <= the impostor vs full-geometry difference at the same distance; same-map A/B at floor and canopy no worse than before |
| **M7** Budgets, residency, debug views, stats | residency by demand, eviction, overflow counters, the stats of 3.8, debug views (part level, bucket, fade band, prototype id, thinning) | nothing | software adapter: eviction falls back to classic then impostor, never empty; the user's run on the 10 km level (42 types): resident MB under budget, no load stall (`.agents/LEVEL_LOADING.md`); **performance gate (a) and (b) of 1.3** at floor and canopy, interleaved A/B, alternate and average |
| **M8** Species generator and the five species | the generator plugin (section 6), spruce, pine, oak, birch and heather (3 variants each), cooked to Clade; the same-map level's types switched from stand-ins | the stand-in rules in `bench\tools\ref_layout` output (bench data, not repository); the stand-in note in `FOLIAGE_STORED_PLAN.md` "Stand-in species" | generator unit tests (determinism, parameter ranges, manifold skeleton, leaf area); species metrics of 6.3 within tolerance; same-map A/B: aerial, ridge and far improve, no station worse |
| **M9** Mesh objects and the VG skeleton | a `StaticMeshComponent` with a cooked Clade draws through the object batch's near path (the object batch offers its plant instances as a `CladeSource`); `virtual_geometry` on a volume or object uses VG for the skeleton only | `smart_parts` (volume setting and plan text), the VG run's leaf handling for Clade assets; the memory note "VG breaks on trees" is answered for Clade assets (the user decides to close it) | render_acceptance: a mesh object with a Clade draws, disabled restores classic; VG skeleton harness IoU >= 0.989 (the VG finding) |
| **M10** Forest gate | defaults review against measurements; `switch_pixels` default change only if gate (b) holds | the old classic near path's per-section-only branch if Clade covers every case it covered (else it stays as the fallback, which it is) | the whole forest at 2560x1440 on the 4090 <= 8.3 ms at every station (the user's run); image difference at the six stations no worse than v7 of the fourth pass, better where the species changed |

#### M9 as built: mesh objects (Plugin_Meshes#60; type-checked and shader tests only, not run)

- **Setting** `clade.mesh_objects` (default off: a mesh object draws its mesh). Needs `clade.enabled`.
- **Which objects:** a `StaticMeshComponent` whose mesh has an authored `.plantsrc` beside it, or a derived one
  already stored. Nothing is derived for a mesh object.
- **Path, not the object batch.** The M9 row above planned the object batch's near path. Built instead:
  `meshes_component::plant_objects_host` wants each such mesh as a composed plant (`OwnedGeometryWant`) and names
  the objects, by static-mesh instance row, once the plant is resident and the run can draw
  (`MeshPlantRun::ready`). The VG instance derivation's `cs_plants` takes them out of the classic, whole-mesh VG
  and impostor draws and lists them (`MESH_PLANT_LIST`). `VgPlantInstancesPass` expands the list per view (proxy
  when small, else one composed instance a placement in view).
- **A run of its own** (`helio_mesh_api::VG_PLANTS`), not an append to the direct run: the direct run has one
  publisher of instances, object rows and parts (stored foliage), and appending would need that writer's buffers
  shared or its object rows copied every frame. The run is in the graph only while the setting is on.
- **Shadows** still come from the classic mesh (the suppression is main view only).
- **Proxy rule** moved from the foliage plugin to `helio_mesh_api::CLADE_FORM_SNIPPET`, which both include.
- **Not built:** portals, a cluster budget for the run (stored foliage has one), the VG-skeleton half of M9.
- **Not verified:** the M9 gates (render_acceptance, VG skeleton harness IoU) and any frame on a GPU.

## 5. Risks

1. **The thickness split may still tear bark** on scanned assets whose twig and leaf share one surface. Fallback:
   fused twigs stay whole as twig prototypes with L0 geometry only. The cost goes up, not the look; measured at
   M1 on hazel.
2. **The triangle count of geometry-only levels** (cards removed, "As built", M1). A beech keeps 168 k leaf
   pieces; their coarsest geometry is still a few triangles each. Levers, all real geometry: thinning by rank
   with enlargement for sub-pixel pieces, cluster then piece occlusion culling, bark vertex clustering; measured
   in "As built", M1.
3. **Fade bands double parts.** +25% instances at the default band. If M3 measures the doubled cost over budget,
   the band narrows (setting) rather than popping.
4. **The composed fetch is a change to a shared drawer.** Every material template compiles a second form when
   drawn by a Clade source. Risk of pipeline-compile spikes when a species first appears. Mitigation: compile
   through `helio_core::compile::Compiling` off the frame, as every pipeline is; the type draws classic or
   impostor until ready.
5. **The meshes-to-foliage wind edge** may fail the layer gate. Fallback named in 3.6: a kind-neutral wind
   frame-input in Helio's frame api.
6. **Residency churn** at 42 types with a moving camera. Mitigation: demand by frames listed, LRU, and a fallback
   that always draws. Evictions are counted; measured at M7.
7. **The screen-bound arithmetic (1.3) is an estimate.** Leaf fragments may dominate more than the 4x depth
   complexity assumes, in dense undergrowth seen from the floor. If gate (b) fails, the levers in order are
   `pixel_error` (setting), outline conversion coverage (cook), part occlusion (setting). Not more thinning: it
   changes the look.
8. **Generated species will not match the reference library's scans.** Gate M8 compares against the reference
   pictures, not against assets we do not have. The generator is judged by its metrics (6.3) and by the A/B
   improving over stand-ins. Imported library species replace generated ones through the same cook whenever they
   are obtained.
9. **Alternative not taken: a voxel or volumetric aggregate tier** between parts and impostor. Taken only if M7
   shows a range where neither L3 parts nor impostors meet 1.2. It would need its own plan: memory per species,
   a march or brick raster, one-owner questions against the impostor.
10. **The near-field stand-ins in the bench level** make same-map gates noisy until M8. Before M8 the gates use
    beech and hazel stations only (floor and canopy hold mostly those: about 68% of trees overall).
11. **Two agents editing meshes, foliage and lights.** The concurrent impostor, near and lighting work changes the
    files Clade touches (`stored_near.*`, `gbuffer.wgsl`, `stored_shadow.wgsl`, `representation.wgsl`).
    Each phase starts by re-reading them, and this doc's paths are checked again at M0.

## 6. Authored species: generator, importer, and the five missing species

### 6.1 Two routes into one cook

- **Import (preferred when a source exists).** Scanned or library plants go through the existing import
  (`asset_import_source`, link mode), with the M0 fix to keep USD instancers when present. The import writes
  `.mesh` plus materials; the Clade cook does the rest. When the reference library's spruce, pine, oak, birch
  and heather are obtained (the user's action, recorded in `FOLIAGE_STORED_PLAN.md` "What is needed from the
  user"), they replace the generated ones by retyping the stored file (`retype.rs`).
- **Generate.** A procedural species generator writes the same `.mesh` plus materials, and a `.plantsrc` beside it
  that gives the cook the exact branch hierarchy and instance list (no fitting, tolerance 0).

### 6.2 The generator (new editor-only plugin)

- **Plugin and crates.**
  - Plugin `pulsar.plant_species`, its own repository (`Plugin_PlantSpecies`) at
    `plugins/vendor/plant_species/`, with `editor_only = true` in its `pulsar-plugin.toml`.
  - `plant_species_gen`: pure Rust, CPU, deterministic, no GPU.
  - `plant_species_editor`: a command "Generate plant species", and a panel listing species presets with their
    parameters as reflected properties.
  - Root crate `plant_species_plugin`.
- **Output** (decided with Plugin_PlantSpecies#5 and #14): two files under one name in the project, and no other route.
  - `<species>_<variant>.plantsrc`, the instanced source: the cook's input and what the Clade editor opens.
  - `<species>_<variant>.mesh`, the whole plant written out with one material slot a source material (plain
    colours; the textured materials below are assigned to its empty slots), by the meshes' own asset write. It is what a level places; saving again keeps the names, so placed
    plants update and keep the materials assigned on them. Over 20 million triangles is refused (about 1.8 GB).
  - `<name>_textures/`: the generated maps as PNG (Plugin_PlantSpecies#4). The materials are made from them by the
    materials plugin's import companion, called with a neutral surface description, so the two plugins stay
    apart. The `.plantsrc` names no albedo and keeps the calibrated colour as `base_color` (the cook reads no
    texture), which is each colour map's mean.
  - As built, not used by the engine yet: the leaf's underside maps (a material has one set for both sides) and
    the transmission map (a material's `transmission` is one number, the species'). The bark tiles, so nothing
    changes with height (pine's upper flakes, birch's dark base). The colours are from published values, not yet
    calibrated against the reference stations.
  - No glTF and no `.plantgraph`. Reason: the `.plantsrc` already holds the branch hierarchy and
    instance list a sidecar would, the `.mesh` needs no import step, and one source format cannot drift from a
    second one. A glTF export for other tools can be added later as an export of the `.plantsrc`.
- **Skeleton growth, two models chosen per species:**
  - **Space colonization** (Runions et al. 2007) for broadleaves. An attractor cloud fills a crown envelope
    (parametric: ellipsoid, cone, umbrella, with noise). Branches grow toward attractors, with gravitropism and
    phototropism weights; radii follow the pipe model (`r^2.5` summed at forks).
  - **Parametric whorled growth** (Weber and Penn 1995 style) for conifers. A monopodial stem with annual whorls,
    branch angle per order, droop curve and upturned tips.
- **Bark:** cylinder sweeps with radius noise. UV is continuous along the stem; texel density matches the bark
  material (existing scanned bark materials where a similar species exists, else a generated tileable bark
  material).
- **Twig and leaf prototypes:** generated per species (6.4), 4 to 12 twig prototypes x 3 lengths. Leaves are
  geometric outlines (no alpha) from a parametric contour, so L0 needs no cut-out (3.2 step 4 is a no-op for
  generated species).
- **Leaf textures:**
  - Generated: albedo with a venation pattern (the leaf-venation model's open form), normal from veins,
    transmission and roughness. Colours are calibrated per species against the reference stations' albedo debug
    view (debug-3), the third parity pass's method.
  - Scanned leaf textures of a similar species are allowed as inputs (hazel, beech, alder, aspen are on disk).
- **Variants:** 3 seeds per species (A, B, C), matching the reference's `_01_A` naming only in role, not in shape.
- **Determinism:** the same parameters and seed give byte-identical output (tested).

### 6.3 Species acceptance metrics (measured by the generator's own tests, CPU)

- **Shape:** height, crown base height, crown radius and crown shape index (width at 25/50/75% of the crown
  height over the maximum) within 10% of the preset's target.
- **Leaves:** leaf area index (one-sided leaf area over crown ground projection) within 15% of the preset.
- **Colour:** mean leaf albedo within 0.01 of the calibrated target (linear).
- **Skeleton:** triangle count after cook within the per-asset budget (`max_asset_mb`); skeleton manifold where
  generated (no open edges except at the base).

### 6.4 The five missing species (presets)

Targets are the reference variant's height ("Reference layout A/B" 1). Botany is generic knowledge of each
species, stated as parameters.

| Preset | Height | Growth | Crown | Leaves / needles as prototypes | Bark | Notes |
|---|---|---|---|---|---|---|
| Norway spruce (`picea_abies`) | 28.8 m | whorled, monopodial; whorl every 0.45 to 0.6 m; 4 to 6 branches a whorl; first-order angle 85 deg with droop and upturned tips; second-order "comb" branchlets hanging | narrow cone, base at 0.08 H | needle shoots: needles 15 to 25 mm, four-sided, spiral, 8 shoot prototypes x 3 lengths; L0 needle geometry (crossed ribbons, 4 tris), coarser levels simplified geometry and thinning | red-brown, thin scaly plates | 25,141 plants in the level: few, tall, the largest single assets |
| Scots / Baltic pine (`pinus_sylvestris`) | 14.6 m | whorled when young, irregular above; self-pruned trunk to 0.55 to 0.65 H | flat, irregular umbrella | needle pairs 40 to 70 mm, blue-green, tufts at branch tips (brush shoots), 6 tuft prototypes | lower trunk thick grey-brown plates, upper trunk and branches thin orange-red flakes (material split by height) | 690,204 plants: the most stand-in pixels |
| English (pedunculate) oak (`quercus_robur`) | 17.8 m | space colonization; strong sinuous first-order branches at wide angles | broad, irregular dome, base at 0.3 H | leaves 7 to 14 cm, 4 to 5 pairs of rounded lobes, very short petiole, clustered at shoot tips; 10 twig prototypes | deeply fissured grey | 134,769 plants |
| Silver birch (`betula_pendula`) | 15.6 m | space colonization with high apical dominance; ascending main branches; pendulous fine twigs (strong gravitropism at order 3+) | narrow ovoid, base at 0.35 H | leaves 3 to 7 cm, triangular-rhombic, double-serrate, long petiole (strong flutter weight); 10 twig prototypes, long hanging twigs | white with dark lenticels; dark rhomboid fissures at the base (material blend by height) | 447,893 plants |
| Heather (`calluna_vulgaris`) | 0.61 m | dwarf shrub: 8 to 20 woody stems from the base, dense branching to order 4 | rounded mound | scale leaves 2 to 3 mm in four rows as shoot prototypes (no single-leaf parts: a shoot is the unit); flower racemes 5 to 15 cm, pink-purple, as a second prototype family | thin dark woody stems | 27,099 plants, dropped today; small, so it hands to its impostor early (switch by pixel width) |

## 7. Deleted (as the phases land)

- `plugins/vendor/meshes/vg/build/src/parts.rs` and `vg/format/src/parts.rs`: moved into
  `helio-clade-build` / `helio-clade-format` (M1), with:
  - the `VGPT` magic and blob;
  - `PartsAsset::plan` (M3: rules in the shader with a CPU twin for tests);
  - `PartsTuning` (its values become the `clade` settings).
- The `smart_parts` volume setting and the "Smart parts instancing" decision text in `FOLIAGE_STORED_PLAN.md` and
  `FOLIAGE_VOLUME_PLAN.md` (M9). They are replaced by this plan and a one-line pointer.
- Near plants' shadow casting through impostor proxies while `shadow_source = geometry` (M4).
- The stand-in species in the bench level's data (M8; bench files, not repository).
- Nothing in the classic near path is deleted while it is the fallback for types without a cooked Clade.

## 8. Unverified (explicitly)

- **No baseline yet:** any GPU time of the Clade path; there is none (nothing built). The per-1,000-plant and
  whole-frame numbers in 1.3 are targets with arithmetic, not measurements.
- **The 1440p estimate:** the 7.5 to 8.0 ms estimate for the forest at 2560x1440 is the fourth parity pass's
  straight-line estimate, never measured.
- **Import:**
  - whether `solid_usd` keeps instancing;
  - why our beech is 2.0 M triangles against the reference's 27.4 M expanded;
  - whether beech_B's 14% excess height is stray geometry.
- **Cook outcomes on real assets:** that the thickness split separates hazel's fused twigs without tearing bark
  (billboard clouds were measured and removed: "As built", M1).
- **The cut-out-to-outline conversion's triangle cost** on the library's leaf cards (cards with many small
  leaves may exceed the 4x ratio and stay alpha-tested).
- **Screen-bound triangle count** (about 3.3 to 6.6 M) and depth complexity 4 for crowns.
- **Wind:** ALU cost, and whether plant-tier sway on impostors is enough to hide the hand-over with wind on.
- **Lighting:** the crown-normal blend's best value, and the size of the near/impostor brightness step in our
  renderer (the 11.6 levels is the web reference's number).
- **Layer gate:** whether it accepts the meshes-to-foliage api edge for wind.
- **Pipelines:** the pipeline count added by the composed fetch, and its compile time.
- **Generated species:** that they lower the same-map difference at aerial, ridge and far (expected from the
  parity passes' attribution of the remaining gap to stand-ins, not measured).
- **Residency:** behaviour of the 10 km level's 42 types under `residency_budget_mb` 512.
- **Measurement conditions:** every reference-renderer number quoted here was measured by the references on their
  hardware (5080 at 1080p for the web one), not by us.

## 9. Reading list for the builder (read whole files, in this order)

1. `crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`; Helio `docs/architecture/layered-rewrite.md`
   and `plugin-migration.md`; `architecture/layers.toml`, `architecture/kind-names.txt`.
2. `.agents/FOLIAGE_STORED_PLAN.md`:
   - "Classic near drawer", "Line-for-line: near geometry", "Near geometry, as built";
   - "Divergences" (near agent table), "Reference layout A/B", "Parity scoreboard" through "Fourth parity pass".

   Then `.agents/FOLIAGE_VOLUME_PLAN.md` (sections 2, 5, 8), `.agents/VG_SHAPE_FIDELITY.md` (all),
   `.agents/MESH_IMPOSTOR_PLAN.md` (sections 2, 3a, "Earlier switch with a dissolve band", "Stored plants: why they
   looked fuzzy"), `.agents/ASSET_PREPARATION.md`, `.agents/DISK_USAGE.md`, `.agents/MEMORY.md`, `.agents/VRAM.md`,
   `.agents/LOD.md`, `.agents/RENDER_REGRESSION.md`, `.agents/PLUGIN_SYSTEM.md` (project plugins, contracts),
   `.agents/SETTINGS.md` ("Stored foliage near geometry").
3. **Near path (foliage):**
   - `plugins/vendor/foliage/feature/place/src/stored_near.rs`, `shaders/stored_near.wgsl`,
     `tests/stored_near_gpu.rs`;
   - `shaders/stored_cull.wgsl`, `src/stored_pass.rs`;
   - `src/settings.rs` (the `foliage` group: `near_geometry`, `near_max_plants`, `near_leaf_alpha`);
   - `plugins/vendor/foliage/api/src/stored.rs`, `api/src/shaders/stored_instance.wgsl`;
   - `component/src/stored_host.rs`, `component/src/stored.rs`, `pulsar-plugin.toml`.
4. **Owned geometry and the drawer (meshes):**
   - `plugins/vendor/meshes/api/src/owned_geometry.rs`, `api/src/shaders/owned_geometry.wgsl`,
     `api/src/shaders/representation.wgsl` (dissolve), `api/src/impostor_wants.rs`;
   - `component/src/owned_geometry_host.rs`, `component/src/impostor_owned.rs`;
   - the classic G-buffer drawer (`feature/gbuffer`, its `gbuffer.wgsl` lines 163-315 and 394-428 per the
     line-for-line table) and `ClassicSources` / `ClassicInstanceSource` in `helio_mesh_api`;
   - the shadow drawer and `ShadowCasterSource`;
   - `foliage/feature/place/src/stored_shadow.rs`, `shaders/stored_shadow.wgsl`.
5. **Parts (to move):**
   - `plugins/vendor/meshes/vg/build/src/parts.rs`, `vg/format/src/parts.rs`;
   - `vg/build/tests/shape_fidelity.rs` (the harness to extend);
   - `vg/build/src/simplify.rs`, `deviation.rs`.
6. **Preparation and stores:**
   - `crates/core/asset_preparation/src/lib.rs`, `queue.rs`;
   - the meshes' `impostor_prepare` and `virtual_geometry_host::jobs`;
   - `meshes_component::impostor_store` (the beside-the-asset plus capped-cache pattern);
   - `crates/core/engine_fs/src/disk_budget/locations.rs`, `crates/core/engine_fs/tests/disk_budget_gate.rs`.
7. **Wind:** `plugins/vendor/foliage/component/src/wind.rs`, `feature/place/src/wind.rs`, and how water reads it
   (`plugins/vendor/water/component/src/component.rs`).
8. **Import:** `plugins/vendor/meshes/asset-compat/src/lib.rs` (`solid_usd::UsdLoader`), the import settings
   (`meshes/component/src/import/settings.rs`).
9. **Bench (outside the repository, read only):** `<bench folder>\bench\tools\ref_layout\`
   (`ref_layout.rs`, `retype.rs`, `grass_patch.js`), `bench\tools\imgdiff.ps1`,
   `bench\cameras\forest_ref_layout.json`, `bench\project\scene\forest_ref_layout.level`.

## 10. Sources (titles and links only; techniques described above in our own words)

- Décoret, Durand, Sillion, Dorsey, "Billboard Clouds for Extreme Model Simplification", SIGGRAPH 2003:
  https://graphics.cs.yale.edu/publications/billboard-clouds-extreme-model-simplification
- Decaudin, Neyret, "Rendering Forest Scenes in Real-Time", EGSR 2004: https://hal.archives-ouvertes.fr/inria-00537458
- Runions, Lane, Prusinkiewicz, "Modeling Trees with a Space Colonization Algorithm", NPH 2007:
  https://www.algorithmicbotany.org/papers/colonization.egwnp2007.html
- Weber, Penn, "Creation and Rendering of Realistic Trees", SIGGRAPH 1995 (title only).
- Habel, Kusternig, Wimmer, "Physically Based Real-Time Translucency for Leaves", EGSR 2007:
  https://www.cg.tuwien.ac.at/research/publications/2007/Habel_2007_RTT/
- Habel, "Real-time Rendering and Animation of Vegetation", PhD thesis 2009:
  https://www.cg.tuwien.ac.at/research/publications/2009/Habel_2009_PhD/
- Wyman, McGuire, "Hashed Alpha Testing", I3D 2017 (title only).
- Haar, Aaltonen, "GPU-Driven Rendering Pipelines", SIGGRAPH 2015 Advances in Real-Time Rendering:
  https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf
- Zioma, "GPU-Generated Procedural Wind Animations for Trees", GPU Gems 3, chapter 6:
  https://developer.nvidia.com/gpugems/gpugems3/part-i-geometry/chapter-6-gpu-generated-procedural-wind-animations-trees
- "Octahedral Impostors": https://shaderbits.com/blog/octahedral-impostors
- meshoptimizer (simplification, meshlets): https://github.com/zeux/meshoptimizer
- "Real-Time Path Tracing of Massive Dynamic Foliage", DOI 10.1145/3820021 (venue not confirmed)
- Foliage animation with deformable tetrahedral cages, industry news summary:
  https://www.jonpeddie.com/news/amd-nvidia-rework-foliage-rendering/
- The two references this project already compares against (native and web forest renderers), as recorded in
  `FOLIAGE_STORED_PLAN.md`.

## As built

Filled in phase by phase. Every number is measured unless it says otherwise. Bench data (outside the repository):
`<bench folder>\bench\results\clade_m0\` (one folder per measurement, named below) and
the bench tool `bench\tools\clade\usd_inst_src` (with `usd_inst_Cargo.toml`).

### M0 (2026-12-10): baseline and ground truth

#### M0.1 The editor and the near-geometry baseline (measured)

- The editor named in the brief (pid 71648) was not running. The one serving the MCP endpoint was pid 66636
  (`D:\cargo-target\pulsar-1\release\pulsar_engine.exe`, started 08:34), with the bench project and
  `forest_ref_layout.level` open (plus `default.level`), continuous rendering on. It was driven only through the MCP
  (`level_editor_set_camera`, `level_editor_set_session_setting`, `show_performance`); nothing was saved, no
  material touched. `impostors.switch_pixels` was put back to the bench's 640 at the end.
- Method: the floor and canopy stations of `bench\cameras\forest_ref_layout.json`, `switch_pixels` 640 (the bench
  value; the plugin default is 512) and 200 (the references' distances), interleaved 640 / 200 / 640 / 200, 12 s
  settle, two 5 s windows of `show_performance` each (pass sums, the viewport as the editor had it). Bench
  `impostors.dissolve_band` 0.25, `foliage.near_leaf_alpha` test. Folder `baseline\` (`baseline.csv`, the full
  `show_performance` text per station and switch).

| Station | `switch_pixels` | GPU frame (`__graph_graphics`) ms | `GBufferClassicSources` ms | near plants (`foliage.stored.near`) | `ImpostorGBuffer` ms |
|---|---|---|---|---|---|
| floor | 640 | 4.53 to 4.63 | 0.35 | 14 | 1.32 to 1.38 |
| floor | 200 | 11.55 to 11.76 | 7.61 to 7.62 | 138 | 1.04 to 1.05 |
| canopy | 640 | 4.95 to 5.03 | 0.00 to 0.01 | 0 | 2.21 to 2.31 |
| canopy | 200 | 8.81 to 9.09 | 3.95 to 4.17 | 22 | 2.20 to 2.24 |

- So moving the hand-over to the references' distances costs **+7.1 ms at the floor and +4.0 ms at the canopy**
  today (the fourth pass's +7 ms, reproduced). Per near plant: 7.6 ms / 138 = **55 us at the floor** (mostly hazel),
  4.0 ms / 22 = **180 us at the canopy** (beech). The plan's target (section 1.3) is 0.25 ms per 1,000 plants,
  0.25 us a plant: 200 to 700 times below today's near path. Gate (b) (+1.0 ms at 200) needs the near field at
  floor and canopy to fall from 7.6 and 4.0 ms to under about 1.3 and 1.0 ms.
- Repeat noise: the two samples of a state differ by at most 0.2 ms (GPU frame) and 0.2 ms (classic sources); the two
  interleaved repetitions agree within 0.1 ms.

#### M0.2 Import audit: what our beech and hazel are (measured)

- **The engine's USD importer cannot read these assets.** `solid_usd` (Solid3D rev `a972e85`, the loader
  `helio-asset-compat` registers) fails on every Clade file tried (beech_B, hazel_B: "USDC lz4 decompress: data
  is not a valid LZ4 block"). Its `lz4_decompress` handles a single-chunk TfFastCompression block (it skips the
  chunk-count byte by trial) but not the chunked form (a count byte above 0, then size-prefixed LZ4 chunks) these
  files use. And even where it reads a file it composes nothing: `convert.rs` `visit_prim` handles only `Mesh`,
  `Camera`, `*Light` prims; `references`, `payload`, `instanceable` and `PointInstancer` (`protoIndices`,
  `positions`, `orientations`, `scales`, `prototypes`) are not read at all (no token for them in the crate). So a
  Clade USD imported through the engine would lose every instanced part.
- **Our bench trees never came through the engine's importer.** They were made by a bench tool,
  `fab-forest\tools6\usdprobe_src` (`trees.rs`, `stage.rs`, `tree.rs`, `tex.rs`): it composes the USD correctly
  (references, payloads, point instancers, xform ops, prototypes resolved in the stage they were authored in), then
  **reduces** it to a per-variant triangle target (beech A..D 2.2 / 2.0 / 1.1 / 1.1 M, hazel 0.9 / 0.6 / 0.35 /
  0.07 M) with meshoptimizer (leaves simplified one by one, at least 5 triangles, sloppy where topology resists),
  **thins** the instanced parts to the budget (`keep` fraction, survivors grown by `1/sqrt(keep)` up to 1.9x),
  flattens everything into one glTF of two materials, and paints **substitute textures** ("the real ones are not
  downloadable": `tex.rs` paints a midrib, veins and mottling on each leaf island of the uv layout, bark from a
  photo with a tint). The glTFs were then imported (`assets/fab/trees/<name>/<name>.gltf` -> `.mesh`).
- **The sources are authored as instances** (bench tool `usd_inst`, the same composition; `usd_instancing.txt`):

| Variant | Prototypes | Placements | Triangles expanded (bark / leaf) | Triangles stored once | Our `.mesh` (bark / leaf) |
|---|---|---|---|---|---|
| beech A | 32 | 147,935 | 11.93 M / 34.22 M = 46.1 M | 262,956 | 449,554 / 1,754,044 |
| beech B (the level's) | 32 | 168,489 | 13.47 M / 38.99 M = 52.5 M | 177,294 | 342,080 / 1,653,692 |
| beech C | 28 | 10,776 | 0.95 M / 2.82 M = 3.8 M | 47,174 | 176,735 / 920,527 |
| beech D | 50 | 10,243 | 0.85 M / 2.72 M = 3.6 M | 105,490 | 198,805 / 897,172 |
| hazel A | 10 | 1,262 | 2.33 M / 11.17 M = 13.5 M | 358,221 | 279,508 / 611,297 |
| hazel B (the level's) | 9 | 345 | 0.82 M / 2.82 M = 3.6 M | 320,912 | 189,967 / 406,697 |
| hazel C | 6 | 83 | 0.18 M / 0.65 M = 0.82 M | 128,913 | 98,599 / 266,915 |
| hazel D | 13 | 39 | 28 k / 36 k = 64 k | 38,094 | 16,181 / 35,137 |
| aspen A..D | 26 to 28 | 4,353 to 23,060 | 2.1 to 10.8 M | 107 k to 158 k | 0.78 to 1.45 M |
| alder A..D | 4 | 325 to 2,964 | 82 to 756 M | 803 k to 906 k | 0.93 to 1.89 M |

  - Beech B's structure: 31 instanced prototypes. 28 are **single leaves or small leaf sprays** (90 to 454
    triangles, all leaf material), placed 234 to 40,733 times each (168k placements in all); 3 are bark branch
    prototypes (11k to 28k triangles, placed 234 to 255 times); one trunk (115k triangles, once).
  - Hazel B: 8 instanced prototypes are **whole twigs with their leaves** (bark and leaf in one prototype, 6k to
    21k leaf triangles each, placed 9 to 90 times), one trunk.
  - Alder's 756 M is not believable as drawn geometry (three prototypes, a few thousand placements of large
    branch prototypes, probably including the asset's own LOD or proxy prims that the composition does not filter:
    it skips `purpose = guide` only). Not investigated further; alder is not in the level.
- **Answers to section 8's open import questions:**
  - Instancing is not kept by our import: the engine's importer cannot even read the files, and the bench
    conversion keeps instancing while composing, then flattens, reduces and thins.
  - Why 2.0 M against the reference's 27.4 M: ours is a reduced conversion (2.0 M target), not a flattening.
    The full composition is 52.5 M for beech B (46.1 M for A), not 27.4 M; what the reference's 27.4 M counts (a
    different variant, its own LOD choice, or a filtered prototype set) is not known.
  - Beech B's extra height (23.7 m against the reference's 20.8 m) is not stray geometry from the conversion: the
    composed source itself measures 23.68 m (bounds `[-5.96, 0, -6.14]..[5.93, 23.68, 5.78]`).
- **Consequences for the design** (taken up in "Design revisions after M0" below): the Clade sources are
  already Clade in structure (a few dozen prototypes, 10^4 to 10^5 placements, about 1/300 of the triangles
  stored); "the full-geometry plant" of section 1.2 is the composed source, not our `.mesh`; and the import must
  compose USD instancing before any Clade of a real asset can be cooked.

#### M0.3 The fidelity harness (built)

- Crate `helio-clade-build` (`plugins/vendor/meshes/plant/build`, workspace member), the home of the M1 cook.
  Today it holds:
  - `fidelity`: a `Plant` (prototypes plus placements, so a 52 M-triangle source is drawn without expanding it in
    memory; a flat mesh is one placement), a CPU rasteriser (depth test, perspective-correct uv, bilinear albedo
    with wrapping, alpha test, two-sided Lambert from the bench's sun direction plus 0.3 ambient, `ss` x `ss`
    samples a pixel), `render_resolved` (R2-jittered frames averaged, the picture after the temporal pass),
    `compare` (soft coverage IoU, area ratio, mean absolute colour difference over the three channels of the pixels
    either picture covers, 99th percentile of the largest channel difference), `reduce` and `compare_scales`
    (the same at 2x2 and 4x4 box filters), `Thresholds::PLAN` (section 1.2's numbers), `plan_views` (the 48
    cameras), `Resolve::PLAN` (768 high, 2x2 samples, 16 frames, 45 degrees), `measure`. Materials: albedo,
    tint, fixed or hashed alpha, an optional normal map in the prototype's space, wrapping or clamped textures.
  - `levels`: prototype levels (meshoptimizer, absolute error, each material simplified on its own, halving until
    nothing shrinks), each with the `grow` that restores L0's area and the error that growth adds, the
    projected-error level choice per placement (`choose`, the CPU twin of section 3.4's rule) and `apply`.
  - `cards`: a first card level (billboard cloud), see "M1 pre-work" below.
  - Unit tests (12): identical plants compare equal; two placements of a prototype equal the same triangles written
    flat; the alpha test removes a cut-out half; a shifted plant fails the gate; the camera frames a sphere at its
    share; the plan's 48 views; resolved frames tolerate a sub-pixel move better than one frame; box filtering;
    levels shrink with growing error; `grow` restores a disc's area; far placements take coarser levels; two
    leaf layers bake to two cards that draw what the leaves draw.
  - `tests/plant_fidelity.rs` (ignored; reads plants outside the repository through `CLADE_PLANTS`, as
    `shape_fidelity.rs` reads `VGFIX_*`): `m0_measure` (per camera: the floor, today's near `.mesh`, geometry
    levels at 0.5 / 1 / 2 px with and without `grow`, all against one render of the full plant) and
    `cards_study`.
- **Ground truth input:** `bench\tools\clade\usd_inst_src` (the bench conversion's composition, without its
  reduction) writes `results\clade_m0\src\<variant>.mpsrc` (prototypes and placements). Textures: the bench's
  substitute textures for both sides (the uv layouts agree: both come from the same composition).
- **Hand-over in the harness:** `impostors.switch_pixels` 200 at the bench's 720-pixel internal frame, so the plant's
  bounding diameter is 200/720 of the image height at 100%, x2 at 50% and x4 at 25% of the distance; image 768
  high, 2x2 samples, field of view 45 degrees.
- Deterministic (rayon over views, each view serial): two runs print identical numbers.

#### M0.4 Today's near geometry against the composed source, and the measure's floor (measured)

Folder `m0_measure\` (`run.log`, and sheets representation | full | difference x4 at yaw 0, pitch 0 per
distance). 16 resolved frames, 48 cameras per plant; the mean over a distance's 16 cameras. "x1" is the picture as
drawn, "x2" its 2x2 box filter. "plan" counts cameras passing section 1.2's thresholds; "floor" counts cameras no
worse than the floor (below) on IoU, colour mean and p99, with area within 1.5%.

**The floor.** The full plant against itself from an eye moved by a quarter of a pixel (sideways and up), a change no
viewer sees (the temporal pass's jitter moves the view by more each frame):

| Plant, distance | IoU x1 | colour mean x1 | p99 x1 | IoU x2 | colour x2 | p99 x2 |
|---|---|---|---|---|---|---|
| hazel 100% | 0.930 | 4.36 | 26.7 | 0.951 | 2.67 | 15.6 |
| hazel 50% | 0.949 | 3.79 | 26.8 | 0.961 | 2.52 | 16.0 |
| hazel 25% | 0.966 | 3.13 | 26.5 | 0.972 | 2.17 | 16.3 |
| beech 100% | 0.911 | 4.93 | 22.8 | 0.944 | 2.68 | 12.5 |
| beech 50% | 0.917 | 4.92 | 23.2 | 0.949 | 2.67 | 12.8 |
| beech 25% | 0.923 | 5.00 | 24.7 | 0.949 | 2.87 | 14.0 |

Without the 16-frame resolve (one frame, 2x2 samples; folders `floor\`, `fidelity_near_vs_source\`,
`levels_study\`) the floor is worse still (beech 100%: IoU 0.795, colour 15.9): a one-pixel comparison of foliage measures aliasing. **Section 1.2's thresholds fail the plant against
itself** (IoU 0.985 against a floor of 0.91 to 0.97; colour 2.0 against 3.1 to 5.0; p99 24 against 23 to 27): as
written they cannot tell a perfect representation from a different one. See "Design revisions after M0", item 1.

**Today's near geometry** (the bench `.mesh`, drawn whole) against the composed source:

| Plant | Distance | IoU x1 | colour x1 | p99 x1 | area | plan | within floor | triangles (share of full) |
|---|---|---|---|---|---|---|---|---|
| hazel_B | 100% | 0.892 | 6.49 | 62.2 | 1.023 | 0/16 | 0/16 | 596,664 (16.4%) |
| hazel_B | 50% | 0.871 | 8.98 | 85.7 | 1.023 | 0/16 | 0/16 | 596,664 |
| hazel_B | 25% | 0.855 | 11.55 | 101.5 | 1.024 | 0/16 | 0/16 | 596,664 |
| beech_B | 100% | 0.927 | 4.39 | 22.5 | 0.957 | 0/16 | 0/16 | 1,995,772 (3.8%) |
| beech_B | 50% | 0.906 | 5.92 | 36.5 | 0.957 | 0/16 | 0/16 | 1,995,772 |
| beech_B | 25% | 0.882 | 8.29 | 55.6 | 0.957 | 0/16 | 0/16 | 1,995,772 |

- **Today's near path is not the full-geometry plant and is distinguishable from it at every distance**: the
  thinned beech lacks 4.3% of its covered area (lighter crown), the reduced hazel has 2.3% too much (grown
  survivors) and its leaves moved; closer is worse (its error is in metres, not pixels). At the hand-over the beech
  is near the floor on IoU and colour but fails on area. Every Clade comparison is therefore made against the
  composed source, never against today's near drawer.

**Geometry levels of the authored prototypes** (`levels`: each prototype simplified by halves, the level chosen per
placement by projected error `pe` pixels; "+grow" draws each level enlarged to its L0 area):

| Plant | Distance | Variant | IoU x1 | colour x1 | p99 x1 | area | plan | within floor | triangles (share) |
|---|---|---|---|---|---|---|---|---|---|
| hazel_B | 100% | pe 0.5 | 0.978 | 2.09 | 13.5 | 0.987 | 0/16 | 14/16 | 176 k (4.8%) |
| hazel_B | 100% | +grow pe 0.5 | 0.971 | 2.41 | 16.3 | 1.009 | 0/16 | **16/16** | 253 k (7.0%) |
| hazel_B | 100% | pe 1 | 0.952 | 3.17 | 22.9 | 0.958 | 0/16 | 0/16 | 150 k (4.1%) |
| hazel_B | 50% | pe 0.5 | 0.988 | 1.70 | 14.4 | 0.997 | 13/16 | 16/16 | 455 k (12.5%) |
| hazel_B | 50% | +grow pe 0.5 | 0.987 | 1.61 | 13.7 | 1.004 | **16/16** | 16/16 | 555 k (15.2%) |
| hazel_B | 25% | pe 0.5 | 0.992 | 1.42 | 12.4 | 1.001 | **16/16** | 16/16 | 687 k (18.8%) |
| hazel_B | 25% | pe 1 | 0.988 | 2.00 | 19.7 | 0.997 | 7/16 | 16/16 | 476 k (13.1%) |
| beech_B | 100% | pe 0.5 or 1 | 0.708 | 8.63 | 35.1 | 0.709 | 0/16 | 0/16 | 3.71 M (7.1%) |
| beech_B | 100% | +grow pe 0.5 | 0.946 | 2.94 | 15.5 | 0.979 | 0/16 | 0/16 | 4.77 M (9.1%) |
| beech_B | 50% | +grow pe 0.5 | 0.970 | 2.14 | 10.6 | 1.001 | 0/16 | **16/16** | 5.34 M (10.2%) |
| beech_B | 25% | +grow pe 0.5 | 0.974 | 2.56 | 14.4 | 1.003 | 0/16 | **16/16** | 5.41 M (10.3%) |
| beech_B | 25% | +grow pe 1 | 0.963 | 2.89 | 17.8 | 1.002 | 0/16 | 16/16 | 5.35 M (10.2%) |

- Leaves simplified as geometry lose area (beech's single-leaf prototypes of 90 to 454 triangles: 71% of the area
  left at the hand-over); growing each level back to its L0 area restores it (`grow`, the smart-parts rule, now
  part of `levels`), and then beech at 50% and 25% and hazel at every distance are within the floor at
  `pe` 0.5.
- **The triangle count is the wall.** Geometry levels keep every authored placement, and beech has 168,489 of
  them: the coarsest levels still draw 3.7 M triangles a tree (22 a placement). The canopy station lists 22 near
  plants at `switch_pixels` 200 (M0.1): about 80 M triangles, ten times the plan's 8 M near-field bound. Hazel
  (345 placements) is fine: 0.18 to 0.69 M a plant. Below the hand-over, beech needs coarser units than its
  authored leaves (next item).
- **The authored hierarchy is the plan's twig cluster, already instanced** (`usd_inst` with `INST_LOG`): beech_B is a
  trunk plus 742 placements of 3 branch prototypes, each a branch (11 k to 28 k bark triangles) carrying its own
  point instancer of 183 to 301 leaves and sprays (52 k to 92 k triangles a branch); hazel_B is a trunk plus 344
  placements of 8 twig prototypes, each a twig with its leaves (1.5 k to 23 k triangles). So a beech is 743 parts,
  not 168 k, when the cluster level is kept: the cull's cost per plant is about 750 lanes, and a card level per
  cluster prototype (3 for beech, 8 for hazel) is what can bring the hand-over to a few thousand triangles a tree.
  The bench tool writes this cluster-preserving form with `CLUSTERS=1` (`src\<variant>_clusters.mpsrc`; the same
  52,455,966 and 3,644,515 triangles drawn).

#### M0.5 The render regression case (first attempt: blocked; built later, "M0.6")

- `tools/render_regress` runs an executable a plugin's examples build. No such executable draws stored foliage:
  `foliage-examples` has `foliage_demo` (procedural grass only), and the stored path (stored host, owned near
  geometry, impostor atlases prepared through `AssetPreparer`) exists only inside the engine's scene
  (`meshes_component`, `foliage_component`, `engine_backend`). The cases' plants would also have to live in a plugin
  repository, and the measured plants are 336 MB (`beech_B.mesh`) and 89 MB (its atlas) of bench data.
- Building a standalone stored-foliage host with a fixed-step capture is its own project; it was not started
  (the brief's 20-minute rule). **Revision:** until that host exists, the in-engine check of section 1.2 is the
  editor A/B through the MCP (the method of M0.1: interleaved session settings, fixed stations, `show_performance`
  sums and `viewport_screenshot` pictures ours | reference | diff with `imgdiff.ps1`), and the CPU harness is the
  fidelity gate. A `foliage` regression case is added when a stored-foliage example exists; the plants for it must
  be small generated ones (section 6), not bench assets.

#### M0.6 The render regression case (Plugin_Meshes#28: written, not yet built, run or blessed)

- **Case:** `clade_stored_stand` in `plugins/vendor/meshes/regression/cases.toml` (with Clade in the meshes plugin,
  not in foliage as the M0 row says). Executable: `plugins/installed/examples/clade_regress.rs`, the editor's renderer
  over one stored layer with `virtual_geometry` on. Render scale and temporal mode are the project defaults;
  `impostors.switch_size` 256, `dissolve_band` 0.25, a 512 x 512 frame.
- **Plant:** no asset is committed. `tests/common/clade_plant.rs` generates a small tree with `plant_species_gen`
  (the birch preset made 6 m tall and sparse, 3 twig prototypes, seed 28), saves it as the species panel does
  (`.plantsrc` and `.mesh`) and writes a `.foliage` of three of it: the subject and two that stay impostors.
  The run cooks it and bakes its atlas. No wind component, realtime off, no camera jitter, fixed step.
- **Cameras:** `far` (1.15 x the hand-over), `band` (inside the dissolve), `near` (25% of the hand-over), `under`
  (straight up into the crown). The run fails if the subject is not a Clade at the last three, or is one at `far`.
- **CPU test:** `plugins/installed/tests/clade_regress_fixture.rs`: the written files, the `.clade` and the composed
  plant are the same bytes twice.
- **What it does not cover:** hazel and beech (scanned; they cannot live in a plugin repository), textured and
  alpha-cut leaves (the generator's materials name no textures), wind, shadows cast on a ground, and fidelity
  against the full mesh (the case only says whether the picture changed; the CPU harness is the fidelity gate).

#### Gate M0

- Harness: built, deterministic (CPU; repeat runs print identical numbers, so its noise is 0; the measured
  quantity's own floor is the quarter-pixel move of M0.4). **Met.**
- Regression case: **written, not met yet** (M0.6): it has not been built or run, and has no references. Met
  once the fixture test passes, the case runs, and it is blessed (3 runs, noise recorded). Even then it uses a
  generated stand-in, not hazel and beech as the M0 row asks.
- Baseline numbers: **met** (M0.1, M0.4).
- Import finding: **met** (M0.2).

#### Design revisions after M0

1. **The visual gate (section 1.2) is measured against its floor, not against fixed numbers.** The fixed thresholds
   fail the plant against itself moved by a quarter pixel (M0.4), so they would reject every representation,
   including a perfect one, while today's near drawer and a good level differ in ways they cannot rank. Revised
   rule, per camera: the picture is resolved over 16 jittered frames (`Resolve::PLAN`), and a representation
   passes when its IoU, colour mean and p99 are no worse than the quarter-pixel floor's at that camera and its
   covered area is within 1.5% (the plan's area bound, kept: area is what the floor does not move). The plan's
   fixed numbers stay printed beside it (`plan` column) and are met where they can be (hazel at 50% and 25%). This
   is not a loosening to let something pass: under it today's near geometry still fails every camera, and the
   geometry levels without `grow` fail the hand-over.
2. **Ground truth is the composed source.** "Full geometry" in every gate means the asset as authored with its
   instancers expanded (`.mpsrc` from `usd_inst` for the bench; the engine's own composition once the import
   exists), never the bench's reduced `.mesh`.
3. **Authored instancing is the input, fitting is the fallback.** The Clade assets carry the decomposition
   section 3.1 meant to recover (cluster prototypes with nested leaf instancers). Cook stages 2 to 5 (extract,
   thickness split, cut-out outlines, clustering and Horn fit) apply only to flat meshes; for an instanced asset the
   cook takes the outermost instancer's prototypes as clusters and their placements as parts, and keeps the nested
   leaf level as the cluster's L0. Section 3.3's `PartInstance` count estimate (5 k a beech) becomes 743 measured;
   the part table of a 10 km forest's species is tiny.
4. **The import must compose USD before M1 can cook a real asset** (M0.2). Needed in Solid3D's `solid-usd` (the
   loader's owner, its own repository): the chunked TfFastCompression form (a chunk count byte, then
   size-prefixed LZ4 blocks), and composition of `references`/`payload` (resolving an asset path beside the file,
   the target's `defaultPrim`), `PointInstancer` (`prototypes`, `protoIndices`, `positions`, `orientations`,
   `scales`, prototypes resolved in the layer that authored the instancer) and `instanceable` prims, kept as shared
   meshes under nodes (the scene model already lets nodes share a mesh), then `helio-asset-compat` keeping those
   nodes as instances rather than merging them. The bench tool's `stage.rs` and `tree.rs` are a working reference
   (about 300 lines). Not started: it is another repository, and nothing may be pushed from this session.
5. **The skeleton (trunk) needs its levels in v1**, not as an afterthought: at the hand-over hazel_B draws 242 k
   trunk triangles against 2 k for all its cluster cards (cards study, below), so the trunk is the whole near
   cost there.

### M1 pre-work (2026-12-10): card levels on the authored clusters (measured, then removed on the user's direction)

**Removed.** Flat cards and billboard clouds are not a Clade level: the user's direction is that close range
is real geometry only (real leaves and branches, instanced shared pieces), and the impostor tier, unchanged, is the
only flat representation, past the hand-over. `cards.rs`, `cards_study` and the harness's card-only material
features (normal maps, clamped textures) were deleted in the next session ("M1 (2026-12-10, second session)").
The measurements below stay as the record of why: cards lost about 9% of the covered area and sat below the floor.


- `cards` (`helio-clade-build`): a greedy billboard cloud per prototype (candidate normals: a 64-direction
  hemisphere plus the prototype's 64 dominant leaf facings; (direction, offset) bins of width `epsilon` scored by
  area times facing; leftovers to the nearest plane), each plane baked orthographically at 2x2 samples a texel
  (albedo, coverage alpha, normal in prototype space, front-most triangle wins, edge dilation), drawn as a rectangle
  with hashed alpha and its normal map. The harness's materials gained hashed alpha, normal maps and clamped
  textures for it. Unit test: two layers of leaves bake to exactly two cards that draw what the leaves draw.
- `cards_study` (folder `cards_study\`): every cluster prototype drawn as its cards, the trunk as L0 geometry,
  against the full plant (the cluster-preserving sources), at the plan's 48 cameras:

| Plant | Planes, slab (share of the cluster's radius) | Triangles a plant | Card textures | Distance | IoU x1 | colour x1 | p99 x1 | area | within floor |
|---|---|---|---|---|---|---|---|---|---|
| hazel_B | 6, 0.05 | about 244 k (trunk 242 k) | 26 | 100% | 0.871 | 6.75 | 55.9 | 0.915 | 0/16 |
| hazel_B | 6, 0.05 | | | 25% | 0.839 | 11.55 | 98.5 | 0.914 | 0/16 |
| hazel_B | 12, 0.05 | 248,287 | 73 | 100% | 0.873 | 6.54 | 52.5 | 0.913 | 0/16 |
| hazel_B | 6 or 12, 0.15 | about 245 k | 26 to 32 | 100% | 0.826 | 9.7 | 77 | 0.916 | 0/16 |
| beech_B | 6, 0.05 | 124,180 (trunk 115 k) | 18 | 100% | 0.884 | 5.30 | 28.2 | 0.909 | 0/16 |
| beech_B | 6, 0.05 | | | 50% | 0.859 | 6.76 | 39.5 | 0.909 | 0/16 |
| beech_B | 6, 0.05 | | | 25% | 0.817 | 9.70 | 58.4 | 0.909 | 0/16 |
| beech_B | 12, 0.05 | 129,176 | 28 | 100% | 0.884 | 5.29 | 28.3 | 0.909 | 0/16 |
| beech_B | 6 or 12, 0.15 | 119,260 | 8 | 100% | 0.854 | 6.52 | 36.3 | 0.901 | 0/16 |

  (Floor at the hand-over: hazel 0.930 / 4.36 / 26.7, beech 0.911 / 4.93 / 22.8. Twelve planes allowed change
  nothing for beech: the greedy choice assigns every triangle within fewer planes.)

- What it says:
  - The triangle count falls as section 1.3 needs: a whole beech at its hand-over is 124 k triangles (trunk 115 k,
    every one of its 742 clusters as cards about 9 k), against 2.0 M for today's near drawer and 52.5 M authored.
  - The look does not hold yet: about 9% of the covered area is lost at every distance and configuration
    (systematic, not distance-dependent), and IoU and colour sit below the floor. A card holds one layer of each
    cluster (front-most along its normal), so leaves that overlap along the card's normal and separate in an oblique
    view are lost; the flattening (5 to 11 cm) shifts leaves by up to that much off the normal view.
  - **Gate for card levels: not met.** Next, in this order, all measurable with the same study: the 26-view
    acceptance per prototype (plan step 6: a card level that fails it is not used, so the chain stops at geometry
    with `grow`); cards that keep depth layers (a plane per slab of overlapping leaves, chosen by the coverage they
    add from the 26 views rather than by area facing one direction); trimmed polygons; and skeleton levels for the
    trunk (revision 5).

#### Phases not reached (2026-12-10)

- **M1 (format and cook): not started as a phase.** Its gate needs the cook to run on hazel and beech as imported
  assets, and the engine cannot import them (revision 4: a Solid3D change, another repository). Built ahead of it,
  in the crate that will hold the cook: the fidelity measure, geometry levels with `grow`, and a first card level,
  each measured above. Not built: `helio-clade-format`, the `.clade` file, `clade_prepare`,
  `clade_store`, and the move of `vg/build/src/parts.rs` and `vg/format/src/parts.rs` (nothing consumes smart
  parts outside `shape_fidelity.rs`; they move with the cook).
- **M2 to M10: not reached** (each needs M1's cooked data). No shader, pass, setting, row or GPU buffer was added;
  `just arch` has nothing new to check beyond a plugin-layer crate with three external dependencies.
- **What unblocks the next session:** the USD composition in Solid3D (revision 4), then the cook's instanced route
  (revision 3), card levels that pass the floor rule on the cluster prototypes, and skeleton levels.

### M1 (2026-12-10, second session): source format, geometry-only cook, species generator

Bench data: `<bench folder>\bench\results\clade_m1\` (`src\`: the instanced sources;
`species\`: the generated species; one folder per measurement, named below). Bench tool
`bench\tools\clade\usd_inst_src` (writer of `.plantsrc`; the M0 copy kept as `usd_inst_src.m0`).

#### M1.A The instanced plant source (built) and the USD import (patch prepared, not finished)

- **Format** `.plantsrc` version 1: crate `helio-clade-format` (`plugins/vendor/meshes/plant/format`, plugin
  layer, no dependencies, no statics), module `source`. Three levels, the structure the libraries author:
  meshes (pieces: vertices, triangles, a material each), prototypes (meshes placed in the prototype's space: a
  branch with its leaves), placements (prototypes placed in the plant's space). Materials carry a role (solid or
  foliage), an albedo path relative to the file, a linear base colour, an alpha cutoff and two-sidedness.
  Layout and rules in the module's header; FNV-1a 64 footer; decode checks magic, version, size, checksum and
  every index. Unit tests: exact round trip and same bytes twice; damage refused (checksum, truncation, magic,
  version); out-of-range indices refused.
- **Disk limit:** a source is the user's asset (never deleted by a budget); each file is bounded by
  `MAX_SOURCE_BYTES` (512 MiB), refused on encode and decode; written through `*.tmp` and a rename.
  `.agents/DISK_USAGE.md` ("Generated files beside assets") says so. Nothing is written under `.pulsar/` or the
  app data, so `locations.rs` and the gate are unchanged.
- **The bench tool writes it** (`usd_inst plantsrc <usd> <out> <texture prefix>`; depends on the format crate by
  path): the outermost point instancer's prototypes (nested instancers expanded inside them) as prototypes placed
  as authored, every mesh outside an instancer (the trunk) as one prototype placed once. Measured (identical to
  the M0 composition):

  | Source | Meshes | Prototypes | Placements | Triangles stored | Triangles drawn | File |
  |---|---|---|---|---|---|---|
  | beech_B | 32 | 4 (3 branches, trunk) | 743 | 177,294 | 52,455,966 | 6.26 MB (M0's flat `.mpsrc`: 14.95 MB) |
  | hazel_B | 9 | 9 (8 twigs, trunk) | 345 | 320,912 | 3,644,515 | 11.43 MB |

- `helio-clade-build::source`: a source as the measure's plant, as pieces (every mesh placed per (placement,
  piece): 168,489 leaf and branch placements for beech) or as clusters (each prototype merged); unit test: both
  draw the same picture and the same triangle count.
- **Solid3D (`solid-usd`) patch, prepared in a scratch clone of the cargo cache's Solid3D database at
  `a972e85` (never the user's checkout; nothing pushed):** `bench\tools\clade\solid-usd-tf-fast-compression.patch`
  adds TfFastCompression's chunked form (`tf_fast_decompress`: a chunk count, then `i32`-sized LZ4 blocks) ahead
  of the loader's trial decoders, with a unit test (chunked and single-block buffers decode), and an ignored probe
  test (`SOLID_USD_PROBE`). Result on the four Clade files: **still refused**, because the loader's USDC
  reader has two more gaps the bench reader (`crate_file.rs`) handles: integer sections and integer arrays use
  `Usd_IntegerCompression` (delta codes over TfFastCompression; `read_compressed_u32`, `read_fields_section`,
  fieldsets, paths, specs read them as plain LZ4 of raw integers), and compressed float arrays are integer-coded or
  a lookup table (the loader XOR-decodes them). Composition (references, payloads, point instancers,
  `instanceable`) is untouched. **Blocked after the 20-minute rule**: the fix is a port of `crate_file.rs` (297
  lines) and `stage.rs`/`tree.rs` (243 lines) into `solid-usd`'s reader and `convert.rs`, in another repository;
  the bench tool's `.plantsrc` path unblocks M1 meanwhile.

#### M1.B The cook's level chains: real geometry only (built in `helio-clade-build`, measured)

- **Cards removed.** The coordinator relayed the user's direction mid-session: no flat cards, billboard clouds or
  cross planes anywhere the camera sees closer than the impostor tier. Clade is real geometry: shared pieces
  instanced heavily, simplified-but-real levels, trunk and branch levels, culling. Deleted:
  - `cards.rs` and `cards_study`;
  - the harness's card-only material features (prototype-space normal maps, clamped textures);
  - a first leaf-card level built this session before the correction (one plane a leaf, enlarged by the
    foreshortened area). It was never measured to a result.

  The design text (1.1, 1.3, 3.1, 3.2 steps 6 and 9, 3.3 `ProtoLevel` and the atlas, 3.7, 3.9, risk 2, M1's
  gate, 6.4 spruce) now names geometry levels only.
- **`cook`** (`cook.rs`) gives every piece of the source (Pieces shape) its geometry levels (`levels.rs`):
  - meshoptimizer by halves;
  - then **vertex clustering** (meshoptimizer's sloppy simplifier) where topology stops edge collapse (thin bark
    tubes, separate leaf islands);
  - foliage and mixed pieces drawn grown back to L0's one-sided area; **bark not grown** (growing a branch about
    its centre moves it).

  `choose` takes per placement the cheapest level whose error projects under `pixel_error`, and optionally:
  - thins foliage-only pieces below `min_part_px` by the smart-parts stable rank, survivors enlarged by
    `1/sqrt(density)` (L3);
  - scales bark's pixel error (`solid_error_scale`).
- **Bug found and fixed:** the sloppy simplifier's own error estimate misses what vanishes. A 14 k-triangle branch
  at 76 triangles reported 4 mm. So a sloppy level's error is now measured: the one-sided Hausdorff distance from
  every source vertex of that material to the simplified triangles (`deviation`, point-triangle distance). With
  the estimate, beech failed every camera (area 0.973, folder `cook_geo_sloppy_unmeasured\`). Measured, it
  passes (below).
- **Occlusion culling, measured on the CPU** (`fidelity::occlusion_survivors`): a hierarchical max-depth test of
  every placed piece's sphere at the pyramid level where it spans 2 x 2 texels, against the plant's own
  current-frame depth (an ideal two-phase cull). Result: **1 to 3% of a beech's triangles culled, 0% of hazel's**.
  A crown is porous at pixel scale: sky shows between leaves in nearly every texel, so the max-depth pyramid
  rarely occludes. The 2.2 M near-field triangles a beech needs are not cut by Hi-Z.
- **Results** (folders `cook_geo2\`, `cook_geo2_hazel\`, `cook_geo2_thin\`, `cook_bark2_thin1\`, `cook_bark4_thin1\`).
  48 cameras, 16 resolved frames, against the composed source. "Within floor" counts cameras no worse than the
  quarter-pixel floor on IoU, colour mean and p99, with area within 1.5%.

| Plant | Config | Distance | IoU | colour | p99 | area (worst) | Triangles (bark + foliage) | Within floor |
|---|---|---|---|---|---|---|---|---|
| hazel_B | pe 1 | 100% | 0.982 | 1.76 | 11.6 | 1.003 (0.004) | 329 k (105 k + 224 k) | **16/16** |
| hazel_B | pe 1 | 50% | 0.981 | 2.24 | 17.2 | 1.003 (0.004) | 337 k | **16/16** |
| hazel_B | pe 1 | 25% | 0.985 | 2.12 | 21.8 | 1.002 (0.003) | 524 k | **16/16** |
| hazel_B | pe 0.5 | 100 / 50 / 25% | 0.983 / 0.986 / 0.992 | 1.73 / 1.74 / 1.42 | 11 / 15 / 12 | within 0.4% | 337 k / 510 k / 687 k | **16/16 each** |
| beech_B | pe 0.5 | 100% | 0.951 | 3.00 | 13.4 | 0.994 (0.009) | **2.83 M** (1.81 M + 1.02 M) | **16/16** |
| beech_B | pe 0.5 | 50% | 0.960 | 3.00 | 15.1 | 0.994 (0.008) | 3.79 M (2.10 M + 1.68 M) | **16/16** |
| beech_B | pe 0.5 | 25% | 0.973 | 2.70 | 15.1 | 1.002 (0.002) | 5.32 M (3.34 M + 1.99 M) | **16/16** |
| beech_B | pe 0.5, thin 1.5 px | 100% | 0.907 | 4.62 | 25.0 | 0.994 | 2.11 M (1.81 M + 0.30 M) | 6/16 |
| beech_B | pe 0.5, thin 1.5 px | 50% / 25% | 0.957 / 0.972 | 3.09 / 2.72 | 16 / 15 | within 0.6% | 3.17 M / 4.72 M | 16/16 each |
| beech_B | bark x2, thin 1 px | 100% | 0.943 | 3.74 | 17.0 | 0.983 (0.021) | 1.01 M (0.62 M + 0.39 M) | 5/16 |
| beech_B | bark x4, thin 1 px | 100% | 0.928 | 5.47 | 27.0 | 0.968 (0.040) | 0.53 M | 0/16 |

  (Floor: hazel 0.930 / 4.36 / 26.7 at the hand-over; beech 0.911 / 4.93 / 22.8. Both plants also meet the plan's
  fixed thresholds on colour mean at 25%.)

- **Gate M1 (fidelity part of `plant_fidelity.rs`): met** for hazel_B and beech_B at all three distances and all
  48 cameras, with real geometry only, at `pixel_error` 0.5 px. This is the first representation of beech that
  passes at the hand-over: M0's geometry levels drew 4.77 M triangles and failed on area.
- **Triangle budget: not met for beech.** Arithmetic: plan 1.3 bounds the near field at 8 M triangles. The canopy
  station lists 22 near plants at `switch_pixels` 200 (M0.1): 8 M / 22 = 364 k a plant on average.
  - hazel at its hand-over: 329 k. Within it.
  - beech: 2.83 M at its hand-over, the cheapest distance. 7.8x over. 22 beeches near the hand-over would be about
    62 M.
  - Thinning at 1.5 px takes beech's foliage from 1.02 M to 0.30 M but fails 10/16 hand-over cameras on IoU
    (0.907 against 0.911). It passes at 50% and 25%.
  - Bark is now the larger share: 1.81 M, the three branch prototypes x 742 placements. Their coarsest honest
    levels are 1.6 k to 2.2 k triangles each, at 3 to 6 cm of error. Choosing bark coarser loses covered area at
    the hand-over: thin twigs are part of the crown's coverage (bark x2: area 0.983, 5/16).
- **Where the remaining factor 8 has to come from** (real geometry, next steps, none built):
  1. Bark: re-sweep the branch prototypes from their skeleton (medial axes) as tubes with fewer sides and
     segments, and thin sub-pixel twig tubes by rank with width-preserving enlargement, the leaves' rule applied
     to twigs. This is cook stage 3's stem axis, applied to bark.
  2. Foliage: thinning only where it holds the floor. 1.5 px fails at the hand-over and passes nearer; a
     distance-aware `min_part_px` would make it a setting rather than a constant.
  3. Per-cluster culling is the GPU's frustum lever, not occlusion (measured above). Beyond that, the honest bound
     on a beech near its hand-over is the plant's own coverage: about 120 k covered pixels at 768 high, so a few
     hundred thousand triangles at 1 to 2 px each.

#### M1, what is not built yet

- `helio-clade-format`'s cooked `.clade` (plan 3.3), the `clade_prepare` `AssetPreparer`
  registration, `clade_store` and its cache cap, and the move of `vg/build/src/parts.rs` and
  `vg/format/src/parts.rs`.
  - The cook depends on `helio-vg-format` only for the rank rules (`rank_of`, `survives`, `density_for`,
    `survivor_scale`). They move with `parts.rs`.
  - Stopped here: the fidelity gate is met, but the format would freeze a level chain that does not meet the
    triangle budget for beech. Bark re-sweeping changes what a level holds.
- **M2 to M10: not reached.** No shader, pass, row, setting or GPU buffer was added this session either. The
  composed-shader naga test, software-adapter tests and in-editor A/B have nothing new to check.
  - The hand-over gate (b), +1.0 ms at `switch_pixels` 200, cannot be measured without the GPU path.
  - Its expected shortfall, from the arithmetic above: beech near the hand-over needs about 2.8 M triangles a
    plant against a 0.36 M average.

#### M1.C The species generator (built to the source format; editor plugin, import and same-map not done)

- Crate `plant_species_gen` (`plugins/vendor/plant_species/gen`, plugin layer, pure CPU, deterministic; depends
  only on `helio-clade-format`). It is the generator crate of the plugin section 6 plans (`pulsar.plant_species`,
  editor only). The plugin's descriptor, root crate and editor crate are built (see the next bullet).
- Editor plugin (`plant_species_plugin`, editor only; requires `pulsar.meshes.api`): an editor tool and the command
  "Generate Plant Species" open the species panel (`plant_species_editor`): the five presets and variants A to C,
  height, crown radius, crown base, trunk radius and leaf area index as reflected properties (held to a range
  around the preset), and a save to `<project>/<folder>/<name>.plantsrc` through `engine_fs`, with the mesh a level places beside
  it as `<name>.mesh` (section 6.2, Output). Generating, drawing and writing are editor tasks. The picture is a CPU still (`helio_clade_build::raster`), turned by eighths, with
  no textures: the Clade editor's live viewport has no public way to show a plant that is only in memory. "Open in
  Clade editor" opens the saved file, whose `.mesh` it draws.
- Growth: whorled (conifers: stem with whorls, branch angle, droop, upturned tips, hanging branchlets) and
  colonised (broadleaves and shrubs: space colonisation over the crown envelope with a nearest-node grid, gravity
  and light weights, pipe-model radii scaled to the preset's trunk radius; a shrub grows from several stems).
  Envelopes: cone, umbrella, dome, ovoid, mound. Bark: cones swept along the skeleton (3 to 12 sides by radius).
  Twigs: 6 to 10 prototypes per species, each a stem plus leaf, needle, scale-leaf or flower pieces (outline
  leaves folded about the midrib, crossed-ribbon needles, octahedral flower buds), placed inside the prototype,
  so a generated plant has the scanned assets' structure (cluster prototypes with nested pieces).
- Two calibrations, both deterministic: the plant is grown twice from the same draws, the second time with the
  branch reach scaled so the grown crown radius is the preset's; twigs are placed densely and thinned in a fixed
  order to the preset's leaf area index.
- Output: `.plantsrc` (no textures yet: materials carry a linear base colour, not yet calibrated against the
  reference stations; scanned bark and leaf textures not used yet).
- Tests (`cargo test -p plant_species_gen`): same seed same bytes, another seed other bytes; every preset's three
  variants meet 6.3's height and crown radius (within 10%) and leaf area index (within 15%); envelopes bounded.
  Not tested: crown shape index (printed only), manifold skeleton (the cones are open: not met), triangle count
  after the cook.
- The 15 plants (`results\clade_m1\species\`, `write_presets`), measured:

| Species | Variant | Height m (target) | Crown radius m (target) | Leaf area index (target) | Twigs | Triangles drawn | Stored | File MB |
|---|---|---|---|---|---|---|---|---|
| spruce `picea_abies` | A / B / C | 28.96 / 29.02 / 28.80 (28.8) | 3.01 / 3.04 / 3.01 (3.0) | 3.08 / 3.06 / 3.06 (3.0) | 37 k to 40 k | 12.5 to 12.7 M | 45 k | 4.5 |
| pine `pinus_sylvestris` | A / B / C | 14.88 / 14.88 / 14.73 (14.6) | 3.06 / 3.21 / 3.01 (3.0) | 2.15 / 2.22 / 2.17 (2.2) | 6.4 k to 7.3 k | 2.7 to 3.2 M | 5 k | 0.7 |
| oak `quercus_robur` | A / B / C | 17.61 / 17.79 / 17.62 (17.8) | 6.35 / 6.05 / 6.03 (6.5) | 3.99 / 3.99 / 3.98 (4.0) | 15 k to 17.5 k | 3.9 to 4.4 M | 36 k to 84 k | 2.8 to 5.8 |
| birch `betula_pendula` | A / B / C | 15.32 / 15.50 / 15.24 (15.6) | 3.48 / 3.28 / 3.20 (3.2) | 2.88 / 2.58 / 2.99 (3.0) | 7.8 k to 9.3 k | 2.9 to 3.5 M | 15 k to 27 k | 1.2 to 2.0 |
| heather `calluna_vulgaris` | A / B / C | 0.56 / 0.60 / 0.61 (0.61) | 0.42 / 0.42 / 0.46 (0.45) | 2.56 / 2.55 / 2.34 (2.5) | 3.7 k to 4.1 k | 1.6 to 1.8 M | 29 k to 54 k | 1.9 to 3.4 |

  Generation takes 0.1 to 0.4 s a plant (release). Known gaps: (heather's foliage below the ground is fixed:
  a twig that would reach under it grows upward, tested); pine's bark is one material (the plan's split by height is not
  built); spruce needles are crossed ribbons, not four-sided prisms.
- **The cook on generated species** (folder `cook_species\`, same study, variant A, pe 0.5):

| Plant | Distance | IoU (floor) | colour (floor) | area (worst) | Triangles | Within floor |
|---|---|---|---|---|---|---|
| oak A | 100% / 50% / 25% | 0.922 / 0.955 / 0.961 (0.840 / 0.869 / 0.891) | 1.93 / 1.40 / 1.49 | 1.020 (0.023) / 0.998 / 0.993 | 232 k / 331 k / 430 k | 0 / **16** / **16** |
| birch A | 100% / 50% / 25% | 0.864 / 0.894 / 0.911 | 14.6 / 10.4 / 11.2 | 0.892 / 0.933 / 0.929 | 122 k / 157 k / 219 k | 0 / 0 / 0 |
| heather A | 100% / 50% / 25% | 0.925 / 0.960 / 1.000 | 3.88 / 1.49 / 0.07 | 0.941 / 0.961 / 1.000 | 476 k / 600 k / 689 k | 0 / 0 / **16** |

  - Oak fails at its hand-over on area only: its grown leaves cover 2% too much.
  - Birch loses 7 to 11% of its covered area at every distance, so something in its levels loses area that `grow`
    does not give back. Not investigated. The likely suspects are its long three-sided twig stems, which are drawn
    grown with their leaves, and the 3 to 6 cm leaves at 32 triangles.
  - Heather loses 4 to 6% at its hand-over and at 50%.
  - These are generator-side and cook-side findings for the next pass. The generated plants are not yet ready for
    the same map.
- **Same-map scoreboard with the generated species: not measured.** The bench level would need:
  1. each species saved from the species panel (its `.mesh` needs no import);
  2. impostors baked;
  3. the stored file retyped (`retype.exe mesh:<stand-in>=<new mesh>`);
  4. heather's 27,099 records added (`ref_layout` drops them today);
  5. six station captures against the references.

  Steps 1, 2 and 5 need the editor, which the water/distance agent was driving for its own captures this session
  (agreed by message: it has the editor; I asked to be told before any restart). None of the five steps was
  started.

### M2 (2026-12-10, third session): the triangle budget with real geometry, the `.clade`, its preparer

Bench data: `<bench folder>\bench\results\clade_m2\` (`study1` .. `study6_from_clade`, a
`run.log` each, sheets representation | full | difference x4 where `CLADE_OUT` was set). Test:
`plant_fidelity.rs::m2_budget_study` (ignored; `CLADE_SOURCES`, `CLADE_CONFIGS`, `CLADE_DISTANCE`).
Which function each number used: `study1` to `study5` cook through `split_pieces` + `cook` (the CPU plant of pieces);
`study6_from_clade` cooks through `cook_asset`, writes the `.clade` bytes, decodes them and draws through
`from_asset`, and prints the same numbers to the last digit as `study3` (so the file holds exactly what was measured).
The M1 numbers above used M1's `cook` (no bark split, no tube widening, no temporal thinning).

#### M2.A The measure now follows the temporal pass, and says how much a moving view flickers

- `fidelity::render_temporal`: the drawn plant may change every frame (`plant_for(frame)`), 16 R2-jittered frames
  averaged (a still view's resolve; the temporal pass accumulates up to 64 samples at rest, so 16 is the stricter
  case), and a **flicker** figure: the mean absolute change between consecutive frames of a running mean that keeps
  4 samples of history (`MOVING_HISTORY_SAMPLES`, the temporal pass's cap for a pixel of motion a frame,
  `tsr_main.wgsl` `MOVING_HISTORY_WEIGHT`), in 8-bit levels over the covered pixels, after 8 frames of warm-up. The
  full plant's own flicker (from the jitter alone) is measured the same way at every camera; a representation is
  reported as a multiple of it.
- The gate is unchanged (revision 1 of M0: per camera, no worse than the quarter-pixel floor on IoU, colour mean and
  p99, area within 1.5%), applied to the resolved picture.

#### M2.B Levers, measured (beech_B, hand-over unless stated; 16 cameras a distance)

| Lever | What | Result |
|---|---|---|
| (a) bark split into its pieces | `split_pieces` / `cook_asset`: a bark mesh of several connected pieces becomes one mesh per piece (beech's 3 branch meshes: 39, 99, 44 tubes; the trunk 173 pieces; 339 of 355 bark pieces are tubes, `PieceShape::tube_radius`), each with its own levels | bark 1.81 M -> 1.24 M, 16/16 (`split_base`) |
| (a) tube levels widened back to their area | a tube's coarser levels move every vertex along its normal by `tube_radius x (widen - 1)`, `widen` = L0 area / level area (at most 4): radius restored, axis and length kept (growing about the centre moved branches, M1) | part of every row below |
| (a) sub-pixel twigs thinned by rank, survivors widened | a tube whose width projects under `min_twig_px` (1) and whose bounding diameter under `max_twig_len_px` is drawn at density `width / min_twig_px` (at least `1 / max_twig_widen`), survivors' radius `/ density`: expected covered width kept | len 8 px, widen 4: bark 1.24 M -> 0.75 M; len 32 px, widen 8: -> 0.20 M |
| (b) temporal thinning (the deciding lever) | the survivors of every thinning rotate each frame by a golden-ratio step of the rank (`thinning::survives_at`): each piece is drawn in its density's share of frames, evenly spaced, nested at any one frame | static thinning at the same settings fails every camera at every distance (0/16, IoU 0.863 against a 0.911 floor at the hand-over); rotated, the same triangle count passes 16/16 |
| (b) foliage thinning settings | `min_part_px` 2, `max_boost` 3 | leaves 1.02 M -> 0.145 M at the hand-over |
| (c) per-piece levels | after the split every leaf, spray and twig tube has its own level choice by projected error (the CPU twin of the cull's rule); the dithered cross-fade between levels is a GPU-side transition (plan 3.5), not built | `pixel_error` 1 px on leaves fails (3/16 at the hand-over, 9/16 at 25%), 1.5 px worse: 0.5 px stays the default |
| (d) frustum culling of pieces | `in_view` per placed piece (the cull's sphere test) | removes nothing at the harness's cameras (each frames the whole plant); it acts in real views where near plants are partly off screen. Hi-Z occlusion: 1 to 3% (M1) |
| (e) which GPU stage bounds | not measured: no GPU path exists yet. From the M0 baseline: today's near drawer draws about 80 M triangles (138 near plants at the floor, mostly 0.6 M-triangle hazels) into 0.9 MP in 7.6 ms, about 90 triangles a pixel, so the cost is triangle setup and raster of sub-pixel triangles, not G-buffer shading (which follows pixels). Inference, to be measured on the GPU path (in-editor pass timings) |

**The configuration kept as the default** (`Thinning::DEFAULT`, `DEFAULT_PIXEL_ERROR`): pixel error 0.5 px,
`min_part_px` 2, `max_boost` 3, `min_twig_px` 1, `max_twig_len_px` 32, `max_twig_widen` 8, temporal rotation on.
Folder `study6_from_clade` (through the cooked file):

| Plant | Distance | IoU (floor) | colour (floor) | p99 (floor) | area (worst) | Triangles (bark / leaf) | Flicker vs full (worst) | Within floor |
|---|---|---|---|---|---|---|---|---|
| beech_B | 100% | 0.924 (0.911) | 4.55 (4.93) | 20.7 (22.8) | 1.008 (0.012) | **348 k** (204 k / 145 k) | x1.17 (x1.20) | **16/16** |
| beech_B | 50% | 0.953 (0.917) | 3.84 (4.92) | 20.2 (23.2) | 0.997 (0.005) | 1.23 M (302 k / 925 k) | x1.08 (x1.12) | **16/16** |
| beech_B | 25% | 0.967 (0.923) | 3.62 (5.00) | 19.3 (24.7) | 0.998 (0.002) | 2.18 M (923 k / 1.26 M) | x1.03 (x1.05) | **16/16** |
| hazel_B | 100% | 0.978 (0.930) | 2.05 (4.36) | 15.6 (26.7) | 1.001 (0.003) | 288 k (58 k / 230 k) | x1.02 (x1.04) | **16/16** |
| hazel_B | 50% | 0.984 (0.949) | 1.86 (3.79) | 16.6 (26.8) | 1.003 (0.004) | 481 k | x1.00 (x1.02) | **16/16** |
| hazel_B | 25% | 0.992 (0.966) | 1.46 (3.13) | 13.1 (26.5) | 1.001 (0.002) | 662 k | x1.00 (x1.01) | **16/16** |

(Before, same gate: beech 2.83 M / 3.79 M / 5.32 M, hazel 329 k / 337 k / 524 k: M1.B.) Hazel's leaves sit in mixed
twig meshes, so only its bark thins; its gain is the bark split.

**Gate of lever 1, with the arithmetic.**

- At the hand-over, the plan's per-plant figure: 8 M near-field triangles over the canopy station's 22 near plants =
  364 k a plant. Beech draws **348 k: met** (7.8x over at M1), and passes the fidelity gate at all 48 cameras.
- Over the whole near field the figure does not hold. Near plants are spread over the disc inside the hand-over
  distance, so a share `x^2` of them is within `x` of it. With the measured 348 k / 1.23 M / 2.18 M at 100 / 50 / 25%
  (log-interpolated, 2.5 M a plant inside 25%), the expected triangles a near beech is about 0.96 M, and 22 near
  beeches about 21 M: **2.6x over the 8 M bound** if every near plant were a beech_B wholly in view. The harness counts
  a near plant whole; in the bench's real views the closest plants are partly off screen (lever d), which this
  arithmetic does not credit. Not measured: the real near field's triangle count (it needs the GPU path's counters).
- **Flicker under motion:** 1.17x the full plant's own at the hand-over (worst camera 1.20x), 1.03 to 1.08x nearer.
  A still view resolves it (the gate). Moving, 17 to 20% more frame-to-frame change than full geometry has from its
  jitter, at the distance where the plant is about to dissolve into its impostor. To hold that down on the GPU,
  pixels drawn by thinned pieces must widen the temporal pass's clip box as other stochastic surfaces do (the TSR's
  `tsr_stochastic` mask, read when the graph's TSR node has `stochastic_mask` on). Not built; the per-pixel
  dither below is the lever that was built instead.
- **Why the remaining factor is leaves near the plant:** at 25% beech's 168 k leaves are 1.75 px each and keep their
  10-triangle level at 0.5 px error; thinning harder (`min_part_px` 3 or 4) fails at 50% (10/16, 0/16), and a coarser
  leaf level fails everywhere. What is left is the plan's screen-bound argument: past a few triangles a pixel the
  cost is raster of tiny triangles, the case for a compute rasteriser or visibility buffer (lever e), to be decided
  on the GPU path's measured stage timings.

#### M2.C The cooked file, its preparer and its store (built)

- `helio_clade_format::cooked` (`.clade` version 1): the source's three levels kept (meshes, prototypes of placed
  meshes, placements), bark meshes split into their pieces by the cook, every mesh with its level chain (triangles,
  materials, error, `grow`, `widen`), its bounding sphere and tube radius; header with cook revision, source hash
  and options hash (`Clade::peek` reads them without decoding); FNV-1a 64 footer; `MAX_ASSET_BYTES` 256 MiB
  refused on encode and decode. Tests: exact round trip and same bytes twice, damage and bad indices refused. Sizes:
  beech_B 9.24 MB, hazel_B 16.74 MB at version 1 (their sources 6.26 / 11.43 MB; the version 3 files cooked
  today are 9.10 / 16.59 MB). This replaces the plan's 3.3 layout: parts are
  the source's own placements of whole prototypes (743 for beech) plus each prototype's piece list, not 16-byte
  quantised part records per plant; the GPU rows are derived at upload (M2 of section 4).
- `helio_clade_format::thinning`: `rank_of`, `survives`, `survivor_scale`, `density_for` **moved** here from
  `vg/format/src/parts.rs` (smart parts now re-exports them: one owner) plus `survives_at` (temporal rotation).
  `helio-clade-build` no longer depends on `helio-vg-format`.
  - The rotation is integer arithmetic (`rank + frame x 0x9e3779b9` against `threshold(density)`, the density in
    `f32` times the largest `f32` under 2^32), so the GPU twin agrees bit for bit: `THINNING_WGSL`
    (`shaders/thinning.wgsl`: `mp_rank_of` with the 64-bit mixer on 32-bit word pairs, `mp_survives_at`,
    `mp_density_for`), checked against the Rust rules for 65,536 inputs on the software adapter
    (`tests/thinning_gpu.rs`, `--test-threads=1`). The gate re-run with it (`study7_integer_rotation`) prints the
    numbers of the table above to the last digit for beech and hazel at every distance.
- `helio_clade_build::cook::cook_asset` (source -> Clade, deterministic; `COOK_REVISION` 1, `OPTIONS_HASH`
  0: no cook options exist, every tuning is a draw-time setting) and `from_asset` (Clade -> the CPU twin's plant);
  test `the_cooked_file_is_the_measured_plant` (cook, encode, decode, expand equals `split_pieces` of the source, same
  order, ranks and chains).
- `meshes_component::clade_prepare` (feature `prepare`), registered by `meshes_plugin` as `AssetPreparer
  "meshes.clade"`: a `.plantsrc` whose `.clade` is missing or stale gets one job (key `clade:<source
  hash>:<revision>:<options>`; phases reading, cooking, saving; cancellable between them). Beech cooks in about
  0.2 s (release).
- `meshes_component::clade_store`: beside the source (`beech_B.plantsrc` -> `beech_B.clade`, rewritten in place),
  else `.pulsar/cache/clade/<hash of the project path>.clade` held to `CACHE` (8 GiB, 1,024 files) after each
  save; `is_current` reads the 56-byte header only. `engine_fs` `locations.rs`'s `cache` text names it;
  `.agents/DISK_USAGE.md` too. Test: stored beside, current until the source, cook or options change, rewritten in
  place.
- **Settings:** the draw-time settings of section 3.9 (`enabled`, `pixel_error`, `min_part_px`, `max_boost`, the
  twig thinning, `level_fade_band`, temporal thinning) are consumed by the GPU cull, which does not exist yet: they
  are not registered (a setting with no consumer is dead). Their quality-first defaults are fixed and measured in the
  CPU twin (`Thinning::DEFAULT`, `DEFAULT_PIXEL_ERROR`) and are registered with the pass. Added to 3.9 when it lands:
  `min_twig_px` 1, `max_twig_len_px` 32, `max_twig_widen` 8, `temporal_thinning` on.

#### M2.E Which GPU stage bounds today's near drawer (research step 0, measured)

Editor pid 13332 (the foliage-lighting agent's, pulsar-1 build, bench project, `forest_ref_layout.level`), lent
for 10 minutes; driven through the MCP only (`level_editor_set_session_setting`, `level_editor_set_camera`,
`show_performance`), camera and the three settings restored to what was found (switch 320, TSR `balanced`, leaf
alpha `test`). Script `gpu_probe.ps1` (scratchpad), raw text and `probe.csv` in `clade_m2\gpu_probe\`. Floor and
canopy stations, states interleaved, 8 s settle, one 5 s window each. About half the windows came back `n/a` (the
viewport's feed restarts after a setting rebuilds the graph and 8 s was too short), so the alpha-mode test
(`hashed`) has no valid reading; the rest:

| Station | switch px | TSR | near plants | `GBufferClassicSources` ms | per near plant |
|---|---|---|---|---|---|
| floor | 200 | native (1.0) | 402 | 19.88 | 49 us |
| floor | 200 | balanced | 196 | 11.51 | 59 us |
| floor | 200 | performance (0.5) | 117 | 7.92, 7.95 | 68 us |
| floor | 320 | balanced | 83 | 5.77 | 70 us |
| floor | 320 | performance | 44 | 3.10, 3.10 | 70 us |
| canopy | 200 | native | 143 | 23.23 | 162 us |
| canopy | 320 | native | 38 | 6.51, 6.51 | 171 us |
| canopy | 200 | performance | 8 | 1.07 | 134 us |

- The hand-over is in internal pixels, so the render scale changes which plants are near, not only their pixels;
  the per-plant column separates the two. Across a 4x change in pixels per plant the cost per plant stays within
  49 to 70 us (floor, mostly 0.6 M-triangle hazels) and 134 to 171 us (canopy, 2.0 M-triangle beeches), and if
  anything falls as the plants get more pixels. **The near drawer is bound per triangle, not per pixel:** about
  2.0 M / 165 us = 12 G triangles/s for beech and 0.6 M / 50 to 70 us = 9 to 12 G/s for hazel, the rate the research
  derived from M0.1 (11 G/s). Shading, ROP and G-buffer bandwidth (per pixel) are not the bound.
- Consequences: triangle count is the right budget unit (lever 1's 8x cut applies one for one: 22 beeches at 348 k
  is about 7.7 M triangles, about 0.7 ms at 11 G/s, against 4.0 ms today at the canopy); and per-triangle cost of
  sub-pixel triangles is what a compute rasteriser removes (research step 4, published about 3x on pixel-sized
  triangles), so the VG-assembly route of step 4 stays the design for the GPU path. Not separated by this probe:
  vertex/setup against raster of the hardware path (both per triangle); GPU counters (research section 5 test 5)
  would split them. The alpha-test share was not measured.
- Noise: the two repeats that read agree to 0.03 ms; the editor shared the GPU with nothing else of ours during the
  window (one editor running).

#### M2.D Rebased on the research (`.agents/CLADE_RESEARCH.md`, section 3's ranked recommendation)

| Research step | State |
|---|---|
| 0. Which GPU stage bounds the near cost (render scale 100/50%, alpha mode, depth-only; section 5) | **Measured (M2.E): per triangle**, about 11 G triangles/s, flat across a 4x change in pixels per plant; alpha mode not measured. So the triangle budget is the right unit, and step 4 (compute raster of tiny triangles through the VG assembly route below) is the GPU design |
| 1. Stochastic pruning (Cook, Halstead, Planck, Ryu, SIGGRAPH 2007) with a per-frame rotating subset, twigs pruned with width kept | **Built and measured** (M2.B): the temporal subset is what passes the floor. Contrast preservation of survivors (the paper's colour correction) was not built: with the rotating subset the resolved colour mean and p99 are already below the floor at every camera (beech 4.55 against 4.93 at the hand-over), so it has nothing measurable to fix here; it returns if a static subset is ever needed (shadows) |
| 2. Merging a branch's leaves and twigs before simplifying coarse levels (van Antwerpen et al., Proc. ACM CGIT 2026) | **Measured and rejected for the hand-over.** `m2_merged_levels`: beech's merged branch prototypes need 3.2 k / 8.3 k / 2.7 k triangles at the 0.5 px error of the hand-over (61 / 16 / 64 mm), against about 410 triangles a branch with pruned pieces (348 k / 742 branches + trunk). Merging pays only where pieces cannot be pruned (none in beech) |
| 3. Voxel aggregate levels inside branch prototypes | **Not built.** Measured on the CPU (research sections 8 and 9): cells look right only at a pixel or less, where they need many times the triangles of the levels. Data layout designed below |
| 4. Clade clusters through the VG compute raster, visibility buffer and dense tiles | Chosen by step 0; designed below, not built |

**Step 3, data layout only (design; nothing built):** a brick level inside a branch prototype's chain, never a
separate tier. Per prototype and voxel size `s` (a level's error): bricks of 4x4x4 cells in the prototype's space,
`BrickRow` 16 B (origin u16x3 in units of `4s` within the prototype's bounds, occupancy u64 split over the rest of
the row's words) and per occupied cell 8 B (coverage u8: the fraction of the cell's projected area its leaves and
sub-voxel twigs cover, averaged over the 26 cook directions; albedo RGB 5:6:5 from the same material graph as the
impostor bake; normal distribution as an octahedral mean normal u16 plus one spread u8; a flag for bark). A level
holds bricks only where the cook's measured voxel error at that size is below the triangle level's error
(the published rule); bark whose radius projects above one cell stays triangles. Drawn by the VG software raster
tier with a hashed per-pixel coverage test rotated per frame (the same rotation as the pruning, so the temporal
pass resolves it), written to the visibility buffer and shaded by `vg-shade`. Shadows threshold the coverage at a
hashed value per texel. File: a `.clade` version 2 section after the levels.

**Step 4, routing design (nothing built; decided by step 0):** the VG cull (`feature/vg-cull`) is one persistent
traversal of jobs `{instance, node}` from the global instance BVH into each asset's cluster-group hierarchy. A
Clade would enter it as an **assembly** (research T2): one instance per near plant in the global BVH, whose
asset hierarchy has one more level above the cluster groups, the plant's placements (743 for beech) each pointing
at its prototype's piece list; a job at that level composes `plant x placement x piece` and applies the piece's
level choice and the rotated thinning (`thinning::survives_at`, the same rule as the CPU twin) before descending
into the chosen level's clusters (each `.clade` level cooked as VG clusters of up to 128 triangles by
`helio-vg-build`). Tiny clusters then take the software raster tier and the visibility buffer, and `vg-shade` writes
the shared G-buffer, so no second drawer exists; the classic drawer's composed fetch of section 3.4 is not needed for
parts. If step 0 shows a per-triangle bound instead, the classic path of 3.4 stays the design.

**GPU data derived from a `.clade` at upload (design; rows owned by `helio_mesh_api`, built with the pass after
step 0):** per resident asset, five tables, none per frame:

| Row | Bytes | Content |
|---|---|---|
| `CladeAssetRow` | 32 | first placement, placement count, first prototype, prototype count, first mesh, mesh count, flags, pad |
| `PlacementRow` | 64 | 3x4 transform in the plant's space (12 f32), prototype u32, first rank u32 (the expanded index of its first piece, so `rank_of(first_rank + piece)` is the CPU twin's rank), 2 pad |
| `PieceRow` | 64 | transform in the prototype's space 12 f32, mesh u32, 3 pad |
| `MeshRow` | 48 | bounding sphere (centre, radius), tube radius, needle axis (octahedral u32, 0 none), first level, level count, pad |
| `LevelRow` | 32 | error f32, grow f32, widen f32, first section, section count, triangle count, pad x2 (a section = a material's index range in the shared pools, or a VG cluster range on the step 4 route) |

Beech_B: 743 placements x 64 B, pieces stored per prototype (4 prototypes, about 1,100 pieces x 64 B; per placement
they would be 13.6 MB), 383 meshes x 48 B and a few thousand levels x 32 B: about 0.2 MB of rows besides the level
geometry. The cull walks placement -> its prototype's pieces with the CPU twin's rules
(`THINNING_WGSL`), so the expanded 213 k pieces never exist in memory.

**Generated species through this cook** (folder `species1`, variant A, pe 0.5; "base" = no thinning, "default" =
the defaults above):

| Species | Hand-over base / default (within floor) | 50% | 25% | What fails |
|---|---|---|---|---|
| oak | 12/16 / 0/16 | 11 / 12 | 15 / 13 | area: worst +5% base, +8% default at the hand-over |
| birch | 1/16 / 3/16 | 1 / 0 | 0 / 0 | p99 33 to 46 against a 31.5 to 34.7 floor, and area: mean +1.1 to +1.7% (worst +4%) |
| heather | 7/16 / 1/16 | 2 / 5 | 16 / 16 | area +2.6 to +7% |
| spruce | 0/16 / 0/16 | 0 / 0 | 0 / 0 | area +4% base; thinning needles grows it to +17% |
| pine | 0/16 / 0/16 | 6 / 0 | 0 / 0 | area +4% base, +23% thinned |

  - The generated plants fail even without thinning, on area, so their level chains (simplified needles and small
    leaves grown back to L0 area) overshoot where many pieces overlap; that is the generator and cook work of
    phase 4.
  - Uniform growth of a thinned needle lengthens it as much as it widens it. **Built:** a foliage piece at least
    six times longer than its mean width (`PieceShape::needle_axis`, derived from level 0, no file change) is
    widened across its principal axis by `1/density` and keeps its length (`Choice::across`; unit test
    `needles_thin_across_their_axis`). Folder `species3_needles`, default settings: pine at the hand-over area
    1.232 -> 1.066, IoU 0.804 -> 0.906 (floor 0.833); spruce 1.170 -> 1.150 at the hand-over, 1.101 -> 1.066 at
    25%. Still 0/16: what is left is the overshoot the unthinned levels already have (+4%). Beech and hazel are
    unchanged (no needles: identical numbers).
  - Then a needle level's own growth (the square root of its area ratio) also goes across the axis only (folder
    `species4_needle_levels`): pine at 25% passes 15/16 with the defaults (was 0/16), 10/16 unthinned; spruce does
    not move (+4.8% unthinned at the hand-over), so its overshoot is not in the needle levels; oak, birch and heather
    are unchanged (no needles). Next for spruce: the per-shoot overlap of its crossed ribbons (generator side).

#### M8 groundwork: where the generated species overshoot (folder `species5_isolate`, hand-over, 16 cameras)

Each species cooked with only one kind of levels active (the other held at L0); L0 everywhere reproduces the source
exactly (IoU 1.000, area 1.000) for all five, so the harness and the split are not the cause:

| Species | Leaf levels only (bark at L0) | Bark levels only (leaves at L0) |
|---|---|---|
| beech_B (scan) | 16/16, area +0.2% | 16/16, area -0.3% |
| spruce A | 0/16, area +2.5% | 0/16, area +2.1% (worst +5.0%) |
| oak A | 0/16, area +3.0% | 1/16, area -1.5% (worst 3.5%) |
| birch A | 16/16 | 4/16: colour 6.9 and p99 32.6 (its white bark), area +1.2% |
| heather A | 16/16 | 6/16, area +3.4% (worst +7.7%) |

- The generated bark's levels are the larger share (birch, heather, spruce); beech's scanned bark passes with the
  same cook. Tried and reverted: widening a tube by its width (area over its own principal length) instead of its
  area ratio, on the theory that a collapsed tip shortens a tube; species unchanged within 0.1%, and beech fell to
  15/16, so the theory is wrong. Not found within the time box: why the generator's open swept cones (3 to 12
  sides, no caps) simplify to more coverage than they had; the next probe is one cone's levels drawn against L0
  from the 26 directions, and the generator closing its cones (the manifold-skeleton metric of 6.3, not met).
- The generated leaves overshoot on spruce and oak only (crossed-ribbon needles; lobed oak leaves at 32 triangles).
- **Generator change (built):** the skeleton was a run of separate open cones, one per segment (each its own
  vertex rings), so the cook's bark split made thousands of one-segment "tubes" (oak 1,778). `MeshBuilder::ring`,
  `join` and `extend` (`plant_species_gen::geom`) now sweep a branch as one connected tube: a segment that starts
  where an earlier one ends with the same radius and side count continues its ring (a fork's first child
  continues, the others start their own tube); twig stems likewise. Generator tests pass (`cargo test -p
  plant_species_gen`). Regenerated presets: `clade_m2\species_joined\`; bark pieces fall to 532 (oak), 465
  (birch), 380 (heather), 408 (pine), 3,435 (spruce). Folder `species7_joined`, hand-over:

  | Species | Unthinned (within floor, area) | Bark levels only | Defaults |
  |---|---|---|---|
  | spruce | 0/16, +3.0% | 0/16, -0.6% (worst 3.7%) | 0/16, +7.3% |
  | oak | 0/16, -0.9% | 0/16, -4.0% | 0/16, +2.1% |
  | birch | 0/16, -2.6%, colour 8.6 | 0/16, -3.1% | 0/16 |
  | heather | 0/16, -2.1% | 4/16, -1.4% | 0/16 |
  | pine | 0/16, +2.9% | **15/16**, 0.0% | 0/16, +4.7% |

  The bark now loses area on long joined tubes (their coarse levels shorten and thin them) instead of gaining it
  on one-segment cones; pine's bark passes. The species still fail: the per-level coverage of long tubes and of
  needles and lobed leaves is the open work (the cook's level acceptance by rendered coverage, plan 3.2 step 6,
  is what would decide it; not built). Birch also fails on colour (its white bark against dark leaves).
- **Coverage-calibrated levels (plan 3.2 step 6, first form): built, measured, reverted.** Each level's enlargement
  was set to give back L0's projected area (the union, an orthographic raster of 192 x 192 cells over the piece's
  bounds, averaged over the 26 cube directions) instead of its one-sided surface area: leaves `g = sqrt(c0 / cL)`,
  needles widened across their axis and tubes along their normals by bisection to `c0`. Folder `study8_coverage`,
  hand-over, defaults: beech 16/16 -> 14/16 (348 k unchanged), hazel 16/16 (unchanged), spruce area worst 4.6%
  (mean 1.003, still 0/16), oak 0/16, birch area 0.943, heather 0.975, pine area 0.884 (worse: a needle a cell or
  two wide is under-measured at that grid, so it is under-grown). Worse or no better everywhere, so the cook keeps the
  surface-area rule (`COOK_REVISION` stays 1) and the module was deleted. What it showed: the generated species'
  failures are not a growth-calibration error the per-piece projected area can fix; they are in what the levels
  keep (the acceptance part of step 6: choose a level only when its rendered coverage IoU over the 26 views clears a
  bound, else keep the finer one), which is the next thing to build, with the projected raster at a cell size tied
  to the piece's thinnest part rather than its bounds.

#### M8 (2026-12-10, fifth session): level acceptance by rendered coverage, species to the gate (in progress)

- **Built:** `helio_clade_build::acceptance` (plan 3.2 step 6, the acceptance half). Each simplified level,
  drawn as it will be drawn (grown, widened across a needle's axis, or widened along a tube's normals), is rendered
  against L0 from the 26 cube directions, orthographic, at the pixel size where it is first chosen (its error over
  the pixel error, 0.5 px); coverage is point-sampled on cells of a quarter of the piece's thinnest part (a tube's
  diameter, else area over length) and box-filtered to pixels. Kept when, summed over the directions, its soft IoU
  is no lower than L0's against itself moved a quarter pixel (the gate's floor rule, per piece; the grid starts
  half a pixel off the bounds, so a piece's edge on its bounds does not sit on a pixel edge and the floor does not
  depend on the grid's phase); else dropped (the choice keeps a finer level). `CookOptions` (`cook_with`,
  `cook_asset_with`; `CLADE_ACCEPT` in `m2_budget_study`: unset default, `off`, or `slack=`, `pe=`),
  `COOK_REVISION` 2. The first version also bounded area at 0.5%; the sweep below removed it.
- **First bounds (floor rule and 0.5% area per piece), folder `study9_accept`, hand-over:** far too strict. Almost
  every simplified level is refused (beech keeps 1.44 levels a tube, 3.0 a leaf; the generated species about 1.0),
  so every species passes unthinned (16/16 each, near L0) and with the defaults pine and oak pass 16/16 (373 k,
  360 k triangles), but beech draws 3.10 M with the defaults (was 348 k) and spruce (area +8.7%), birch (colour 6.9,
  area -1.9%) and heather (area +2.6%) still fail: their failure with the defaults is the thinning, not the levels.
  Sweep of the bounds next (area only at 1% and 0.5%; IoU only).
- **Sweep (folders `study10_*` to `study15_*`, hand-over, defaults = M2's thinning):**

  | Acceptance | beech default (tris, floor) | generated species, unthinned | generated, defaults |
  |---|---|---|---|
  | none (cook revision 1) | 348 k, 16/16 | 0/16 all (area +3%: oak, pine, spruce) | 0/16 all |
  | IoU floor + area 0.5% (sum) | 3.10 M, 16/16 | 16/16 all | pine, oak 16/16; spruce +8.7%, birch -1.9%, heather +2.6% |
  | IoU floor + area 1% | 2.30 M, 16/16 | 16/16 all | same as above |
  | IoU floor only | 399 k, 16/16 | spruce 1/16, pine, oak 0/16 (area +3%); birch, heather 16/16 | 0 to 2/16 |
  | + coverage calibration (grow or widen set to restore summed coverage, shrinking too) | 401 k, 15/16 | pine -3.0%, oak +3.7% | worse |
  | IoU floor + worst direction 5% / 15% | 2.59 M / 1.35 M | 16/16 | as row 2 |

  - Isolated (`levels=1|2`, `study12`/`study13`): the generated bark levels pass once the IoU floor holds (oak 0/16
    -> 16/16); the area error is in the foliage levels: oak's folded lobed leaf goes 32 -> 1 triangle, pine's
    crossed-blade needle 4 -> 2 (one blade dropped). Each level matches L0's coverage summed over directions, but
    not per direction (the fold and the second blade cover what a level camera sees of upward-facing leaves), and
    the plant's area follows the directions its pieces are seen from.
  - Rejected and deleted: area bounds (per piece they refuse beech's 10- to 40-triangle leaf levels that the plant
    passes with: 2.3 to 3.1 M triangles), per-direction bounds (same, 1.3 to 2.6 M), coverage calibration
    (moves the generated plants' area the wrong way). Kept: the IoU floor alone (`Acceptance::DEFAULT`; beech
    399 k, 16/16).
  - Generator changed so its pieces simplify as scanned ones do: leaves and heather's scales flat (no fold about
    the midrib: in-plane simplification then scales coverage alike from every direction, as beech's flat leaves do);
    a needle is one tapering blade (2 triangles, no level below it) instead of crossed blades; needle density raised
    to hold the leaf area index (spruce 320 -> 440 a metre, pine 520 -> 880). Presets in `species_flat\`;
    generator tests pass.
- **Flat presets (`study16_flat_*`, hand-over, IoU floor):** unthinned, pine, birch, heather 16/16, spruce 15/16, oak
  0/16 (area +2.2%: its lobed leaf still goes 32 -> 1 triangle grown 1.81x; a stricter IoU slack of -0.02 or -0.05
  keeps the same levels, `study17_*`). Unthinned without acceptance every generated species fails: acceptance is
  needed. With the defaults, pine 16/16 (363 k), spruce 8/16, birch, oak, heather 0 to 2/16.
- **Tube widening was drawn too narrow (fixed):** the CPU widened a tube by a normal offset of
  `tube_radius x (w - 1)`, but `tube_radius` is the area radius and a three-sided twig's rings reach 1.21x further,
  so a twig widened 8x drew about 15% too narrow. `PieceShape::offset_radius` (L0's area over the rate its area
  grows along its normals; derived at cook and in `from_asset`, not stored) now sets the offset, and the level error
  of a widened level uses it. The GPU path scales the cross-section about the axis by `w` and was already exact. With
  correct widening, 8x twigs overshoot where they overlap: beech 16/16 -> 3/16 (area +1.7%, `study19_offset`), so the
  old beech pass at 8x leaned on the narrow drawing.
- **Twig widen cap 8 -> 4 (`Tuning::DEFAULT.max_twig_widen`, project setting `clade.max_twig_widen` reads it;
  `study21_twig`):** beech 16/16 at 563 k (was 399 k at 8x drawn narrow; 348 k in M2), hazel 16/16, pine 16/16,
  birch 15/16; spruce 5/16 (+2.3%), heather 3/16 (+1.3%), oak 0/16 (its base fails). Cap 6: beech 5/16.
- **Rejected and deleted: overlap-aware survivor enlargement** (`study20_overlap`, `study21_twig` "ovt"): survivors
  scaled to keep the expected covered fraction of a pixel, `1 - (1 - a)^(1/d)`, assuming independently placed
  pieces. Plant pieces cluster, so it overcorrects: beech area 0.938 (leaves and twigs), birch 0.898, heather 0.903;
  twigs alone: beech 12/16 (0.998) but pine 16/16 -> 6/16, birch 13/16 -> 0/16.
- **Re-gate, current defaults (IoU floor with mid-pixel grid, offset radius, twig widen 4; `study22_regate`, sheets
  `<species>_<dist>pct_<config>-full-diffx4.png` there). Cameras within the floor, defaults (triangles):**

  | Species | hand-over | 50% | 25% | unthinned (hand-over) |
  |---|---|---|---|---|
  | beech_B | 16/16 (640 k) | 16/16 (1.51 M) | 16/16 (2.35 M) | 16/16 |
  | hazel_B | 16/16 (296 k) | 16/16 | 16/16 | 16/16 |
  | pine | 16/16 (364 k) | 16/16 | 16/16 | 16/16 |
  | spruce | 7/16 (1.36 M, area +1.7%) | 16/16 | 16/16 | 15/16 |
  | birch | 14/16 (52 k) | 16/16 | 10/16 (colour p99) | 16/16 |
  | heather | 2/16 (80 k, IoU) | 16/16 | 16/16 | 16/16 |
  | oak | 0/16 (area +5.0%) | 16/16 | 16/16 | 0/16 (area +2.2%) |

  The grid-phase change alone moved beech's hand-over from 563 k to 640 k (more leaf levels refused). Beech costs
  640 k against M2's 348 k: the price of drawing widened twigs at their true width. Not yet wired into the bench
  level: oak, heather and spruce do not pass at hand-over.
- **Budget recovered: per-plant enlargement exponents (cook revision 3, `.clade` version 2).** Beech's 640 k was
  all tubes (177 k -> 434 k; leaves 145 k throughout): the twig cap 8 -> 4 added about 160 k, and the floor's grid
  phase about 95 k, because the earlier floor was lenient on thin tubes (a bug the 338 k leaned on). Beech at
  hand-over, defaults otherwise (`study23_budget`, `study23_slack_*`, `study25_gamma_*`, `study26_w16`):

  | Twig cap | Twig exponent | Triangles | Cameras (100% / 50% / 25%) |
  |---|---|---|---|
  | 4 | 1 | 640 k | 16 / 16 / 16 |
  | 6 | 1 | 499 k | 9 |
  | 8 | 1 | 431 k | 4 |
  | 8 | 0.95 / 0.9 / 0.85 | 431 k | 15 / 16 / 15 |
  | 16 | 1 | 347 k | 3 / 16 / 16 |
  | 16 | 0.9 | **347 k** | **16 / 16 / 16** |
  | 16 | 0.85 / 0.8 | 347 k | 15 / 12 |

  No help: twig width threshold 1.5 or 2 px and length limit 64 or 128 px (636 k to 639 k; 2 to 16 cameras), the
  acceptance's IoU slack 0.005 to 0.02 (634 k to 629 k). The exponent is per plant: at cap 16, pine passes 14/16 at 1
  and 13/16 at 0.9; birch 8/16 at 1 and 0/16 at 0.9 (its area is already low); hazel 16/16 either way; leaf exponents
  on spruce 0.95/0.9/0.85: 12/6/5 of 16; heather 0/16 at any (its failure is not area). A grow bound on leaf levels
  (1.2) passes oak 16/16 at 158 k but costs beech +380 k of leaves: not global.
- **Built (superseded by version 3 below):** `PieceKind::exponents` (leaves, twigs): a survivor's area-keeping enlargement raised to the plant's
  exponent; exactly 1 skips the power (bit for bit the rule before, tested against a copy of it). WGSL twin:
  `MpPieceKind.exponents` (two half floats, leaves low, a half of 0 is 1), `mp_exponents`; `decide_gpu` runs half its
  cases at exponents other than 1. `Clade::exponents` in the header's fourth word (`pack_exponents`), version 2
  (a version-1 file is refused by `decode` and stale to `peek`, so the preparer cooks it again), on a 1/256 grid in
  0.5..1.5 (`validate` refuses others). `helio_clade_build::exponents::solve`: 8 views at the hand-over (yaws 0,
  90, 180, 270 at pitches 0 and -30), the central 384 px of the gate's 768 px image (same eye and pixels a unit:
  a first solve at 256 px saw the plant at a third of its gate size, thinned it far more and returned exponents too
  low, beech 0.85 and 13/16, `study27`), 2x2 samples, 8 temporal frames, opaque materials; cook time 6 to 93 s
  (spruce); twigs bisected with
  leaves unthinned, then leaves; 8 halvings each, deterministic (the cooked bytes are compared in
  `the_cooked_file_is_the_measured_plant`). Twig cap default 16 (`Tuning::DEFAULT.max_twig_widen`).
- **Rejected and deleted (this pass):** study knobs `overlap_aware` and `gamma` on `Thinning` (replaced by the cooked
  exponents); a global grow bound on leaf levels (`Acceptance::max_grow` kept as a study key, default off).
- **Re-gate with solved exponents (`clade_m2/study28_exponents`, sheets there), defaults, cameras within the floor
  (triangles at hand-over); solved exponents (leaves, twigs):**

  | Species | exponents | hand-over | 50% | 25% | was (cap 4, `study22`) |
  |---|---|---|---|---|---|
  | beech_B | 0.99, 0.90 | **16 (347 k)** | 16 | 16 | 16 (640 k), 16, 16 |
  | hazel_B | 1.00, 0.77 | 16 (289 k) | 16 | 16 | 16, 16, 16 |
  | pine | 1.00, 0.96 | 15 (359 k) | 15 | 16 | 16, 16, 16 |
  | spruce | 1.00, 0.89 | 1 (1.32 M) | 5 | 0 | 7, 16, 16 |
  | birch | 1.01, 1.01 | 12 (39 k) | 9 | 0 | 14, 16, 10 |
  | heather | 1.02, 0.96 | 2 (79 k) | 16 | 16 | 2, 16, 16 |
  | oak | 0.93, 0.77 | 1 (55 k) | 16 | 16 | 0, 16, 16 |

  Every plant's area is now within 0.5% at every distance (it was the failing measure before); what still fails is
  IoU, colour and p99 (spruce IoU 0.91, birch colour 6 to 7.5 and p99 31 to 36, heather IoU 0.90, oak IoU 0.85 at the
  hand-over). Spruce and birch lost cameras from cap 4 to 16: wider survivors at the right total area still place
  coverage and colour unlike the full plant (bark colour spread over more pixels). Not area: next is per-plant
  twig cap or a colour-aware rule, and heather's and oak's IoU diagnosed separately.
- **Twig cap per plant (`clade_m2/study29_cap`, also the harness check after the Clade rename):** cameras at
  100 / 50 / 25%, solved exponents unless noted:

  | Plant | cap 16 | cap 8 | cap 4 | cap 4, twig exponent 1 |
  |---|---|---|---|---|
  | beech | 16 / 16 / 16 (347 k) | 15 / 16 / 16 (431 k) | 16 / 16 / 16 (640 k) | 16 / 16 / 16 |
  | hazel | 16 / 16 / 16 (289 k) | same | same (296 k) | same |
  | spruce | 1 / 5 / 0 (1.32 M) | 3 / 4 / 0 | 6 / 2 / 0 (1.36 M) | **7 / 16 / 16** |
  | birch | 12 / 9 / 0 (39 k) | 15 / 11 / 0 | **16 / 16 / 10** (52 k) | 16 / 16 / 10 |

  - Birch: widened twigs move its white bark's colour into more pixels; a cap of 4 fixes the hand-over and 50% at
    13 k more triangles. Spruce: the exponent solved at the hand-over (0.89) undershoots nearer (area 0.98 at 50%
    and 25%): one exponent from hand-over views does not hold at every distance for it; solved over the three
    distances it would be nearer 1. Remaining hand-over failures are colour and p99 just over the floor (spruce
    colour 3.21 vs 3.16, heather p99 26.2 vs 24.9) and oak's IoU by 0.0001 at one camera: thinning noise on
    high-contrast plants, not area.
  - **Foliage thinning strength (`clade_m2/study30_thin`, hand-over):** `min_part_px` 2 (default) vs 1.5: oak 1/16
    (55 k) -> **16/16 (82 k)**; heather 2/16 (79 k) -> **15/16 (110 k)**; spruce unchanged 1/16 (its needles are not
    thinned at the hand-over; its failures are the twigs: cap 4 with exponent 1 gives 7/16). `max_boost` 2 instead
    of 3 does not help (oak 2/16, heather 2/16). Default left at 2 pending the coordinator; a per-plant value chosen
    by the cook (as the twig cap) would pass both inside the budget.
- **Built (format version 3, cook revision 3): the cook chooses per plant** (`helio_clade_build::plant_tuning`,
  replacing `exponents.rs`), stored as `Clade::tuning` (`thinning::PlantTuning`) in the header's fourth word
  (`PlantTuning::word`, integers only: leaf and twig exponent codes in bits 0-8 and 9-17, each its 1/256 grid index
  XOR 128 so 1 codes as 0; twig cap code in 18-19 for 4, 8, 16; thinning size code in 20-22 for 2, 1.75, 1.5,
  1.25; 0 is `PlantTuning::NONE`, the settings alone, bit for bit the rule before). Versions 1 and 2 are refused
  and cooked again. WGSL: `MpPieceKind.plant`, `mp_exponents`, `mp_twig_cap`, `mp_part_px` (`mp_half` deleted).
  The settings stay global overrides: the cap used is `min(max_twig_widen, twig_cap)`, the thinning size
  `min_part_px x part_px / 2`. VG passes the word as `ComposedPart.exponents` (`Clade::kind_word`). The choice:
  1. twig cap: the smallest of 4, 8, 16 whose hand-over triangles fit 364 k or are within 5% of cap 16's;
  2. exponents: twigs then leaves bisected so thinned coverage matches full, summed over the 8 hand-over views
     and 4 views each at 50% and 25% (yaws 0 and 180 at pitch 0, 90 and 270 at -30; 4 temporal frames);
  3. thinning size: the largest of 2, 1.75, 1.5, 1.25 at which all 8 hand-over views are within the gate's floor
     (`fidelity::within_floor`, `quarter_pixel_moved`, moved from the harness: one owner) and the triangles fit
     364 k, the leaf exponent solved again at each; if none, the one with the most views within the floor.
  Materials in the cook's views: the source's base colours, untextured.
  Verified: format unit tests, `decide_gpu` (random exponents, caps and sizes) and `thinning_gpu`; vg-cull,
  vg-raster and vg-shade shader validation and GPU tests; vg-format; build unit tests 20/20; 4090 smoke start
  (pulsar-1 with v3, bench Clade level, no pipeline error).
- **Re-gate with the cook's choice (`clade_m2/study34_v3_mean`, sheets there), cameras within the floor at
  100 / 50 / 25% (triangles at the hand-over); cook time before (study28) -> now:**

  | Species | exponents (leaf, twig) | cap | size | 100% | 50% | 25% | cook s |
  |---|---|---|---|---|---|---|---|
  | beech_B | 0.992, 0.914 | 16 | 1.75 | **16 (363 k)** | 16 | 16 | 29.5 -> 98.5 |
  | hazel_B | 1.0, 0.598 | 4 | 2 | **16 (296 k)** | 16 | 16 | 7.8 -> 12.8 |
  | pine | 1.0, 1.047 | 4 | 2 | **16 (364 k)** | 16 | 16 | 28.0 -> 38.8 |
  | oak | 0.945, 0.672 | 4 | 1.5 | **16 (95 k)** | 16 | 16 | 8.8 -> 31.1 |
  | birch | 1.008, 1.043 | 4 | 2 | **16 (52 k)** | 16 | 12 | 6.3 -> 14.2 |
  | heather | 1.008, 0.949 | 4 | 1.5 | 15 (111 k) | 16 | 16 | 8.3 -> 34.9 |
  | spruce | 1.0, 0.969 | 4 | 2 | 10 (1.36 M) | 15 | 16 | 93 -> 229 |

  The first v3 run (`study31_v3`) summed covered pixels over all views: the near views, with many more pixels,
  set the exponents and left the hand-over under-covered (heather twig exponent 0.80, area 0.97, 0/16 at every
  size, `study32_heather_part`; 0.957 gives 15/16 at size 1.5, `study33_heather_twig`). The solve now takes the
  mean of each view's ratio. Spruce: its needles saturate at `max_boost` 3 (density floor 1/9: 11.7 M / 9 = 1.3 M
  leaf triangles at every distance), over budget at any cap or size.
- **Spruce's needle budget (`study35_spruce_boost`, `study36_spruce_b6`, harness overrides only):**

  | `max_boost` | hand-over tris | 100% | 50% | 25% | hand-over area (worst) |
  |---|---|---|---|---|---|
  | 3 (default) | 1.36 M | 10 | 15 | 16 | 1.008 (0.031) |
  | 4 | 797 k | 8 | 16 | 16 | 1.009 (0.032) |
  | 6 | 390 k | 6 | 14 | 16 | 1.019 (0.042) |
  | 6, leaf exponent 0.969 | 390 k | 11 | 13 | - | 1.002 (0.027) |
  | 8 | 248 k | 0 | 9 | 16 | 1.033 (0.056) |

  A larger boost meets the budget near 6 (390 k), and a leaf exponent brings the mean area back, but the worst
  camera stays 2 to 4% off at every exponent. A needle is one flat blade widened across its axis, so its
  widened area depends on whether the view sees it face-on or edge-on. No exponent fixes that. Options, not
  built:
  - a per-plant `max_boost` in the plant word (a format and WGSL change, passes about 11/16);
  - needles that read alike from every side (a generator change, at least 3 triangles a needle);
  - spruce handed to impostors nearer than the other species.
- **Three-sided needles (`study37_spike`, rejected, generator change reverted):** each needle a spike of three
  triangles, base side the needle width. The generator keeps the leaf area index, so spruce has fewer twigs
  (8.2 M triangles in full instead of 13.0 M). It gates worse:
  - spruce unthinned with levels: 11 / 12 / 13 of 16; thinned: 0 / 4 / 8 at 877 k;
  - pine: 15 / 16 / 14, against 16 / 16 / 16 with blades.
  A spike has no coarser level that keeps its outline, and its thinned survivors still read differently by
  direction.
- **Handing spruce to impostors nearer does not meet the per-plant budget.** Its leaf triangles are at the
  thinning floor (1/9) from 25% to 100% of the hand-over: 1.30 M, 1.30 M and 1.33 M. A nearer hand-over cuts how
  many spruces draw as Clade at once, not what one costs. The hand-over is 8.7 sphere radii, about 131 m for
  spruce (29 m tall). No per-instance impostor cost is measured; the impostor band added 0.4 to 0.7 ms in the
  forest run (`MESH_IMPOSTOR_PLAN.md`).
- **Needle aggregates (rejected; generator option and cook levels deleted, generator output byte-identical
  again):** each shoot's needles merged into one foliage mesh. The cook levels kept `n / 2^k` needles in rank
  order, each widened across its axis to keep L0's area: stochastic pruning baked into levels, in the existing
  format, with the widened needles as appended vertices. Spruce, cameras at 100 / 50 / 25 (hand-over triangles):

  | Variant | Hand-over | 100% | 50% | 25% | 25% triangles |
  |---|---|---|---|---|---|
  | blades, one piece a needle (current) | 1.36 M | 10 | 15 | 16 | 1.40 M |
  | merged blades, level error Hausdorff (`study40_shoot`, `study42_shoot_deep`) | 1.42 M | 9 | 16 | 13 | 9.02 M |
  | merged blades, error = widening displacement (`study41_shoot_moved`) | 2.23 M | 10 | 15 | 13 | 7.18 M |
  | merged three-sided needles (`study43_spike_shoot`) | 828 k | 1 | 4 | 8 | 5.78 M |

  - The acceptance rejects every level of fewer than 12 to 17 needles of a shoot's 178 to 258: few needles widened
    8 to 16 times do not cover what the shoot covers from every direction.
  - A shoot as one piece also loses per-needle thinning near the camera (9 M at 25%).
  - With merged shoots, pine is 454 k, over budget.
  - Spruce's needle budget stayed open here; see the exception recorded 2026-12-25 below.
- **Spruce's budget exception (recorded 2026-12-25, Plugin_PlantSpecies #8).** `plant_fidelity.rs::m2_budget_study`
  on main, gate configuration (`default:pe=0.5,thin=2,boost=3,twig=1,twiglen=32,widen=16,temporal=1`), 16
  cameras a distance, triangles at the hand-over against the 364 k average:

  | Plant | triangles | 100% | 50% | 25% |
  |---|---|---|---|---|
  | beech_B | 292,710 | 16/16 | 16/16 | 16/16 |
  | spruce_A, no override (the preset) | 698,688 | 16/16 | 12/16 | 3/16 |
  | spruce_A, `max_boost` 4 in `.plantedit` | 414,531 | 16/16 | 12/16 | 3/16 |

  No setting tried passes 16/16 at the hand-over within 364 k (measured earlier the same day: `max_boost` 4 with a
  twig cap of 16, 15/16 at 394 k; `max_boost` 6, 8/16 at 211 k). **Spruce is therefore an exception to the
  per-plant average**: 1.9 times it as the preset stands, 1.14 times with `max_boost` 4, which draws fewer
  triangles for the same camera counts and stays off by default. The counts are the CPU harness's and its
  configuration rotates thinned leaves each frame (`clade.temporal` is off in the editor); no on-screen check
  and no GPU cost. A generator with fewer needle shoots would end the exception and changes the look. Beech is
  within the budget.
- **The bench level's other trees (`study44_aspen_alder`, `study45_split_mixed`, sheets there).** Sources written
  with the bench tool (`usd_inst plantsrc`, as beech_B and hazel_B) into `clade_m1\src` and beside each mesh in
  the bench project. Cameras at 100 / 50 / 25 (hand-over triangles):

  | Plant | exponents (leaf, twig) | cap | size | 100% | 50% | 25% | cook s |
  |---|---|---|---|---|---|---|---|
  | aspen_A | 0.953, 0.781 | 4 | 2 | **16 (114 k)** | 16 | 16 | 20 |
  | aspen_B | 1.008, 0.730 | 4 | 2 | **16 (80 k)** | 16 | 16 | 13 |
  | alder_C, before the split | 1.0, 0.5 | 4 | 2 | 16 (2.56 M) | 15 | 16 | 105 |
  | alder_C | 0.785, 0.5 | 4 | 2 | **16 (121 k)** | 16 | 16 | 54 |
  | beech_A (`study46_beech_A`) | 0.988, 0.926 | 16 | 1.75 | **16 (344 k)** | 16 | 16 | 105 |

  - alder_C's three branch meshes hold bark and leaves in one mesh (200 to 290 k triangles each, placed 325 times),
    so the cook kept each as one piece: no leaf was thinned and no twig widened.
  - The cook now splits a mesh of both roles by role into connected pieces: bark as tubes, each leaf its own
    piece (`split_by_role`).
  - Beech and aspen have no such mesh: unchanged (bit for bit in the gate).
  - Cook revision 4 covers this and the exponent mean; no file of revision 4 had been written before.
  - beech_A (652 placements, 46.1 M triangles drawn at full detail) cooks in 105 s in the harness. A
    cook on open must stay off the frame thread; the editor check measures it.
- **Editor check of the six bench species (`clade_m2\editor\species01`, pulsar-1 build of 22:19,
  `forest_ref_layout_clade.level`, script `tools_species/species.js`).**
  - Cook on open, on the preparation thread, one at a time: aspen_A 24.3 s, aspen_B 13.6 s, hazel_B
    12.9 s, beech_A 67.0 s, beech_B 107.7 s, alder_C 79.8 s. No frame waits on a cook.
  - Landing (the plant reaching the renderer) is not cheap. alder_C: one 3.0 s frame, the masked VG raster
    and six shade bins compiled on the frame thread. The others: 1 to 3 s of 50 to 83 ms frames, encoding
    and encoder finish several times heavier, the pass not yet named by a span. Owner: the M3 writer
    (compile on a worker, draw classic until ready; spans for the rest).
  - GPU per frame, focused, one viewport, 4 readings (classic A / Clade B): floor 16.5 / 15.4 ms (classic
    pass 3.0 -> 1.74 ms, Clade passes 0.89 ms); canopy 11.6 / 11.0 ms (Clade passes 0.17 ms). A budget
    change rebuilds the whole render pipeline, so no-budget readings are not used.
  - **Blocker: near plants drawn by Clade show no trunk or branches, only leaves**, for every species, with
    or without the budget and with thinning off. The CPU gate draws the same cooked plants with their bark,
    so the loss is between the cooked plant and the GPU draw. Handed to the M3 writer.
  - The plant sources' albedo paths resolved only from `clade_m1\src`, not beside the mesh. The editor never
    reads them. The writer (`usd_inst plantsrc`, bench `tools/clade`) is changed to store the path relative to
    its output and refuse a missing texture; not yet built, and the six installed sources not yet rewritten.
  - The trunk loss is on the GPU draw side: the CPU cut on beech_B and hazel_B selects every bark cluster
    with no holes (M3 writer's finding).
- **The Clade A/B suite (built, not yet run).** It answers whether Clade can be told from the classic mesh at
  any angle and distance, still or moving, and whether it costs more. It is headless and cheap: the real
  `HelioRenderer` in one process, with the same build selection as the bench's `run.sh`. Its files are bench
  data, not repository: `bench\clade_ab.rs`, `bench\clade_ab.sh`, `bench\tools\clade\{make_gate.js,gate.json}`.
  - **Command:** `sh bench/clade_ab.sh <tag> [species,...]`. It takes the GPU lock queue and writes
    `bench\results\clade_ab\<tag>\`:
    - `report.md`: per species, a matrix of distance x elevation (look failures / cost failures / poses), a
      cost table per distance, still-flicker failures, pops, and the six worst poses as `worst_*.png`
      (A | B | |A - B| x 4).
    - `results.json` and `pop_*.png`.
  - **Switches:** `CLADE_AB_QUICK=1` is the iteration tier (8 azimuths, 7 distances, no turns).
    `CLADE_AB_TSR=off` judges without the temporal path. The default is the project's TSR, balanced at render
    scale 0.75, which is what the player sees; both are run.
  - **Scene:** `scene\clade_gate.level` holds one plant per species at its median scale, on a real ground spot,
    300 m apart, with shrubs and ground cover emptied. The tree layer has three modes:
    - A: `virtual_geometry` off, the classic mesh.
    - B: on, Clade.
    - C: the layer off; the background gives each plant's pixel mask.
  - **Poses:** 16 azimuths x 3 elevations: up from eye height at the crown, level with it, and down from 45
    degrees. Added to these are straight down at 4 yaws and straight up from under the crown at 3 offsets x 4
    yaws. Distances run 1 m to 80 m plus hand-over - 5 m, hand-over, hand-over + 5 m, 1.5 x and 2 x hand-over,
    up to 3 x hand-over. The frame is 1440 x 1440: the hand-over depends only on the height, so this is the
    3440 x 1440 window's case at 40% of the pixels.
  - **Hand-over:** computed as the engine computes it (`stored_cull.wgsl`, `representation.wgsl`):
    `max(reach, 4) x cot(fov / 2) x view height / switch_pixels`, with `reach = max(radius, height / 2)`. Whether
    the graph's view height is the internal (x 0.75) or the output height is checked by the first run; the
    moving tests run past both.
  - **Per pose:**
    - coverage IoU;
    - B's coverage over A's;
    - colour: mean |A - B| over the union;
    - edge: pixels covered by one only, over A's outline length (silhouette error in pixels);
    - GPU ms of the frame for A and B (median of the settle's last 8 frames).
  - **Still:** 32 frames at a fixed camera (level and up, per distance). Flicker is the plant's pixels whose
    temporal deviation in B is over 4 and over twice A's.
  - **Moving:** consecutive frames with no settle. A dolly runs 1 m to 3 x hand-over at 1.5% a frame; turns of
    1 degree a frame run at 5 m, 20 m, hand-over - 5 m and + 5 m. A pop is the share of the plant's pixels
    changing by over 24 in B and not in A.
  - **Thresholds:** `max(3 x the A/A floor's 95th percentile, a minimum)`. The floor is A rendered again after B
    at 8 poses per distance. The minimums are settings with quality-first defaults:
    - `CLADE_AB_MIN_IOU_LOSS` 0.02
    - `CLADE_AB_MIN_COLOUR` 3
    - `CLADE_AB_MIN_EDGE` 0.5 px
    - `CLADE_AB_MIN_COVER` 0.03
    - `CLADE_AB_MIN_FLICKER` 0.002
    - `CLADE_AB_MIN_POP` 0.01
    - `CLADE_AB_MIN_COST_MS` 0.05

    A pose fails when B is visibly different or costs more than A.
  - **Not a render regression case** (`RENDER_REGRESSION.md`): the scanned trees cannot live in a plugin
    repository, and that suite copies in-repository folders.
  - **Checks:** once a species passes, one pose is confirmed in the editor, so the headless result is known to
    match it. Every failure goes to the M3 writer with its pose and sheet.
  - **Scoring:** the canonical verdict is `node bench/tools/clade/rescore.js <run folder>`, which writes
    `verdict.md` and `verdict.json`.
    - A pose is judged only where the classic plant covers at least 0.5% of the frame.
    - Thresholds come per class, `under` and the orbit: looking straight up through the crown has an A/A colour
      noise of about 11, against about 1 for the other poses.
  - **Harness faults found and fixed by its own checks:**
    - A plain world insert skipped the class's `property_written` hook (A and B were the same mode). The harness
      now uses `pulsar_world_registry::values::set_world_component_property`.
    - The background mode now uses the editor's component toggle (`attachments::set_enabled`).
    - Each switch to B now waits for Clade to land again: leaving B lets the geometry go.
    - Headless, nothing waited for the stored impostor atlases, so past the dissolve both modes drew nothing.
      Warm-up now waits for them.
    - Each mode is asserted from the renderer's counters.
  - **First valid result (`clade_ab\cal_q`, beech_B, quick tier, TSR balanced at 0.75, 1440 x 1440, RTX 4090,
    3.5 min; includes the M3 writer's cut at `pixel_error`): FAIL.**
    - Every pose with the plant in view fails on look, and 106 of 208 poses fail on cost.
    - Leaf shading: Clade's leaves are bright, flat yellow-green against classic's darker, varied leaves. The
      colour difference is 18-30 / 255 from 2 m to 40 m, against an A/A floor of 0.6-2.2. Leaf and branch
      positions match, so the shading differs, not the selection.
    - Coverage looking up is 1.23-1.38 x classic. (First read as too many fine twigs against the sky; corrected
      2026-12-11: the excess is tied to one-sided leaf materials, not to the thinning. With the same plant and
      two-sided leaf graphs the ratio is 1.01-1.04 (TSR off, frozen animation, `clade_ab\vbfix_2s`); with
      one-sided ones 1.18-1.35 (`clade_ab\wide_1s`, and the before-fix control `clade_ab\control_onesided_beechB`).
      **Cause under investigation.** The masked raster bins already honour each material's sidedness, so "Clade
      draws both sides" is not established; the candidates are a leaf section landing in an opaque bin, a
      composed part mapping to the wrong material row, a mirrored placement's winding, and the dense or tile tier
      skipping the facing test. No thinning change.)
    - Cost of the one tree: +2.5 to +5.0 ms per frame at 2-20 m (classic frame about 7 ms) and +1.0-1.5 ms at
      40 m. With no tree in view the overhead is +0.3-0.6 ms.
    - Still-camera shimmer after the temporal path: 34-41% of the plant's pixels looking up (classic 3-6%), and
      28-38% level at 20 m and 40 m.
    - One dolly pop over the threshold inside the dissolve. The far side was not yet measured (atlases), so it
      is re-run.
    - Sheets: `cal_q\pose_beech_B_{level,down,under1}_*.png`. All failures went to the M3 writer.
    - **Caveat:** this run used the schema defaults, not the project's settings. The harness did not load
      `.pulsar/project/*.toml`, so it ran at render scale 1 with GI on. The editor's order (register, activate,
      `ProjectSettings::load_all`) is now the harness default, with `CLADE_AB_DEFAULTS=1` keeping the defaults
      for an A/B. In that run Clade drew bark (2.0-2.6 x classic's bark-coloured pixels), while the M3 writer's
      editor on the same level shows none. Re-run as `q3` (project settings), `q3_raw` (TSR off) and `q3_def`
      (defaults); each run saves Clade's debug views 116 and 33.
  - **Invalid for cost and far poses (2026-12-11): `cal_q`, `q3`, `q3_raw`.** The harness asked for the engine's
    required device features only, so no `TEXTURE_COMPRESSION_BC`: textures were RGBA8 and the compressed
    impostor atlases failed to load. The device now also asks for BC where the adapter has it (the adapter line
    prints `BC true`).
  - **Split mode (the default since 2026-12-11).** Toggling the layer inside one process measured the toggle as
    well as Clade (below). Each mode now runs in its own process with the layer set before the first frame and
    never changed: `C`, `A`, `B`, then `A2`, a second classic process. Frames go to `frames\<mode>\`, a GPU-free
    scoring process compares them, and the A/A floor is `A` against `A2` at every pose, so it includes the
    process-to-process noise. B waits for its first landing, then settles 120 frames after its debug views. A
    near pose where B drew no composed instance fails as `no_clade`. `CLADE_AB_ONE_PROCESS=1` and
    `CLADE_AB_PROBE_TOGGLE=1` keep the old single process (the probe prints the landing per switch sequence).
  - **Re-landing after a toggle (found by the suite, fixed 2026-12-11).** With the layer turned off and on, a
    plant's new holder (`ComposedHolder::of`) asked `asset_preparation` first and loaded the stored plant only
    once the ticket answered. That thread is one FIFO queue shared with impostor atlas bakes, so while atlases
    baked (once, after the graph change) Clade waited minutes behind them and the classic fallback drew. Now
    the stored composed plant is loaded first (current: `clade_prepare::current_composed`, the same source hash
    and cooks the preparer checks), and only a plant with nothing current is prepared, once. The preparer is a
    field of the holder, so the unit tests in `owned_composed_host.rs` give a held load a preparer that panics if
    asked (`a_current_plant_lands_without_waiting_for_preparation`, `a_missing_plant_is_prepared_once`).
    **Logged, not built:** one shared FIFO preparation thread means Clade still waits behind impostor bakes
    whenever a plant really needs preparing; a priority lane (or a second worker) for small cooks is worth doing
    later.
- **Birch's twigs (`study38_birch_twig`, `study39_twig075`):** at 25% birch passes 16/16/16 with `min_twig_px` 0.75
  (52.3 k at the hand-over), 0.5, or `max_twig_len_px` 16 or 8. 0.75 costs the others nothing except beech: 363 k
  -> 391 k at the hand-over, over the budget. So the value is per plant (`PlantTuning::twig_px`, plant word bits
  23-24: 0 the setting alone, then 1, 0.75, 0.5; it scales the global `min_twig_px`, read by `mp_twig_px` in the
  cull, the CPU twin and the cook's merged-level comparison). It can be set by hand, `"overrides":
  {"twig_px": 0.75}` in `<name>.plantedit` (part of the cook key). **The cook chooses it too** (cook revision 10,
  `plant_tuning`, step 4): where one of its four 25% views fails at the setting's width, the largest of 0.75 and
  0.5 that passes all four, loses no hand-over or 50% view and fits the budget; otherwise the setting alone. The
  cook measures 4 views at 25% with the source's base colours, not the harness's 16, so whether it picks 0.75
  for birch is not verified (not built or run).
- **Still failing, causes:** spruce (budget, above); birch at 25% without its `twig_px` (4 of 16 cameras, above); heather at
  one hand-over camera.
- `Tuning::DEFAULT` and `Tuning::to_gpu` (the `MpTuning` row) in `helio_clade_format::thinning`, asked for by the
  M3 writer; `Thinning::DEFAULT` and `DEFAULT_PIXEL_ERROR` read from it (one owner). `cook::drawn_positions` and
  `cook::principal_axis` are public (the M3 part-chain cook bakes drawn positions through them).

#### Generator changes for the species gate (not yet re-measured)

The numbers above predate the closed skeleton, cook revisions 5 to 9 (outline, merged and whole-plant levels) and
these changes, so no species' current standing is known until the harness is run again.

- Spruce's needle is one triangle of the blade's area (base 1.3 widths, same length, same plane), so needle
  triangles halve: about 13.0 M drawn in full becomes about 7.2 M, and the hand-over's 1.36 M about 0.71 M
  (computed, still over the 364 k budget). Pine keeps the two-triangle blade.
- Birch's species states `twig_px` 0.75, which saving writes to `<name>.plantedit` (the harness equivalent is the
  config key `twig=0.75`; `m2_budget_study` reads no edit layer).
- Oak's mesh has no lobes: 4.5 lobes sampled at 8 segments alias to one waist at mid-length. Its texture draws
  the same outline. Not changed (a visible change that needs more triangles).

#### M3 slice (2026-12-10, third session, afternoon): the piece decision, one rule on CPU and GPU

- `helio_clade_format::thinning::decide` (with `pixel_error_of` and `thin`) is now **the** per-piece rule: level
  by projected error (fewest triangles, first of equals, level 0 when none), foliage thinning by projected size
  (needles across their axis), tube thinning by projected width, all with the rotated rank. Its inputs are plain
  rows (`PieceLevel`, `PieceKind`, `Tuning`), the shape a GPU row table holds. `helio_clade_build::cook::choose`
  calls it (the study numbers are unchanged), so the CPU twin and the GPU share one owner.
- The GPU twin: `MpTuning`, `MpPieceKind`, `mp_pixel_error`, `mp_thin` in `THINNING_WGSL`; a cull walks a piece's
  levels with the same comparison. `tests/decide_gpu.rs` runs 20,000 random pieces (tubes, needles, leaves, bark,
  mixed; 1 to 6 levels; three tunings; temporal and static) on the software adapter against `decide`: levels and
  `across` identical, scale and widening within 1e-5, **0 survival flips** (3,429 cases thinned).
- **Where the GPU path stands, and why it is not built in this session.** Step 0 makes the VG compute raster the
  route. Read for it: `vg_cull.wgsl` emits `visible: array<vec2<u32>>` = (instance, cluster) and the raster reads
  the instance's transform from the scene join's `static_objects` row (`load_inst`); instances come from one
  derivation (`virtual_geometry_instances.rs`, 16-byte `GpuVgInstance` per VG-active static mesh) and are found
  through the per-frame global instance BVH (`vg-bvh`). A Clade piece has no `static_objects` row and its
  transform is a composition (plant x placement x piece). Two designs:
  1. **Generated instances:** a Clade expansion pass runs `decide` per near plant's pieces and writes, for each
     surviving (piece, level), a transform row and a `GpuVgInstance`-shaped row into per-frame buffers the VG
     instance table is extended with; `vg-bvh` builds over them. Simple for `vg-cull`, but the surviving pieces
     (about 30 k a beech at the hand-over, 22 plants: 0.7 M rows) rebuild the instance BVH every frame.
  2. **Assembly jobs in the traversal (the plan's, research T2):** one VG instance per near plant; the traversal
     gains a job level `{plant, placement}` that composes the placement, runs `decide` for the placement's pieces
     and pushes `{plant, piece}` jobs into the chosen level's cluster hierarchy; `visible` entries carry a piece
     slot whose composed transform the cull writes once per frame into a transform buffer the raster reads instead
     of `static_objects`. No per-frame BVH of pieces; one more job kind and one more transform source in
     `vg-cull`, `vg-raster` and `vg-shade`.
  **Decided (coordinator, relaying the review):** design 1 in a stable form, named generically ("composed"; no
  plant type in Helio or the VG crates):
  - `GpuVgInstance` gains `INST_COMPOSED`: `object_row` then indexes `vg_composed_objects` (the `StaticObjectRow`
    layout) instead of `static_objects`, through one WGSL accessor `vg_object_row` in `helio-vg-format`; every
    `objects[inst.object_row]` site of vg-cull, vg-bvh, vg-raster and vg-shade reads through it (flag clear: the
    same read as today, so non-composed output stays bit-identical).
  - Composed rows are **stable**: one per piece instance of each near plant, written when the near-plant set or a
    plant's level band changes, never every frame; the frame-rotated thinning is a per-frame survival test in
    vg-cull (the WGSL twin of `decide` on the composed entry), so a thinned piece is culled like an off-screen
    one. Per-frame motion (wind) goes only through the composed transform write, with BVH bounds padded by the
    plant's largest sway, so it never forces a rebuild.
  - Each `.clade` level is cooked to `.vgeo` by `helio-vg-build` and streamed by `vg-stream`.
  - **Rejected:** composed rows rebuilt every frame with the thinning applied on the CPU side of the expansion
    (the first proposal): the survivors change every frame, so the instance BVH would rebuild every frame.
  - Measure on an editor turn, interleaved: rebuild cost when the set changes, the per-frame transform write, the
    cull test; if over the +1.0 ms gate, assembly jobs (design 2) next.

  Work breakdown, none started: (a) the flag, accessor and `vg_composed_objects` binding in the four VG passes,
  with the VG tests and render regression showing non-composed output unchanged; (b) a composed-instance source
  seam in `helio_mesh_api` (offered like `ClassicSources`) that the VG instance derivation appends after its own
  rows; (c) the meshes' Clade host: `.clade` residency, per-(mesh, level) `.vgeo` cook through the preparer,
  the expansion pass writing composed rows for the near plants foliage lists (a `NEAR_PARTS` class in the stored
  cull); (d) the survival test in vg-cull; (e) the temporal pass's stochastic mask for thinned pieces; (f) the
  `clade` settings group with the defaults of M2 once (c) and (d) consume it; (g) the editor A/B.

  Design 2, assembly jobs, is the fallback. It changes the three VG passes' shared contract (the visible entry and the
  transform fetch), which other agents' VG and lighting work also edits; it is a phase of its own with the
  software-adapter gate "the traversal's (piece, level, thinned) set equals `decide` over the same view" and the
  in-editor +1.0 ms A/B. Nothing of it is started here.

#### M3 (2026-12-10, fourth session): composed instances in the VG passes (in progress)

Decisions after the slice (coordinator):

- **Composed rows are at placement granularity:** one row per (near plant x placement), about 743 a beech and about
  16 k for the bench's 22 beeches; bark and skeleton are one row a plant. Each prototype's level is one VG asset
  whose clusters never straddle pieces and carry their part index, so the per-piece decision runs per cluster in
  vg-cull (rank of the placement plus the piece, rotated as in `decide`). `clade.max_composed_rows` stays as a
  safety cap (default measured on the A/B).
  - **Rejected: one row per piece instance** (the slice's wording): about 30 k surviving pieces a beech, all
    pieces kept stable is 213 k a beech and 4.7 M rows for 22 beeches; at 240 B a row plus the BVH leaves that is
    about 1.2 GB and a 4.7 M-leaf instance BVH.
- **The enlargement is recomputed where it is used**, not stored: raster, shade and dense call the same
  `vg_composed_matrix` (helio-vg-format, from `mp_thin`) from the cluster's part row. A `vg_visible_deform` buffer
  would be written by the cull per visible cluster and read by three passes; recompute reads one 48-byte part row
  the passes already need for nothing else and costs one `mp_thin` per cluster per stage (vertex stages: per
  vertex in the hardware raster). Choice kept unless the A/B shows recompute slower (numbers there).
- Survival is decided only in the cull (rank and the frame's rotation); raster, shade and dense ask `mp_thin` with
  rank 0, unrotated (what it enlarges by does not depend on the rank), so the stages cannot disagree on survival.

Built (uncommitted, `plugins/vendor/meshes`):

- `helio-vg-format`: `INST_COMPOSED` (64); `GpuCluster::PART_SHIFT` (part index in `flags` bits 8..31,
  `part_index()`, WGSL `vg_cluster_part`); `object_row_wgsl` / `object_words_wgsl` (the one object-row accessor,
  typed rows or tagged words); module `composed`: `ComposedHeader` (48 B: `MpTuning`, frame, flags),
  `ComposedPart` (48 B: centre, radius, axis, tube radius, piece, kind, level widening), the row words a composed
  `StaticObjectRow` reuses (`first_index` = first part row of its asset, `index_count` = first rank), and
  `vg_composed.wgsl` (`vg_composed_survives`, `vg_composed_enlargement`, `vg_composed_matrix`,
  `vg_composed_normal`; the pixel size comes from the view-projection, so every pass can ask it). naga test.
- `helio_vg_format::VgInstanceSource::Registry::composed` (`VgRun::composed_parts`): a run's composed part table,
  `vg_foliage_composed_parts` for FOLIAGE, none for the portal run; the run's own object rows are its composed rows.
- `helio_mesh_api::owned_composed` (new contracts `OWNED_COMPOSED`, `OWNED_PLACEMENTS`, `OWNED_COMPOSED_PARTS`, WGSL
  `mesh_owned_composed`): what the host publishes of an owned mesh whose cooked plant is resident (its placements
  of prototype VG assets), what the stored VG pass expands (in progress).
- vg-cull (bindings 23, 24), vg-raster (group 0 bindings 7, 8),
  vg-shade (resolve 13/14, shade 15/16, debug 19/20), vg-dense non-ray-traced kernels (15, 16): every object read
  goes through the accessor; a stand-in is bound while nothing is published. The cull's per-cluster test drops a
  thinned part and tests the enlarged sphere; raster, shade (normals through the enlargement's inverse transpose),
  resolve, debug and dense place vertices with `vg_composed_matrix`. With the flag clear every path reads what it
  read before. `virtual_geometry_supported` now asks 22 storage buffers (the cull's group).
- Normals on tapered tubes: the enlargement is affine, so `vg_composed_normal` (inverse transpose up to scale) is
  exact for the drawn shape. What is not exact is the shape: a tube is widened about its axis by a factor, so a
  tapered tube's offset is proportional to its local radius, not the constant offset `decide` assumes; the gate
  shows the difference (to measure).

**Since 2026-12-22 there is no `VgRun::FOLIAGE`:** the rows below go into the frame's own run
(`helio_vg_format::VgPublished`; `plans/virtual-geometry.md`, "Plants and meshes in one run").

**Where the near plants come from (decided, coordinator): the GPU route.** The stored cull lists near plants on the
GPU each frame, and `StoredVgPass` (foliage `feature/place/src/stored_vg.rs`) already writes per near plant an
instance and object rows into `VgRun::FOLIAGE`. A Clade type writes there one composed instance and object row
per placement (about 743 a beech, about 16 k for 22), and its part table, so the composed tables are **per run**
(`VgInstanceSource::Registry::composed`; the run's own object rows are its composed rows). The FOLIAGE run has no
instance BVH (its cull seeds every instance), so nothing is rebuilt per frame beyond the row write; measured on the
A/B against the gate (if over about 0.3 ms: persistent slots keyed by plant and placement first).
- **Dropped: a CPU near-set seam** (foliage offering its near plants to a meshes-side source; stable composed rows
  appended by the scene's VG derivation, rebuilt when the set changes). The near set exists only on the GPU: a CPU
  copy needs a readback (one or two frames late) or a CPU distance pass over the stored instances, and a new
  foliage-to-meshes contract. The scene-side composed contracts and the instance BVH's composed reads written for it
  were removed again.

Built after the decision (uncommitted, compiles; `cargo check --release` of `meshes_component` with and without
`prepare`):

- `helio-vg-build::part_chains` registered: `ClusterNode::part` / `::leaf` (LEAF now from `leaf`, the part row in
  `flags` bits 8..), `BuildError::TooManyParts`; unit test (two parts, 3 and 1 levels) passes.
- `meshes_component::clade_vg` (always): the composed file `.cladevg` beside the `.clade` (else the clade cache,
  same budget): per prototype its `.vgeo` and part rows, per placement its prototype, transform and first rank, per
  material whether it is foliage; encode/decode/peek with a round-trip and damage test.
  `clade_vg_cook` (feature `prepare`): per prototype, each piece's levels as drawn (`drawn_positions`, the level's
  grow or widening baked into a per-level vertex copy, placed by the piece's transform) through `build_part_chains`;
  part rows in prototype units (needle axis from the cook, a tube's axis from `principal_axis`).
  The preparer (`meshes.clade`) now also writes the `.cladevg` when it is missing or stale.
- `helio_mesh_api::owned_composed` (contracts `OWNED_COMPOSED`, `OWNED_PLACEMENTS`, `OWNED_COMPOSED_PARTS`, WGSL
  `mesh_owned_composed`) and `meshes_component::owned_composed_host`: a holder whose mesh has a `.plantsrc` beside it
  (convention: `beech_B.mesh` + `beech_B.plantsrc`) prepares (editor) or reads (game) the `.cladevg`, asks the VG runtime
  for each prototype, and once all are resident publishes the placements, part rows (header row rewritten each frame:
  the `clade` settings' tuning, frame, temporal) and the plant's materials mapped onto the mesh's sections (foliage onto the
  most leaf-like section: alpha-tested, else two-sided; solid onto the least; sections all alike and as many as the
  materials: in order. Two or more foliage materials, such as heather's leaf and flower, take a section each: the most
  leaf-like of those no solid material draws with, in order, so flowers keep their colour (Plugin_Meshes#115; it is a
  mapping made at load, so no cooked file changes). The first 4090 start found beech_B.mesh with no alpha-tested
  section, so the first rule alone drew the plant as its mesh). The owned row's VG slot is then set (before this, `OwnedGeometryHost` always published
  NOT_READY, so no stored plant was ever listed near for virtual geometry).
- `StoredVgPass` (`foliage/feature/place`, `stored_vg.wgsl`): `cs_list` queues a near plant whose type has a composed
  row (`OWNED_COMPOSED`) as a job; `cs_compose_args` / `cs_compose` (indirect) write per placement one `INST_COMPOSED`
  instance (the prototype's slot, the type's sections, the impostor share in the dissolve band) and its object rows
  (plant times placement; `first_index` the prototype's first part row, `index_count` the placement's first rank).
  The pass publishes `OWNED_COMPOSED_PARTS` as the FOLIAGE run's part table (`vg_foliage_composed_parts`), a 96-byte
  stand-in when no plant is composed. GPU test on the software adapter
  (`a_composed_type_writes_an_instance_a_placement_with_its_part_and_rank_words`) passes with the three old ones.
- Behaviour change (approved 2026-12-10): in a layer that draws with virtual geometry, a near type whose VG asset is
  not resident now draws with the classic near drawer instead of becoming an impostor (`stored_near_draws_vg`, shared
  by `stored_cull.wgsl` and `stored_near.wgsl`). The two GPU tests that asserted the impostor fallback now assert
  this (`stored_cull_gpu`: `a_layer_with_the_flag_draws_a_type_without_a_resident_asset_with_the_classic_drawer`;
  `stored_near_gpu`: `a_layer_that_asked_for_virtual_geometry_draws_here_only_the_types_without_a_resident_asset`).
  All foliage place GPU tests pass on the software adapter (expand 11, cull-expand 5, cull 2, near 6, vg 4).
- Settings: project group `clade` (`meshes_component::clade_settings`, registered by the plugin root):
  enabled, level error, bark error scale, the five thinning thresholds, temporal rotation; defaults are
  `Tuning::DEFAULT` with rotation on. Off unpublishes the composed rows (the type draws as its mesh).
- Per-plant tuning (the cook's, `.clade` v3: exponents, twig cap, part size): `ComposedPart.exponents` (was
  padding) carries `plant.kind_word()`; `vg_composed_kind` passes it to the part rules as `MpPieceKind.plant`.
- Pieces too large for one page (first 4090 start: beech prototype 3, `GroupTooLarge`): `build_part_chains`
  splits a part whose level holds more clusters than a group may (`group_cap`, as the simplifier's) into lanes,
  slabs along its finest level's longest axis cut at quantiles and doubled until every lane's levels fit (at
  most 256). Each lane is a chain with the part's row, sphere and errors, so lanes always pick the same level and
  the part never cracks; a lane empty at a level ends or starts there (no triangles of that level in its slab).
  One lane is the old build exactly. Test `a_part_too_large_for_a_page_is_split_into_lanes_that_keep_its_row`.
- Debug views (`helio_vg_format::debug_view`, category Virtual Geometry, ids 115-119, painted by `vg_debug.wgsl`
  `dbg_plant`; the debug pass runs only while one is selected): Plant Pieces (hash per piece, same at every level),
  Plant Piece Level (heat 0..7, a piece's levels being consecutive part rows), Plant Thinning Rank, Plant
  Enlargement (heat 1x..4x of the larger factor), Composed Plants (green composed, blue other virtual geometry).
  Other virtual geometry is grey in the first four. naga and the every-view-has-a-case test pass.
- Bench: `beech_B.plantsrc` beside the bench `beech_B.mesh`; `scene/forest_ref_layout_clade.level` is the
  reference level with only the trees layer's `virtual_geometry` true (baseline: the original level, trees layer VG
  off). The bench project's VG mode is in fact `off` (`.pulsar/project/virtual_geometry.toml`, written
  2026-12-10 11:41): with it every VG run idles (`VgInputs` returns before publishing), so on the first
  4090 start with the mapping fix the beech still drew with the classic drawer and every `Vg*Foliage` pass read
  0.00 ms. The A/B needs VG on for the Clade side (a session override, never written).
- **Decision (the user, 2026-12-10): Clade has its own switch.** `clade.enabled` (default on) runs the VG machinery
  for Clade foliage runs even with the project's virtual geometry mode off; ordinary meshes then stay classic.
  Off: Clade layers fall back to the classic near drawer. As built: `VgRuntimeSettings::meshes` (new, default
  true) says whether ordinary meshes take part; `virtual_geometry_runtime_settings(settings, clade)` maps mode off
  with Clade on to `Auto` with `meshes` false, so the store is serviced, `VgInputs` and the cull run, while the
  meshes' VG instances stay off and `renderer_decision` answers no for them (their classic geometry). `VgStreamEnd`
  now reads back page requests whenever the mode is on and an asset is ready, not only when the direct run published
  inputs (a Clade-only frame has none). Test: `clade_runs_the_machinery_with_the_mode_off_and_leaves_the_meshes_classic`.
- Incident (15:00): editors built 14:48-14:58 held Rust from mid-edit against the composed WGSL ("VG HW Raster:
  Validation Error ... ShaderStages(VERTEX)"). The tree was consistent again with no revert; the VG GPU tests take
  `HELIO_TEST_FALLBACK_ADAPTER=1` (software adapter) and pass for vg-raster (hardware and masked pipelines) and
  vg-shade. Rule kept since: every shader change runs these pipeline tests before it stays in the tree.

- **First 4090 A/B (2026-12-10, before the A/B loop; images `bench\results\clade_m3\blog`).** Clade draws
  (session VG mode `auto`; the tier view shows no other virtual geometry, so only the beech changed). Both gates
  fail. Quality: at 7 m the skeleton draws at coarse levels (trunks level 4-5, branches 7) as flat shards, the
  branches gone and bark triangles floating in the crown. Cost, GPU ms classic near drawer (`GBufferClassicSources`)
  vs the Clade foliage run (cull + raster + shade), 2560x1440: 7 m 13.3 vs 26.2, 30 m 7.5 vs 17.5, 81 m 3.5 vs
  1.7. Most of it is `VgCullEarlyFoliage` and `VgRasterEarlyFoliage` (11.9 and 11.2 ms at 7 m). Leading
  hypothesis for the coarse levels: the cull's budget valve (`next_budget_scale` raises tau for every instance when
  the bins overflow, about 90 near plants x 743 placements); placement scale was ruled out (the cut scales by the
  composed matrix). Found in the code: `job_instance` has no whole-instance test, and Clade thinning runs per
  cluster after the cut, so a placement that thins away still walks its hierarchy.
- **The A/B loop (from 2026-12-10, the user's request).** One change an iteration, then a fixed script
  (`bench\results\clade_m3\ab\iterNN`: a_/b_ at 7, 30, 81 m and a canopy-wide view; a sheet A | B | diff x4 |
  B level view; a row in `ab\log.csv`). A = the trees layer's `virtual_geometry` off, B = on. Iteration 1: the own
  switch and `foliage.stored.vg_instances`. Its first start found a startup panic the switch exposed: the VG passes
  bind the composed part table from the first frame, and with no plant laid out the meshes published a 48 B
  header where the shaders bind at least 96 B. The table now always holds the header and one zero part row
  (test `the_composed_part_table_binds_at_its_smallest_size_with_no_plant_laid_out`).
- **Iteration 1 result (2026-12-10; `ab\iter01`).** Both gates fail. GPU ms A / B: 7 m 15.3 / 19.8 (B cull 3.8,
  raster 2.4, shade 0.4), 30 m 10.8 / 6.0, 81 m 9.7 / 9.2, wide 7.0 / 11.2. Quality: shards and floaters in the
  crown at 7 m, branches missing. `VG_DEBUG` confirmed the budget valve: at 7 m the foliage cull tests 11.5 M
  clusters and emits 2.3 M against bins of 1 M (overflow 771 k), so `budget_scale` climbs 1.25x a frame to about
  1000 and every plant coarsens; the ordinary run stays at 1.00. The cause under it: one cluster a part (a leaf of
  a few triangles filled a cluster alone), so cluster counts scaled with leaves. Frustum and occlusion culls were
  under 5% of the tests, so culling by placement could not fix it.
- **Decision (coordinator, 2026-12-10): bundled clusters (option A), iteration 2.** `build_part_chains` bundles
  parts of one class and chain length (Morton order, up to `BUNDLE_TRIANGLES` 512 finest triangles and 256 parts)
  into one chain: a bundle level's clusters hold up to 128 triangles of many parts, flagged
  `GpuCluster::FLAG_PARTS`, with one byte a vertex after the triangle indices naming its part as an offset from
  the cluster's first row (`vgd_vertex_part`; CPU twin `PageView::vertex_parts`). The part rows are renumbered so
  a bundle level's rows are consecutive (`PartChainsAsset::rows`; the cook writes the part table in that order).
  A bundle level's error is the largest of its members' (no part draws coarser than alone). Thinning and
  enlargement stay per part, now per vertex: every stage that places a vertex (hardware, software and tile
  raster, dense peel, shade, resolve, debug) applies `vg_composed_place` of its row, which collapses a thinned
  part to its centre so its triangles cover nothing. The cull no longer tests survival per cluster; it grows a
  composed cluster's bounds by `vg_composed_growth_px` (the most pixels an enlarged part reaches: the rules'
  targets times the exponent boost, needles' across growth included). Thinning is per placement by a hashed rank
  rotated each frame, so survivors are not a fixed prefix of a cluster and the prefix form first proposed was
  not possible; per-vertex collapse gives exactly per-part thinning, which the CPU test checks through the rows
  each vertex names. Ordinary clusters never carry the flag and read no byte (`vgd_vertex_part` returns 0 on the
  flag test). `.cladevg` version 2 refuses version 1 (recooked); the prototype content id includes it.
  `ComposedPart::kind` carries the row's level from bit 8 (`KIND_LEVEL_SHIFT`; the level debug view reads it,
  since a piece's levels are no longer consecutive rows). Tests:
  `bundles_keep_every_triangle_once_and_each_vertex_names_its_part`,
  `bundles_respect_class_chain_length_and_their_members_errors`, `parts_sharing_a_vertex_are_refused`. Open: a
  cluster whose parts are all thinned is still emitted and rasterized as collapsed triangles (cost at mid range
  to measure); the growth bound is loose for needles. Also checked: `a_thinned_part_draws_nothing_and_its_cluster_neighbour_still_draws`
  (vg-raster GPU test, hardware and software raster) and the WGSL/Rust constant check in
  `wgsl_validates_and_matches_the_rows`.
- **Iteration 2 result (2026-12-10; `ab\iter02`).** The 4090 smoke start is clean: no shader, pipeline or device
  errors, and Clade draws (`foliage.stored.vg_instances` 45323 at the close station, so that stat works). Both
  gates still fail. Branches are back, but coarse branch shards remain at 7 and 30 m and the leaves are sparse
  and noisy. GPU ms A / B: 30 m 42.7 / 58.9 (B cull 4.7, raster 11.8, shade 1.7), 81 m 28.2 / 38.9, wide
  34.0 / 47.1. At the close station B was about 67 ms (cull 7.2, raster 15.6); the scripted close reading was
  stale (the viewport reported no new frames), so the script now skips readings whose frame count did not
  move and records every pass. A itself rose from iteration 1 (30 m 10.8 to 42.7 ms), with the classic near
  drawer at 30 m going from 0.8 to 9.6 ms and its near plants from 23 to 90. That is a change outside the
  Clade path between the two builds; it is still to be named pass by pass. The species count puts 46 to 88
  beeches in Clade range per view, against a budget sized for about 22, so a global per-frame Clade budget
  (coarsen or thin the farthest plants first, never raise tau uniformly) follows. The ordinary static-mesh VG
  path was not run on hardware: the project's VG mode is off and there is no session-only switch.
  Cause of the shards, from the editor log (`VG_DEBUG`): the VG cull's budget valve sat at its ceiling
  (`budget_scale` 4096) every frame, with 2.77 M clusters emitted and 1.18 M dropped for want of room. The
  45 323 composed instances are placements (about 500 a beech, about 90 beeches), and each walks its own
  clusters, about 60 even at the coarsest levels. Bundling cut the clusters within a placement but not the
  placements. The cull's growth padding is applied after the draw decision, so it does not choose levels.
- **Decision (coordinator, 2026-12-10): the global Clade budget, iteration 3.** The stored cull counts the
  placements of near Clade plants by depth bin (`stored_depth_bin_of`, the impostors' 64 log bins); a one-lane
  stage (`cs_clade`) keeps the nearest bins whose placements fit `foliage.clade_max_placements` (default 4096,
  0: no limit), and from the next frame a plant past them carries `CLASS_CLASSIC`: `stored_vg.wgsl` skips it
  and the classic near drawer draws it. The nearest plants keep their full detail and the error target is
  never raised for all of them. Test:
  `the_clade_budget_keeps_the_nearest_plants_as_placements_and_gives_the_rest_to_the_classic_drawer`. Open: a
  plant crossing the cutoff changes drawer in one frame (no dissolve yet); the budget counts placements, not
  clusters.
- **Iteration 3 result (2026-12-10; `ab\iter03`, budget 4096).** The 4090 smoke is clean, and the VG cull's
  valve stays at 1 (no overflow, 243 k clusters instead of 2.77 M at the close station): the shards are gone.
  GPU ms A / B: 7 m 30.2 / 34.7 (Clade cull 1.3, raster 1.4, shade 0.7), 30 m 20.4 / 26.0, 81 m 17.2 / 17.3,
  wide 15.2 / 16.8. Quality passes at 7 m (the diff is almost black) and at the hand-over; at 30 m the few
  Clade beeches read lighter and thinner-leaved than the classic ones (coarse leaf levels). Cost fails at 7 and
  30 m: a Clade beech costs about 0.6 ms against about 0.15 ms classic, so the step below is what the gate
  needs. The A readings of iteration 2 were not real (that session's readings). A at iteration 3 is the baseline
  (30 m: 20.4 ms, 51 near plants): iteration 1 most likely under-counted near plants while the aspen and hazel
  atlases re-baked in its window (`impostors.switch_pixels` has been 320 since 11:41).
- **Iteration 4 design (2026-12-10, offline, not built).** Today every bundle's coarsest level is its own
  root (`part_chains::part_chain_dag`), so a placement draws its ~60 bundle roots however small it is on
  screen. The cook adds one level above them: `PartChainsInput` gains an optional prototype coarse level
  (triangles over extra vertices, its error), cooked by `plant/build` from the prototype's coarsest bundle
  levels and accepted only when its coverage matches the full prototype's (the cook's coverage acceptance,
  so the mid look keeps coverage and colour). The roots, in spatial chunks of at most a group's cluster cap,
  become groups whose error is the coarse level's and whose products are that chunk's coarse clusters
  (cut spatially with the same chunks, so no crack between chunks); the coarse clusters are the new roots.
  The coarse clusters carry no `FLAG_PARTS` (they are not thinned per part). A per-plant level follows the
  same shape one step up. Gate: B at most A + 1 ms at 7 and 30 m, no lighter or thinner crowns at 30 m.
- **Iteration 4 measured offline (2026-12-10, staged, not in the tree).** The code above is built and tested (7
  `part_chains` tests and 2 `coarse` tests pass). The beech_B cook report:
  - Roots per prototype fall from 138, 214 and 166 to 4, 5 and 5; prototype 3 (229 k triangles) gets no coarse
    level.
  - The first coarse level covers like the full prototype (soft IoU 0.87 to 0.89 against a floor of 0.53 to
    0.69, area 0.92 to 1.00). The coarsest accepted levels lose area (0.75 to 0.85): the acceptance's IoU floor
    is loose at their large pixel size, so an area bound is needed before they can be used.
  - The coarse levels' errors (3.8 to 26 cm) start from the pieces' coarsest error (about 5.7 cm). At 30 m
    (41.6 px/m at 1440 px and 60 degrees, tau 1) one beech still draws 134 k clusters and 4.1 M triangles
    on the CPU twin of the cut, the same as without them: the cut there sits in the pieces' middle levels,
    not at their roots. The coarse levels act from about 70 m (prototype 0) and do nothing for the 30 m gate.
  - So the 30 m cost is the clusters of parts the cut keeps at mid levels, including parts that thinning
    collapses to a point: a thinned part is still culled and rasterized as a cluster.
  - Transitions: the cut has no dither or fade between levels. A prototype's chunks switch together (they share
    sphere and error), so the whole prototype changes at once, bounded only by the error under tau and the
    coverage acceptance, as every level of the cut. A gap, not addressed. A bundle chain
  never merges with the prototype's other bundles, so a placement's coarsest cut is still about 60 clusters.
  The cook should continue the hierarchy above the bundles: merge a prototype's bundle roots into a few coarse
  clusters (parts collapsed by thinning stay per vertex), then above the placements a plant-level coarse
  representation, so a mid-range plant costs a handful of clusters rather than its placements times their
  roots.
- **30 m studies (2026-12-10, offline, beech_B at 1440 px, `CLADE_HANDOVER` 0.82; the 100% row is 30 m).**
  Neither tau nor a bark error scale is the lever:
  - Tau (cook `pe`): pe 1 reaches IoU 0.9575 with 3.54 M triangles and passes 16/16 (floor IoU 0.9219,
    colour 6.38). pe 2 (2.57 M) and pe 4 (1.76 M) reach IoU 0.888 and 0.873 and pass 0/16.
  - Bark error scale at pe 1 (`CLADE_SOLID_PE_SCALE`): x2 saves 6% at 30 m (3.33 M, solid 2.31 to
    2.10 M, still 16/16), but at 15 m its colour goes from 4.46 to 5.41 and it passes 1/16. x4 gives 2.67 M at
    30 m and passes 0/16 at 15 m.
  - So the solid triangles at 30 m are the pieces' coarsest per-part levels. The lever is a first merge level
    across parts that is chosen at about 2 to 3 cm of error. Iteration 4's halving chain started at 5.7 cm.
  - Per-placement thinning by rank (a) is not built: a 5 cm leaf is about 2 px at 30 m, where thinning only
    starts, so it would save little there.
- **Bounded first merge levels (staged with iteration 4).** `levels::simplify_within(proto, max_error)` uses
  only the edge-collapse simplifier, bounded in error (no vertex clustering). `coarse::prototype_levels` tries
  totals of 1.25, 1.5, 2 and 3 times the pieces' coarsest error (`BOUNDED_STEPS`) before the halving chain.
  Each kept level has a tenth fewer triangles or more and a larger error. The cook's coverage acceptance and
  `MAX_AREA_CHANGE` (3%) apply as before. Gate: the 16-camera fidelity check at 15 m and 30 m. Not measured
  yet.
- **Landing hitch: pipelines compiled on workers, plants drawn classic until ready (staged, tests running).**
  Before, the first frame that shaded virtual geometry built every material class's shade pipeline (six bins,
  about 2.1 s) on the frame, one after another, and the first masked draw built the masked raster pipelines
  (about 0.75 s) the same way. That was the 3 s stall when alder_C first landed.
  - Each compile is now one registered task, "Compile VG shade pipelines" or "Compile VG masked raster
    pipelines" (owner meshes). It runs `helio_core::shader::batched` on the worker, so the pipelines compile side
    by side.
  - `VgRunGate` gains `watch(probe)` and `pipelines_ready()`. For the stored plants' run (`VgRun::FOLIAGE`)
    only, `add_run` makes the shade and raster draw nothing until their compile lands and registers both
    probes on the gate. Their compile starts the first time the gate opens: a stored layer asked for virtual
    geometry. It does not start at renderer build, so a graph without such a layer builds nothing.
  - The stored cull and the stored-VG pass share that gate (`StoredVgGate` in the foliage G-buffer feature).
    While it is not ready the cull writes 1 into `StoredCullUniforms::origin.w`, which was unused.
    `stored_cull.wgsl` then lists every near plant that virtual geometry would draw as `CLASS_CLASSIC`: the
    classic drawer draws it, the path a Clade past the budget takes, or the impostor when no classic geometry
    is held.
  - Other runs (direct, portal) still start the compile at first use and wait for it, as nothing else draws
    their pixels. The wait is now for the parallel compile. A failed compile is caught, so no frame waits
    forever.
  - Tests: `while_the_virtual_geometry_pipelines_compile_every_plant_they_would_draw_goes_to_the_classic_drawer`
    (GPU, `stored_cull_gpu.rs`) and `a_gate_is_ready_once_every_watched_compile_landed` (`run.rs`).
- **beech_B landing, 45 frames of 42 to 83 ms (profile from the species agent and engine.log).** The slow frames
  begin 0.4 s after "Prepare Clade: beech_B" finishes (743 placements, 383 prototype meshes) and last 2.8 s.
  - No upload, stream, `owned_geometry.sync` or composed-table span grows.
  - The slowest named pass is only 6 to 8 ms, while submit takes 60 to 82 ms and the GPU frame 34 to 50 ms. The
    time is in the graph's unnamed code.
  - Spans for each pass's `publish` and for `apply_reflected_bind_groups` (staged in Helio
    `graph/execution.rs`, no behaviour change) are to name it on the next recording. Not yet explained.
  - **Read from the code (Helio #427, Plugin_Meshes #57; not measured).** `submit` in that log is the whole
    `Renderer::render` call and the pass it names is only the slowest one, so neither says the time is outside
    the passes. What repeated or had no bound, now changed: every requested asset (a plant's prototypes)
    registered in one frame (now `StoreCore::registration_room` a streaming step, the roots' upload budget);
    each grown stream buffer submitted its own copy (now one submission); the stream store polled a device the
    renderer does not own, every frame with a readback pending. New spans: `VgStream: register assets`,
    `VgStream: stream pages`, `VgAssetReady: register assets`, `VgCull: grow bins and queues`,
    `VgCull: grow instance contexts`, `StoredFoliageVg: grow buffers`, `RenderGraph: declare frame demands`,
    `RenderGraph: record passes` (its own time is the graph's work between passes) and
    `RenderGraph: record deferred uploads`. The cause of the 42 to 83 ms frames stays open until a recording.
- **A/B tool correction.** `ab.js` averaged a reading without a GPU time (an idle viewport) as 0 ms. It now
  keeps only readings with a moving frame count, a GPU time and a frame rate, and records `readings` and
  `skipped`. The iteration 3 table kept only means, so whether it averaged any zero cannot be checked. Its far
  cameras (handover 17.2 / 17.3, wide 15.2 / 16.8 ms) are unverified until iteration 5 measures them again with
  the fixed tool.

- **Composed cut threshold (2026-12-11).** A composed instance's levels are chosen under the `clade` group's
  `pixel_error`, not the mesh `tau_pixels` (`load_inst` in `vg_cull.wgsl`; the budget valve still multiplies it).
  One source of truth: the header's `MpTuning::pixel_error`. `solid_error_scale` does nothing on the GPU (a cut group
  can mix bark and leaves); `mp_pixel_error` in `thinning.wgsl` has no production caller (only the CPU-twin test
  `decide_gpu.rs`). Isolated beech_B, 1720x720, Clade passes: crown 10 m 4.21 ms at 1.0 vs 5.13 at 0.5 (classic
  0.59), whole plant 30 m 2.59 vs 2.85 (classic 1.95). Those editor numbers were taken with the trunk missing
  (next item), so they are low.
- **Trunk missing in the editor, open (2026-12-11).** In the M3 writer's editor (pulsar-2, bench project,
  clade_gate) beech_B's skeleton prototype (proto 3: 780 bark parts, 229 k triangles, one identity placement) does
  not draw: no surviving clusters in view 108, a few bark specks along the axis, leaves and twig bark normal. The
  headless A/B harness draws it at the same pose (`clade_ab\q3\view116_beech_B_level_d10.0.png`). Ruled out by
  measurement: the stored `.cladevg` (CPU cut full 8 x 21 x 8 m; every part row index in range), the CPU part rule
  (keeps every trunk piece at 3 and 10 m), tile density limit, page budget, two-phase occlusion, tier 3, the twig
  rule, impostors on/off, a layer toggle, a rebuild from the current tree, cull bin and job overflow (`VG_DEBUG`:
  none, budget scale 1.00). Under test: whether impostor atlases in the project (the editor bakes them; the
  harness had none) change it.
- **Trunk missing: cause and fix (2026-12-11, closes the item above).** Not Clade: the VG hardware raster drew each
  bin with `draw_indirect` and the bin's first visible row in the args' `first_instance`. The editor creates its
  wgpu instance with `InstanceFlags::empty()` (no indirect-call validation); on DX12 wgpu then never adds an
  indirect draw's `first_instance` to `instance_index` (`SV_InstanceID` starts at 0; the root constant is written
  only on the validated path), while the adapter still reports `INDIRECT_FIRST_INSTANCE`. Every bin re-read bin 0's
  rows: small twig pieces drew, the trunk (500 of its 701 visible clusters in bin 3) and the leaves (bin 6) did
  not. The headless harness and the tests used the default flags (validation on), so they drew it. Proof: the
  old binary with `WGPU_VALIDATION_INDIRECT_CALL=1` draws the whole tree. Fix (`helio-pass-vg-cull`,
  `helio-pass-vg-raster`): args `first_instance` is 0; each bin draw binds its range word `{first, count}`
  (`range_offset(phase, bin)` in the cull state, which now has `VERTEX` usage) as a stride-0 instance-rate `Uint32`
  attribute, and the shader adds it to `instance_index`. Classic meshes were never affected: they read their slot
  as instance-rate vertex data (`helio_mesh_api::draw_slots`), which DX12 offsets by `StartInstanceLocation`.
  Gate: `gpu_composed_masked` with `InstanceFlags::empty()` on DX12 fails before and passes after (it now checks
  the drawn cluster, not only coverage); the 4090 editor draws the full beech_B through Clade, matching classic
  (`bench\results\clade_m3\leaf2s\fixsmoke_*`). `gpu_raster` cannot serve as a DX12 gate: on DX12 the `R32Uint` vis
  clear to `VIS_EMPTY` reads 0 (latent; `vg_resolve` gates on depth, so empty pixels are not shaded). The
  cost numbers above were taken without the trunk and must be measured again.
- **Clade plants cast no geometry shadow.** The composed instances draw only in the VG main view. A stored
  foliage plant's sun shadow comes from `ShadowCasterSource`, which casts only through the impostor proxy drawer
  (or the traced sun shadows), for classic and Clade alike: the shadow has the atlas's shape, not the plant's.
  Design for a geometry caster: "M4 revised" below.
- **Bin sizing.** The visible list holds 131072 rows per bin; with the composed jobs that is about 64 MiB of
  cull state for about 115 k visible rows in the bench forest.
- **Combined editor smoke (2026-12-11, `bench\results\clade_m3\smoke2\`).** No device loss or wgpu errors; Clade
  draws the two-sided alpha-cut leaves; impostor atlases rebake once and stay current across a relaunch; reload
  runs no "Prepare Clade". Open: switching a layer back to Clade leaves the plant undrawn for about 1.6-3 s (the
  classic draw stops at once; the Clade load takes 13-108 ms, so the hole is after it); to fix with the transition
  work (keep classic until Clade's first frame is resident). Found, not Clade: the object `visible` flag
  does not hide stored foliage (classic or Clade); `editor_open_file` on an open level creates a second editor; two
  racing load tasks bake the same impostor twice (hazel_B); the Helio encoder-finish threads report "stalled" while
  idle (heartbeat false positive) — fixed in Helio#431 (every finish worker
  waits for work inside `ctx.wait`, so an idle pool is idle to the host), pending the re-pin.
- **Material graphs in the virtual-geometry shade (item 1, 2026-12-11; in the tree, gated 2026-12-11).** The Clade
  leaves were lighter and yellower than classic (`vbfix_2s` colour |A-B| 14-22). Cause: `vg-shade` composed each
  material class's template with an empty graph (`shader_source::shade`), so a leaf's material graph, which the
  classic drawer runs, never ran on virtual geometry; pixels were binned by the material row's class alone.
  - **Fix: the shade is a kernel of the materials' compute evaluation** (`helio_mats::compute`, the one facility
    the ray hits and the impostor bake already evaluate materials with). `vg_shade.wgsl` takes its pixel from
    `material_dispatch_point`; its payload and G-buffer targets moved into group 0 (bindings 10-11, 17-23); group 1
    is the materials' table and group 2 the dispatch. Each program is the kernel with the class's template and the
    material's graph composed in and lowered to explicit gradients, compiled off the frame; a program not
    compiled yet is shaded by the table-driven one for those frames. Every ready program takes a bin each frame
    (`bin_every_program`: an empty bin dispatches nothing), so a material coming into view never shows the table's
    colour first.
  - **Which program a pixel takes.** `vis_resolve` reads the winning row's key (words 55-57: template class,
    graph hash) and looks it up in an open-addressed table `VgShade` uploads (`program_table_rows`,
    `program_slot`; WGSL twin `vgs_program_of`), writing the program index per pixel. Composed and stored rows
    are copies of `OWNED_GEOMETRY_SECTIONS` templates, so they carry the same key.
  - **Where the list comes from (no new contract).** `VgShadePass` lists the programs from material keys the CPU
    already holds: the object batch's draw segments (`culled_batch`) for the scene's mesh rows, and the owned
    geometry's sections (`OwnedGeometryLink`, a renderer setting) for stored plants. The approved `MESH_PROGRAMS`
    payload was not needed and is not built.
  - **One set of kernels per graph build.** `VgShadeSources` (queue, `VgShadeKernels`, the owned link) is made once
    per build in `feature.rs` and shared by the direct, portal and foliage runs, so each program compiles once.
    The kernels (table-driven program) are built on the existing "Compile VG shade pipelines" task; the stored
    plants' run still draws classic until they land (`pipelines_probe`).
  - **Deleted:** `vg_bin.wgsl` and its three pipelines, `BIN_COUNT` (16 class bins), `SHADE_ROW_GROUPS`, the
    per-class pipeline worker (`registry_class_bins`, `shade_pipelines`, the `BIN` override), `set_bin_mask`,
    `set_template_registry` (templates come from `MaterialTemplates` through `VgShadeSources`), `bins_buffer`,
    `dispatch_args_buffer`, `pixel_list_buffer`, the materials bind-group slot.
  - **Measured (4090, clade_gate beech_B, classic vs Clade, mean colour difference):** under 3 m 17.3 to 13.1, up 10 m 8.6 to 6.4, level 10 m 20.1 to 16.0. The leaf tone now matches; what is left is leaf-level sampling and the missing Clade shadow (item 2). Smoke: no device loss, the program compile tasks succeed on workers.
  - **Tests:** `vg-shade/tests/graph_program.rs` (DX12, flags empty): unlisted, every pixel takes the row's
    factors (the old template-only result); listed and compiled, every pixel takes the graph's albedo.
    `gpu_pipeline.rs` now checks each pixel's program index and two bins. CPU: every builtin template with and
    without a graph validates; `every_listed_program_is_found_in_the_table`.
- **Leaf surfaces.** Composed parts inherit their source mesh's `SurfaceValues` (`double_sided`, `alpha_cutoff`),
  so the two-sided, alpha-cut leaf graphs reach the masked bin.
- **Temporal survivor rotation off by default (2026-12-11, decided by the TSR-on A/B).** With `temporal`
  on, a still camera changes 3.0 % of pixels between frames looking up into beech_B (harness, TSR off: 22-50 % of
  the plant's pixels vs classic 0.6-3 %); off, 0.00 %. Earlier text here said the rotation is averaged away under
  TSR and was quieter than classic (7-12 % vs 55-60 %); that came from runs with wall-time wind and is superseded.
  The frozen-animation, one-build pair (beech_B, TSR balanced at 0.75, still camera, share of the plant's pixels
  shimmering, Clade / classic): off 0.07-0.10 / 0.10-0.11 looking up at 2-40 m and 0.014-0.05 / 0.012-0.05 level;
  on 0.13-0.17 / 0.08-0.09 up and 0.07 / 0.04 level at 10-40 m, about twice classic's. Default off; both stay a
  setting (`clade.temporal`).

#### M4 revised: a Clade shadow caster (design, not built, 2026-12-11)

Section 3.6 was written before the composed instances moved into the virtual-geometry raster; this replaces its
"Source" and "What casts" points.

Decisions (2026-12-11, main, delegated by the user): every trade-off below accepted as recommended:
1. a geometry variant in `ShadowSourceLists`, not a separate Clade shadow pass;
2. an orthographic error mode in `vg-cull`, with no Hi-Z for faces;
3. the static layer until wind (M5);
4. hardware depth raster only in v1;
5. the union of both casters in the hand-over band;
6. `clade.shadow_source` defaults to `geometry`.

Build order: graph-program shading (item 1) first, then this, then the LOD fade with hysteresis (item 3).

- **Today.** A stored plant's sun shadow comes only from `ShadowCasterSource` (`stored_shadow.rs`), which lists
  impostor-proxy draws (`ShadowSourceLists`: proxy instances, `DrawIndirectArgs` per proxy slot), or from the
  traced sun shadows. Classic near plants and Clade plants both cast the atlas's shape; the composed cut casts
  nothing.
- **Owner.** The Clade compose (meshes `vg` feature, the stored-near source of composed instances) offers a second
  kind of caster through the same seam. No second shadow drawer: the shadow drawer still owns the faces, the
  atlas and the static/dynamic layers, and asks every source per face job.
- **Seam change (public contract).** `ShadowSourceLists` grows a geometry variant: besides proxy draws, a source
  may return "record depth draws into this face" (a callback given the face's render pass, its matrix row and
  its depth format), so the VG depth-only raster draws inside the face's own depth pass. The proxy variant stays
  as it is for impostors.
- **Cull.** The same `vg-cull` with the face's view: frustum from the face's orthographic planes, no Hi-Z (the
  face has none), and an orthographic error projection: `err * proj[1][1] * 0.5 * face_texels` with no
  division by depth (today's `proj_err` assumes perspective). Threshold `clade.shadow_pixel_error`, default 2
  texels. The composed jobs are reused: the shadow cut is taken from the same composed instances the main view
  built this frame, never a second compose.
- **Raster.** Depth-only hardware raster of the cut's clusters (the existing `vg_hw_raster` bins without the
  visibility payload); leaf parts through the masked bin with the material's fixed alpha cut-off. No software
  raster into shadow faces in v1: shadow texels per cluster are large, so the software tier would see few small
  triangles.
- **Who casts what.** A plant whose near representation is Clade casts geometry; `stored_shadow.wgsl` skips it in
  the proxy list (the same hand-over rule both read, so a plant never casts twice and never zero times). In the
  hand-over band both cast (union), as the near drawer's rule already says.
- **Layers.** No wind on composed parts yet, so they draw into the static layer and are cached until the source's
  revision moves (a plant becomes Clade or stops being Clade, or the cut's error band changes). When wind lands
  (M5) they move to the dynamic layer.
- **Traced sun shadows.** When the sun is traced, the tracer reads the atlas for near plants as today; setting
  `clade.shadow_source` (`geometry` default, `impostor`) decides whether Clade plants leave the trace and cast in
  the maps.
- **Gates.** Software-adapter test: a face cull lists clusters inside the face's planes and none outside; DX12
  flags-empty GPU test: a Clade plant's shadow depth matches its full mesh's within one texel per cut level;
  render_regress sun-shadow case of a near tree against classic full geometry; shadow GPU ms per 1,000 plants
  recorded against the 0.10 ms target.

**M4 revised, build slices (read of the seam, 2026-12-11; nothing built).** Reading the shadow drawer
(`meshes/feature/shadow/src/lib.rs`: per static face, `source.list_face` records compute on the command
recorder, then the drawer opens the face's own depth pass and the proxy drawer draws into it) and `vg-cull` /
`vg-raster` shows the design holds but costs more than one seam change:
- **Seam (small).** `ShadowSourceLists` gains `geometry: Option<Arc<dyn ShadowGeometryDraw>>`; the drawer calls it in
  the same depth pass after the proxy draw, with the face's matrix row, tile viewport and depth format. The two
  constructors of `ShadowSourceLists` (`stored_shadow.rs`, `stored_shadow_gpu.rs`) set it to `None`.
- **Cull (the large part).** `vg-cull` is a render-graph pass pair (early/late, two-phase Hi-Z, per-run state and
  hysteresis history; `cameras[0]` is the one view). A face needs a single-phase cull instance of its own: a
  `cameras` buffer holding the face's orthographic view, its own queue/bin/visible buffers (sized for the
  composed rows, `MAX_COMPOSED_PLANTS` 4096), no history (a static face is redrawn only when the source's
  revision moves), and the orthographic error (`err * proj[1][1] * 0.5 * face_texels`, no depth division; `proj_err`
  in `vg_cull.wgsl` is the one place). One instance serves every face a frame lists, one face at a time (the
  drawer already reuses a source's lists face by face).
- **Raster.** A depth-only variant of `vg_hw_raster` / `vg_hw_raster_masked` (no colour target, same bins, the
  masked bin keeps the alpha cut-off) drawn inside the face's pass; `vg_to_clip` reads the same `cameras[0]`.
- **Compose reuse.** Composed instances are produced for the main view's cut; the face cull reads the same rows
  (`vg_composed_words`, parts and ranks) and lists a cluster cut per face, so no second compose.
- **Slices, each gated before the next:** S1 seam plus a no-op geometry source (tests: `stored_shadow_gpu` still
  passes, the drawer calls the geometry hook once per face with the right viewport); S2 orthographic error mode in
  the shader and `reference::project_error` (CPU test: a face cut lists clusters inside the face's planes and
  none outside; error monotone, hole-free); S3 face cull instance (software-adapter and DX12 tests); S4 depth-only
  raster (DX12 flags-empty: a Clade plant's depth matches its full mesh within one texel per cut level); S5
  hand-over rule in `stored_shadow.wgsl` (union in the band), `clade.shadow_source`, render_regress sun-shadow case,
  GPU ms per 1,000 plants against 0.10 ms.
- **Cannot be drafted outside the tree.** The slices need the compiler (new `wgpu` pipelines against `vg-raster`
  bind layouts), so a scratch draft would be unchecked text. Each slice is written in the tree during its window.

#### Item 3: the re-enable hole and a hysteresis on the level choice (design, not built, 2026-12-11)

Order (main, 2026-12-11): this goes before the shadow slices; generic (no per-species rule); the band and the
hysteresis are settings with quality-first defaults.

- **What the code already does.** `StoredCullPass` sends every plant the virtual-geometry run would draw to the classic
  drawer while `VgRunGate::pipelines_ready()` is false (`origin.w`, `stored_pass.rs`), and the run's compile starts
  the first time a layer asks. So the 1.6-3 s hole measured in the combined smoke (2026-12-11, before the shade's
  program kernels) is not explained by the table-program compile alone. Unverified: whether it is still there.
- **Step 1, measure on the current tree (no code).** `vggap.js` (off, on, capture at 0, 1, 2.5 and 4 s) on
  `clade_gate` beech_B with the engine log's task lines, so the gap is split into: pipeline compile (the gate),
  per-program compile (item 1's kernels: a program not compiled yet shades with the table program, which is a
  colour pop, not a hole), the buffers' growth from the GPU's counted totals (`VG_W_INSTANCES`, read back a frame
  or two later: a frame that asks for more than they hold draws what fits), and the Clade residency.
- **Step 1 measured (2026-12-11, current tree with the shade kernels, `holegap.js`, 4090, clade_gate beech_B at 10 m).**
  Three off/on rounds: after the layer is switched on the viewport shows no tree (sky only, neither classic nor
  Clade) for 3.0, 3.5 and 3.5 s, then the Clade tree appears and stays (colour difference to the steady frame 18.7
  while empty, 0.4 after). The second and third rounds have every pipeline compiled already, so the hole is not the
  pipeline compile and not the gate: **the hole is still there.** The engine log of the last round: at the toggle all
  six types run "Load Clade" (13-75 ms) and "Load mesh for impostor" (70-420 ms) again, then nothing is logged for
  3.7 s, then one 58 ms frame (38 ms in publish) re-registers about 35 textures ("changed handle") and the tree
  draws. So the plants' meshes and materials are resolved from scratch after the flip. Hypothesis (unverified, not
  yet instrumented): the flip rebinds the stored layer (`stored_host.rs`, `Wants::bound`), the layer's
  `OwnedGeometryWants` are taken off and put back, and `OwnedGeometryHost::sync` despawns the holders in between
  (`gone`) and respawns them, so `resolve` returns `None` (mesh and material rows and textures resident again) for
  every type, and the cull's rule (`stored_near_draws_vg`, else `stored_classic_geometry`, else far-only) has
  nothing resident to draw near, classic included. The fix is then in the host (a holder survives a rebind: it is
  released when no owner wants its key for a few frames, not in the same sync), not only in the gate's readiness;
  the readiness change stays for the real first enable.
- **Step 2 revised: no `VgRunGate::ready()` with a row condition (2026-12-11).** "The run listed rows last frame" cannot
  gate the classic drawer: while the gate says not ready the cull sends the plants to classic, so the run lists
  nothing and the condition could never turn true. What is left of the idea is already built: the run's probes
  (the masked raster compile, and, since item 1, the shade's kernels through `pipelines_probe`) are what
  `pipelines_ready()` waits for, and a program not compiled yet shades with the table program (a colour step, not a
  hole). So step 2 is the host fix above and no new gate method. Reported to main for confirmation.
- **Step 2, the generic rule: a plant leaves the classic drawer only when the run has drawn its kind.** The
  readiness the cull reads becomes `gate.pipelines_ready() && kernels ready && the run listed rows the last frame`
  (the counted `VG_W_LISTED` read back, which the stored pass already reads for its buffer growth). One
  `VgRunGate::ready()` the owner asks, replacing the bare pipeline answer; the probes stay the way the run's passes
  register what they wait for. No per-plant state, no species list.
- **Step 3, hysteresis on the level choice.** Today a level is a pure function of distance (plan 3.5): a camera
  standing at a band edge, or a plant swaying across it, changes level every frame the distance crosses. The
  fade (`mesh_dissolve_*`) hides the change but not the repeats. The rule: the representation a plant took last
  frame is kept until the choice moves past the threshold by a fraction, `clade.level_hysteresis` (default 0.1 of
  the band: a plant that went to the next level goes back only past threshold x (1 + 0.1)). It needs one byte of
  state a plant (the last representation), in a buffer the stored cull owns and clears when the file's plants
  change; the shared `representation.wgsl` function takes `last` and returns the choice, so classic, Clade and the
  impostors read one rule. Setting `clade.level_hysteresis` (0 turns it off) beside `impostors.dissolve_band`.
- **Gates.** CPU twin of the rule: a distance dithering by +-5% around a threshold changes level at most once;
  with hysteresis 0 the choice equals today's. Software adapter: complementary pixels still hold in a band with
  `last` set. DX12 flags-empty: the pipelines landed but no row listed yet draws classic (no hole). The user's
  run: re-enable shows no frame without the tree; a slow dolly through a band shows no repeated pop.
- **Cost.** One byte read and written per plant a frame in the stored cull; no new pass.

##### As built: the re-enable hole (Plugin_Meshes#43) and the transitions (#45), 2026-12-22

Written, not built or run. The step 2 and step 3 designs above are replaced by this.

- **A layer switched off and on.** `OwnedGeometryHost` keeps a holder no owner wants for
  `helio_pass_impostor::RETAIN_IDLE` (60 s, the time impostor atlases are kept by) instead of 16 syncs, so
  mesh, materials, textures and Clade prototypes stay resident and the plant draws at once. `impostor_owned`
  keeps the loaded mesh of a source its last owner let go the same way. A holder whose entity the scene took
  away (a level load) is dropped and made again. Past 60 s off, a re-enable loads as a first load does.
- **A layer switched from the classic drawer to Clades.** The foliage host sets `LAYER_KEEP_CLASSIC` in the
  layer's flag word and clears it when every want of the layer reports `plant_ready`; `stored_layer_draws_vg`
  is false while it is set, so cull, near drawer and compose keep the classic path. A plant that never gets a
  Clade (Clade off, refused) stays classic until the layer is reloaded, which draws it far. The host does not
  see the run's pipeline gate: if a first compile outlasts the plants' load, they draw as impostors meanwhile.
- **Level changes.** The cluster cut already holds a refined group to `tau / (1 + TAU_HYST)`
  (`group_refines`; the CPU twin `cut_draws_held`, tested in `vg-cull/tests/hysteresis.rs`), so no second
  hysteresis and no per-plant state. The share is the project setting `virtual_geometry.level_hysteresis`
  ("Level Hysteresis", live, default 0.25 = `TAU_HYST`, the value it was fixed at; 0 turns the memory off).
  It is a virtual-geometry setting, not `clade.level_hysteresis`, because the one cut serves meshes and Clades.
- **The hand-over fade** is `impostors.dissolve_band` (default 0, off; compiled out of the raster then), the
  one dissolve rule (`MESH_IMPOSTOR_PLAN.md`, "Earlier switch with a dissolve band"), which Clade instances
  take through `VG_INST_IMPOSTOR`. No band between two levels of the cut, or between proxy and placements, is
  built: both need the cull and raster to draw two levels with complementary keys.
  **Built 2026-12-25 for levels of the cut** (not for proxy and placements): `virtual_geometry.level_fade_band`
  ("Level Cross-fade", 0 = off, the default). While a group's error is within the band above tau, a cluster keeps
  the dither values in `[share of its own error, share of its parent's)` (`level_share`; CPU twin
  `reference::cut_fade`), so along any leaf-to-root path every pixel has exactly one level. The share is projected
  error, not time, and there is one dither value per pixel and instance (the hand-over's). It replaces the
  hysteresis while on. The fade word sits after the entries of the cull's `visible` buffer, allocated only while
  the band is on; all five raster tiers test it. Not measured: GPU cost and the slow-dolly gate. The cut's other
  consumers (the shadow proxies, the stored-foliage compose) do not read the word.

#### Item 4: each material's own cull mode in Clade (read, not built, 2026-12-11)

Decision (main, 2026-12-11): Clade honours the material's sidedness exactly as classic does (one-sided: back face
culled; two-sided: both faces), generic, read from the material, no per-type rule. Evidence (a3b15dd, looking up at
5-20 m, beech_B coverage ratio Clade/classic): 1.18-1.35 with one-sided leaf graphs (`ab_project`), 1.01-1.04 with
two-sided (`ab_project_2s`), so thinning is not the cause. Order: after item 3, before the shadow slices.

What the raster does today (read, `vg-raster`):
- **Masked hardware bin** (`vg_hw_raster_masked.wgsl`): the pipeline culls nothing; the fragment stage discards a back
  face where `!vga_double_sided(material)`. Per material, as asked.
- **Masked software bin** (`vg_sw_raster_masked.wgsl`): `cull_back = VG_FLAG_CULL_BACK && !vga_double_sided(...)`. Per
  material.
- **Opaque hardware pipeline** (`pass.rs`, `cull_mode: config.cull_back.then_some(Face::Back)`) and the opaque software
  bin (`vg_tri_setup(.., cull_back, ..)` with the run's flag): the cull is the run's, not the material's. A two-sided
  opaque material loses its back faces (the opposite error: less coverage).
- Tests cover the masked bins with `FLAG_DOUBLE_SIDED` set (`gpu_masked.rs`, `gpu_composed_masked.rs`); none draws a
  one-sided material seen from behind through the composed path.

So the sidedness is already per material where a material reaches a masked bin, and the excess coverage with one-sided
leaves is not explained by reading. Candidates, in the order the window tests them:
1. The one-sided leaf graphs reach an opaque bin (a graph cut-out without `FLAG_ALPHA_TEST`) or the composed
   part's section maps to another section's material (`map_materials`), so `vga_double_sided` reads the wrong row;
2. a placement's transform flips the winding (mirrored) and the swap in the vertex stage (`vg_is_mirrored`) and the
   software tier's `mirrored` argument disagree;
3. the dense or tile tier draws without the test (`vg_tile_raster`, `vg_tri_cover`).
Window plan: (a) a DX12 flags-empty test that draws a one-sided and a two-sided leaf quad, plain and composed, from
the front and from behind, through every tier (expected pixels: one-sided back 0, front N, two-sided both N), the CPU
twin being the same facing test in `reference.rs`; (b) on `ab_project`, count the leaf sections per bin and the
coverage per tier; (c) fix where (a) or (b) points, generic; the opaque bins take the material's flag too (a
per-row cull flag read in the vertex stage, collapsing a back-facing triangle of a one-sided row), or the pipeline
culls nothing and the fragment tests, as the masked bin does.

**As built (Plugin_Meshes#50 and #49, 2026-12-22; not compiled, not run, not measured).** The candidates above
against the code:

| Candidate | State |
|---|---|
| A leaf section in an opaque bin | Handled: `try_cluster` sends alpha-tested rows to the cut-out bins and other two-sided rows to the two-sided ones (`gpu_cull.rs`, `each_surface_family_bins_the_same_clusters_by_their_triangle_count`) |
| A part mapped to another section's material | Handled (#115, `map_materials` and its tests) |
| A mirrored placement's winding | Handled: the rasters swap corners and `vg_shade` reads facing the same way (`reference.rs`, `back_face.rs`; composed one-sided case added to `gpu_composed_masked.rs`) |
| A mirrored piece inside a prototype | Was open: the composed cook kept the source's winding and turned the normals inward, so a one-sided mirrored leaf showed from its other side. Fixed |
| The tile tier | Handled: `vg_tri_setup` culls with the same flags |
| The dense tier (`tier3`, off by default) | Open: the opaque peel (`peel.wgsl`, `setup_tri`) draws both windings. Cut-out leaves never reach it |

**Sidedness through the tiers (2026-12-25, run on an RTX 4090).** `gpu_composed_masked` (hardware, atomic and tiled
rasters, plain and composed, mirrored or not) passes on DX12 and Vulkan: a one-sided back face covers 0 pixels. DX12
clears the `R32Uint` visibility target to 0, not `VIS_EMPTY`, so that test keeps its cluster off row 0 and a reader
decides by depth. The coverage ratio looking up (`clade_ab`) has not been measured since.

The composed cook also gave every vertex any perpendicular of its normal as tangent, so normal maps lay at an
arbitrary angle on each leaf; it now runs the importer's MikkTSpace over each level (`corner_tangents`).
Composed file version 7: plants cook again. Whether either fix closes the measured gaps needs `clade_ab`: the
beech looking up at 5-20 m (coverage) and the suite's colour poses. A source with no mirrored piece is unchanged in
coverage. The merged and proxy gates still draw two-sided, so they cannot judge a one-sided material's levels.

#### Item 5: a Clade cull mode, `clade.cull` (design 2026-12-11; built 2026-12-22, see "As built" below)

User, 2026-12-11: culling should not take that long, and it should be disablable, since single parts were not culled
before. Measured: Clade on costs about 1 ms in `VgCullEarlyFoliage` at the walk station and 0.86-1.13 ms at every
station (+1.3, +0.7 and +2.5 ms interval at walk, floor and canopy over Clade off; cull about 1 ms, raster 0.2-2 ms,
shade about 0.3). Slot: after window 1, before the shadow slices. Generic: no per-species rule.

What the cull is (read, `vg_cull.wgsl`, `vg-cull/src/pass.rs`): a persistent-thread work queue (`cs_traverse`: workgroups
take jobs from a queue and a local stack, depth first) over three job kinds (instance, asset hierarchy node, cluster
group), run as an early and a late phase around the raster for the scene's run, with a tile valve pass (`cs_tiles`).
The foliage run is different (checked 2026-12-11 in `VgRun::FOLIAGE`: `builds_hiz_early`, `FLAG_CURRENT_HIZ`): it is drawn
after the other drawers, so it builds its own Hi-Z from the depth they left and does one exact occlusion phase
against it, with no deferral and no late phase. Its cost is one phase plus the Hi-Z build, not two phases.
- **Fixed overhead (does not scale with plants).** About five dispatches for the foliage run (seed, traverse, finalize, tiles, phase
  init), the run's own Hi-Z build, each traverse workgroup's start-up (the tile-slot and bin arrays it clears), the state buffer's clears
  and range/indirect-argument publishing in `cs_finalize`, the statistics flush and the history marks the next frame
  reads. A frame with no plant in view still pays them; to be measured as the intercept (0 plants in view).
- **What scales.** Jobs: every placement of a composed plant is an instance job, and each reaches hierarchy nodes and
  cluster groups until the error test stops it. Per job: the projected-error test (the point of Clade), the normal-cone
  test, `sphere_in_frustum`, and, for the foliage run, one exact Hi-Z test against the run's own pyramid (four texture
  taps; the scene's run adds a history read, a deferral and a retest in the late phase). A node outside the frustum
  prunes its subtree, so off-screen pieces cost one test at the node above, not one each.
- **The three modes (a Clade setting, `clade.cull`, applied to the foliage run only):**
  1. `full` (today): per-piece frustum and cone, then the exact Hi-Z test against the run's own Hi-Z, one phase.
  2. `frustum`: per-piece frustum and cone, no Hi-Z test and no Hi-Z build for the run (`config.current_hiz` and
     `two_phase_occlusion` false: `occlusion_policy` returns "process"; the run's Hi-Z pass is left out of the graph).
     An occluded piece is drawn: more raster, no test and no pyramid.
  3. `plant`: the plant's own instance test (frustum and occlusion at the whole plant, as classic did) and nothing
     per piece: a new flag `VGC_FLAG_PLANT_ONLY` makes `try_cluster` and the node test skip the frustum, cone and
     Hi-Z for the jobs of a composed instance; the error test (level and thinning, which is what Clade is for) stays.
     A piece off screen of a plant partly in view is rasterised and clipped (vertex work only).
- **Plan, one A/B.** Per mode, on the suite's stations and poses plus two poses built to show a difference (a plant
  half off the screen edge; a plant behind a trunk): the ms of each foliage pass (`VgCullEarlyFoliage`, the run's
  Hi-Z build, raster, shade) over the engine MCP, and the image difference against `full` (mean colour,
  and the count of pixels that differ by more than the temporal floor), plus a slow dolly for pieces appearing at the
  screen edge or from behind an occluder. A 0, 1, 100, 1000 plant sweep splits intercept and slope.
- **Default** is the cheapest mode whose images show no visible difference from `full` in the suite; the order tried is
  `plant`, `frustum`, `full`. The setting stays so a scene with heavy occlusion can keep `full`.
- **Tests.** A CPU twin of the per-job decision (`reference.rs`): in `plant` mode a composed instance's cut equals
  `full`'s cut with every visibility test passing; GPU (DX12 flags-empty): `plant` and `frustum` emit a superset of
  `full`'s clusters and the same cut levels.

Open in this slice: the ray-traced dense backend and portals (below); the stochastic mask (e); the A/B (g).

**Caps, as built (Plugin_Meshes #54).** `MAX_COMPOSED_PLANTS` and `clade.max_composed_rows` are gone. What bounds the
composed plants, and what a scene past a bound shows:

| Bound | Past it | Reported |
|---|---|---|
| The cluster budget (`cs_clade`) | The nearest plants are Clades; the rest are listed far: their impostor, or nothing where they have no atlas | Warning from the stored cull |
| The device's buffer binding limit on the object rows (`row_limits`) | The buffers stop there and the cluster budget is lowered until the rows fit (`CladeRowBudget`), nearest first as above | The same warning, naming the limit |
| Compose jobs, while the buffer grows | The plant draws as its proxy; without a resident proxy it is dropped for those frames | Counted (`foliage.stored.vg_dropped`, `_frames`); a warning when it persists |
| Instance and object rows, while the buffers grow | Placements are dropped, in list order, until the read-back grows the buffers (a few frames) | The same counters and warning |
| `MAX_PLACEMENTS_PER_PLANT` (65,536) | The plant's remaining placements are not drawn | Warning from the expansion |

**Portals (not built).** A portal view draws no composed plant (test
`composed_instances_are_not_drawn_through_portals`, `helio_vg_format`). Composed instances are published rows of
the direct run, which is not drawn through chains. The
portal run walks the scene's instance BVH, which never holds a composed instance, so the skip in
`vg_portal_instances.wgsl` is not reached. What is missing is stored plants through portals at all (no stored pass
reads a chain). Design: a chained foliage run (`VgRun` with registry instances, remaps and composed parts), fed by a
second stored cull and expansion per live chain against the chain's volume. Cost: one more cell and plant cull and
one more expansion for every live chain, instance and object-row buffers per chain budget (240 B a row), and remap
words (4 B an instance); nothing while no portal is live. It should follow the stored cull's budget, shared across
chains, not add one.

**Ray-traced dense backend: gone.** Plugin_Meshes #89 removed the `vg-dense` tier, the only ray path that placed
whole instances; no other ray path holds composed instances, so there is no such gap to test.

**As built (2026-12-22, Plugin_Meshes #52; not compiled, not run, not measured).**
- Setting `clade.cull` (Clade group, advanced, live): "Every Twig and Leaf" (`full`), "Off Screen Only"
  (`frustum`), "Whole Trees Only" (`plant`). **Default `full`**, which is what ran before; the design's "cheapest
  matching mode" waits for the A/B. It reaches the foliage run alone (`helio_vg_format::VgCullScope`,
  `VgRuntimeSettings::foliage_cull`, `VgCullConfig::scope`); every other run tests everything.
- `frustum`: the traversal gets no pyramid and one phase, and the run's two Hi-Z passes leave the graph
  (`VgHizPass::while_wanted`; they clear their views on leaving).
- `plant`: a second traversal pipeline with the override `VGC_PLANT_ONLY` (not a parameter flag, so the full
  pipeline is unchanged), compiled off the frame when first chosen; frames are `full` until it is ready. A composed
  instance is tested whole, against the sphere of its object row times 1.41422 plus 8 px, then its hierarchy items
  and clusters skip cone, frustum and depth. Error test, thinning and ordinary (non-composed) instances are as
  before. The foliage plugin's placement test is unchanged.
- Same picture: a narrower scope emits more, so it is replaced by `full` when a bin or the queue at its limit
  overflows, when the overdraw valve acts (new counter `stats_ext::VALVE_ACTED`), when the cut is already coarsened
  (`budget_scale > 1`) or when counters are off. The first two stick until another mode is chosen or the renderer is
  rebuilt; a warning and a Problems finding say so (`VgCullCore::fell_back`). The read-back is a few frames late, so
  those frames can differ from `full`. In a view dense enough for the valve, both narrow modes therefore do nothing.
- Not built: the CPU twin in `reference.rs`. Tests: GPU ones in `gpu_cull.rs` (every visible piece and the same cut
  across views, occluder, fallback), unit tests in `core.rs`, the override's validation in `shader_validation.rs`.

Open in this slice: composed plants through portals (above); the A/B (g). The stochastic mask (e) is the per-pixel
dither ("Thinned leaf dither" below).

#### Thinned leaf dither (Plugin_Meshes#53, built, off by default)

- **What.** `clade.thinned_dither` (factor `k`, 1 to 8, default 1: off). The cull and the VG rasters draw
  `min(1, k d)` of a piece's prototypes instead of `d` (`d` = `thinning::thin_density`, the one survival
  number of `thin`), and keep each pixel of them with probability `d / min(1, k d)`
  (`vg_composed_keep` / `composed::part_keep`). Enlargement is unchanged, so the expected covered area is the
  undithered one's, spread over up to `k` times as many pieces at partial coverage.
- **Mask.** The hand-over's (`mesh_dissolve_keeps_geometry`, `representation.wgsl`), keyed by a hash of the
  part's rank: it moves with the frame only while the view is jittered, so without a temporal resolve it is a
  still screen door. No new bindings; the factor is in bits 8..16 of `ComposedHeader::flags` (sixteenths).
- **Who draws what.** Hardware, software and tile rasters take the wider set and test the keep word per pixel.
  The dense tier keeps every pixel and draws the undithered set (`vg_composed_place`). Composed plants cast no
  shadow from this path (proxies and rays place them whole), so shadows are unchanged; motion vectors are the
  surface's as before.
- **Cost.** Off: one header read a triangle of a composed cluster. On: up to `k` times the thinned pieces in
  cull, raster and triangles.
- **Not verified.** Shimmer share against classic on the still pose set, dolly pops past the hand-over, GPU
  cost, and whether the cooked enlargement exponents (measured with static survivors) still hold at `k` > 1.

#### M2, what is not built

- Phase 3 (GPU): the composed instance fetch in the classic drawer, the cull/layout/fill passes, the foliage
  NEAR_PARTS class, cross-fade, shadows, wind; so no in-editor A/B and no
  measurement of gate (b) (+1.0 ms at `switch_pixels` 200).
- Phase 4 (species into the bench level).
- The `.mesh` route into the cook is built (Plugin_Meshes #164): the import option "Plant" (USD, off by default)
  writes the whole file as one `.mesh` and, beside it, a `.plantsrc` with every mesh of the file as one prototype
  of one piece, placed where the file draws it (`component/src/import/plant.rs`). Its materials are the mesh's
  sections; the Clade preparer cooks it like any authored source. The file's own nested grouping (a twig as one
  prototype) is not kept: the loader places meshes, not instancers. A source over the loader's baked triangle
  limit cannot be imported this way. Not run on the bench assets.

### Triangles drawn per frame in the forest (2026-12-25, measured)

Read over the editor's MCP server (Plugin_Meshes#79). RTX 4090, `forest_ref_layout` (virtual geometry on for the
tree layer only), fog off, `impostors.switch_pixels` 320, viewport 3052x1169 rendered at 2045x784 (TSR balanced),
camera held at the stations of `bench\cameras\forest_ref_layout.json`, three samples a station (they agree to 0.2%).

| Station | Clade (near trees) | Full meshes (shrubs, ground cover) | Impostors (12 triangles a box) | Total | Classic instead of Clade: full meshes |
|---|---|---|---|---|---|
| floor | 2,340,000 | 27,418,646 | 1,261,000 (105,086) | 31,020,000 | 61,688,850 |
| canopy | 257,000 | 0 | 1,249,000 (104,102) | 1,506,000 | 3,143,352 |
| ridge | 0 | 0 | 915,000 (76,221) | 915,000 | 0 |

Method: the `clade_frame_report` tool (call twice, a few seconds apart) gives `triangles`, what the Clade cull emits
after culling; `show_performance` gives `foliage.stored.near_triangles` (what the near drawer's indirect draws
submit, after view culling) and `foliage.stored.as_impostors`. Shadow casters and the terrain are not counted.
A level saved with `StoredFoliageComponent` must name `FoliageVolume` first (no alias), or it loads with no foliage.

## Report (helio-architecture)

- **Design:**
  - **Meshes plugin:** the Clade representation (format, cook through `AssetPreparer`, host residency, GPU
    cull/expansion, a composed instance fetch in the shared classic drawer, a shadow caster source). It is a mesh
    representation, the owner of classic, impostor, VG and the smart-parts groundwork it replaces.
  - **Foliage:** asks for it and lists near plants.
  - **Species generator:** an editor-only plugin.
  - **Helio core, core and editor:** no change.
- **AAA comparison:**
  - The plan uses the industry's tools: authored instancing kept from source, twig-cluster prototypes with levels,
    billboard clouds, cut-out-to-outline, hashed alpha, GPU-driven two-level culling, hierarchical vertex wind,
    stochastic per-pixel transitions, baked per-part occlusion.
  - It hands to the existing impostor and point tiers, already measured within budget.
  - Cost scales with covered pixels, not plants or source triangles.
  - A voxel aggregate tier is the known alternative for the mid and far range, not needed while impostors hold
    that range.
- **Deleted:** section 7 (as phases land); nothing deleted by this document.
- **Verified:**
  - Nothing built, run or measured by this plan.
  - Read: the skill; `FOLIAGE_STORED_PLAN.md` (sections named in 9.2); `FOLIAGE_VOLUME_PLAN.md`;
    `VG_SHAPE_FIDELITY.md`; `ASSET_PREPARATION.md`; `DISK_USAGE.md`; `LOD.md`; `RENDER_REGRESSION.md`; parts of
    `MEMORY.md` and `PLUGIN_SYSTEM.md`.
  - Code: `stored_near.rs` (header, constants, uniforms, segments), `owned_geometry.rs`, `stored_instance.wgsl`,
    foliage `settings.rs`, `asset_preparation/src/lib.rs`, `disk_budget/locations.rs`, the foliage descriptor.
  - Not read: `gbuffer.wgsl`, the shadow drawer, `stored_cull.wgsl`, `owned_geometry_host.rs` and the USD loader
    in full. The builder reads them at M0.

### Report of the M0 session (2026-12-10)

- **Design:** `helio-clade-build` (meshes plugin, `plugins/vendor/meshes/plant/build`, plugin layer, pure CPU,
  dependencies `bytemuck`, `meshopt` (the version `helio-vg-build` pins), `rayon`): the fidelity measure, geometry
  levels with `grow`, a first card level. It lives where the plan puts the cook, because the cook's level
  acceptance (stage 6) needs exactly this measure. Nothing in Helio core, `crates/core`, `crates/editor`, the
  foliage plugin or any shader changed; no setting was added (the harness's resolve and thresholds are test
  configuration, not engine behaviour).
- **AAA comparison:** authored instancing kept from source is what production pipelines for scanned and procedural
  plants do, and the assets here carry it (branch and twig clusters with nested leaf instancers); billboard clouds
  are the published far-cluster technique, and the first cut shows their known weakness (coverage lost to
  flattening, about 9%). The measure follows the temporal pass (resolved jitter) and is anchored to a sub-pixel
  floor, so it ranks representations by what a viewer can see rather than by aliasing.
- **Deleted:** nothing (no path is replaced yet; `parts.rs` moves with the cook at M1).
- **Verified:** `cargo test --release -p helio-clade-build` (12 unit tests pass), its ignored measurements run
  on hazel_B and beech_B (numbers above), `cargo clippy --release -p helio-clade-build -- -D warnings` (the
  library target, as `just clippy` lints it: clean), `cargo test --release -p one_owner` (pass), `Cargo.lock` gains
  only the new package; editor baselines through the MCP (M0.1).
- **Not verified:** `just arch` (no Python on this machine; checked by hand: a crate under `plugins/vendor` is the
  plugin layer, and it depends on no kernel or plugin crate); `cargo test -p installed_plugins` (not run: no plugin
  root links the new crate, so the installed set and the pass lists cannot change); the disk-budget gate (nothing
  here writes under `.pulsar/` or the app data); any GPU path (none built); the 2560 x 1440 frame; the harness's
  light model against the engine's (it is a fixed Lambert for comparison only, never a look target).

### Report of the M1 session (2026-12-10)

- **Design:**
  - The instanced plant source (`.plantsrc`) is a meshes plugin format: `helio-clade-format`, plugin layer,
    no dependencies.
  - The cook's level chains are real geometry only, in `helio-clade-build`, beside the fidelity measure that
    accepts them: levels by halves, then vertex clustering with measured deviation, area-preserving growth for
    foliage, rank thinning, and a bark error scale.
  - The species generator is `plant_species_gen`, the generator crate of the planned editor-only
    `pulsar.plant_species` plugin. It writes the source format.
  - Nothing in Helio core, `crates/core`, `crates/editor`, any shader, row or setting changed. Only text changed in
    `.agents/DISK_USAGE.md`.
- **AAA comparison:**
  - Production pipelines for scanned and procedural plants keep authored instancing (prototype branches with
    nested leaf instancers) and reduce by geometric levels with coverage-preserving rules. That is the shape kept
    here.
  - Billboard clouds, the published alternative for clusters, were measured (9% coverage lost) and removed on the
    user's direction: close range is real geometry, and the impostor stays the only flat tier.
  - Measured against a pixel-scale floor, the geometry chain reproduces a 52 M-triangle beech at 2.8 M triangles
    and a 3.6 M-triangle hazel at 0.33 M with no visible difference.
  - It does not reach the near-field budget for beech. Hi-Z occlusion, the standard GPU-driven lever, culls 1 to 3%
    of a porous crown. The remaining levers are bark re-sweeping and twig thinning.
- **Deleted:**
  - `cards.rs` and `cards_study`;
  - the harness's prototype-space normal maps and clamped textures;
  - the card levels in the plan's design text (1.1, 1.3, 3.1, 3.2, 3.3, 3.7, 3.9, risk 2, M1's gate, 6.4).
- **Verified:**
  - `cargo test --release -p helio-clade-format` (3);
  - `cargo test --release -p helio-clade-build` (14, including the occlusion and thinning tests);
  - `cargo test --release -p plant_species_gen` (3; every preset variant meets its metrics);
  - `cargo clippy --release --no-deps -p helio-clade-format -p helio-clade-build -p plant_species_gen --
    -D warnings` (clean);
  - `cargo test --release -p one_owner` (pass);
  - `cargo test --release -p engine_fs --test disk_budget_gate` (pass);
  - the fidelity studies above (CPU, deterministic);
  - the `solid-usd` patch's own tests in a scratch clone.
- **Not verified:**
  - `just arch`: no Python. Checked by hand. The three crates are under `plugins/vendor`, so plugin layer. They
    depend only on `helio-clade-format` and `helio-vg-format`, both plugin layer. No kernel crate changed.
  - `cargo test -p installed_plugins`: no plugin root links the new crates.
  - Any GPU path, frame or editor A/B: none was built.
  - The same-map scoreboard with generated species.
  - `helio-vg-format`'s own clippy failures (4, pre-existing, not touched).
  - `Cargo.lock`: the shared scratch backup was overwritten by another agent, and other agents changed
    `Cargo.toml` meanwhile. This session's lock change is the three new packages and the build crate's two
    dependencies. Nothing else was restored or changed by this session.

### Report of the M2 session (2026-12-10, third)

- **Design:**
  - Meshes plugin, plugin layer. `helio-clade-format` gains `cooked` (`.clade` v1) and `thinning` (the rank
    rules moved from smart parts, plus the temporal rotation); `helio-clade-build` gains the bark split, tube
    widening, twig and needle thinning, `cook_asset` / `from_asset`, and the temporal measure in `fidelity`;
    `meshes_component` gains `clade_store` and, under `prepare`, `clade_prepare`, registered by
    `meshes_plugin` as an `AssetPreparer`. Core changed only in text (`engine_fs` `locations.rs`: the `cache` entry
    names `clade/`). No shader, row, pass or setting was added.
- **AAA comparison:** stochastic pruning with area-preserving survivors is the published treatment of aggregate
  detail (Cook, Halstead, Planck, Ryu, SIGGRAPH 2007); rotating the subset every frame so the temporal pass
  integrates it is the temporal variant `.agents/CLADE_RESEARCH.md` (T4) proposed, and it is what made the floor
  hold at the budget (a static subset fails every camera). Bark is split into its tubes and sub-pixel twigs keep
  their width (the mesh-volume split rule of Loubet and Neyret, CGF 2017, applied with triangles). Merging a branch
  before simplifying (van Antwerpen et al., 2026) was measured and loses here. Cost now scales with the plant's
  projected size: 348 k triangles a beech at the hand-over, 2.18 M at a quarter of that distance.
- **Deleted:** the four rank rules' definitions in `vg/format/src/parts.rs` (re-exported from their new owner);
  `helio-clade-build`'s dependency on `helio-vg-format`.
- **Verified:** `cargo test --release -p helio-clade-format -p helio-clade-build -p helio-vg-format` (pass;
  the format crate's `thinning_gpu` on the software adapter with `--test-threads=1`);
  `cargo test --release -p meshes_component --features prepare --lib clade` (the store test); `cargo check
  --release` of `meshes_component` with and without `prepare`, `meshes_plugin --features prepare`, `helio-vg-build`
  and `meshes_component --tests`; `cargo clippy --release --no-deps -p helio-clade-format -p helio-clade-build
  -- -D warnings` (clean) and `meshes_component --features prepare` (nothing in the clade files);
  `cargo test --release -p engine_fs --test disk_budget_gate` (pass); `cargo test --release -p one_owner` (pass);
  the studies above (CPU, deterministic); the GPU-stage probe through the MCP on a lent editor (M2.E).
- **Not verified:** any GPU path, frame or editor A/B of Clade (none built); in step 0, the alpha-mode share
  and the split between vertex setup and raster (no GPU counters); `just arch` (no Python: by hand, every new dependency is plugin layer to plugin layer, and
  `engine_fs` only gained text); the preparer inside a running editor (no `.plantsrc` is in the bench project yet);
  the species fixes (measured failing above); `cargo test --release -p installed_plugins` (run after `cargo build
  --release -p installed_plugins --all-targets`: `absent_plugins` stops at loading `scenedb_impl.dll` from the
  shared target directory, `LoadLibraryExW failed`, before any plugin is asked. Cause found: that DLL was built at
  02:06 while `scenedb_api.dll`, `reflection_dylib.dll` and `profiling_api.dll` beside it were rebuilt at 13:11; it
  is loaded at run time, so no `-p installed_plugins` build rebuilds it, and its imports no longer resolve. After
  `cargo build --release -p scenedb_impl` the rerun stopped earlier, on another agent's in-progress change
  (`helio-pass-mesh-rays`: `RAY_GROUND_SNIPPET` missing from `helio_mesh_api`); once that was fixed the rerun
  failed at the same load again, because building `installed_plugins` rebuilt `scenedb_api.dll` under its own
  package selection after `scenedb_impl.dll`: the two must be built in one invocation for the test to load).

#### As built (2026-12-11, window 3): host fix, frame report, forced level

- **Owned-geometry holder kept** (`owned_geometry_host.rs`): a holder nobody wants is released only after
  `RELEASE_GRACE_SYNCS` (16) syncs, so a layer rewrite or rebind that takes the wants off and puts them back no longer
  drops every resident mesh and material (the ~3 s hole). Tests `a_holder_survives_its_owners_letting_go_and_coming_back`,
  `a_holder_nobody_wants_is_released_after_the_grace_and_only_then`. Section overrides (`.plantedit`) are stored in the
  composed plant by the cook and applied at every lay-out (`map_materials_with`), in the editor and in a packaged game;
  a holder that already loaded its plant does not load it again.
- **Clade frame report** (`helio_vg_format::report`, `VgCullConfig::report`, `FLAG_REPORT`, `state::REPORT` = 136, 24
  words): written by the cull only while requested (`VgRuntime::set_report_requested`), read back through the cull's
  existing asynchronous state read-back, published to `VgRuntime::clade_report()` for the foliage run. Counted: clusters and
  triangles per cooked level (8), instances walked / not resident / drawn by an impostor, and the lead part of every
  accepted cluster as kept, thinned, enlarged under 2x, enlarged over 2x. Not separable at the cull: frustum and occlusion
  rejection of whole placements (the cull's node and cluster counters in `VgCullStats` carry the rejections); stored
  classes (`stored_cull.wgsl`) are not counted yet. With the flag clear nothing is written. The counters and the forced
  level are checked against the draw lists and the part rules' CPU twins (`helio-pass-vg-cull`, `tests/gpu_cull.rs`).
  In a frame whose bins overflow the level and kept counts include the clusters that found no room. No host requests
  the report today (`VgRuntime::request_report_for` has no caller), so no editor shows it.
- **Forced level** (setting `clade.force_level`, `ComposedHeader::forced_level`): 0 by error; n draws level n - 1 of every
  composed piece whatever its error (a chain that ends sooner shows its coarsest). The cull skips the error prune and the
  root shortcut for it. Thinning off needs no new word: `min_part_px` and `min_twig_px` 0 never thin.
- Not built: Plant Overdraw (id 120). (`clade.cull` was built later, Item 5's "As built".)

### Far shading, growth cap and drop reports (2026-12-24, written, not yet built or run)

- **Crown-normal blend and broad transmission (Plugin_Meshes#48).** Settings `clade.crown_normal_blend` (default 0),
  `clade.broad_transmission` (default off) and `clade.crown_starts_under` (800 display px; full at a quarter of it,
  by the plant sphere's width on screen, so it needs no knowledge of the impostor). Carried in the composed header's
  flags (`helio_vg_format::crown`), applied by `vg_shade` (`vg_crown.wgsl`) to composed instances only; the proxy,
  one plain instance, is not changed. Broad transmission is the impostor's `surface_as_crown` (a glossy leaf takes the
  crown sheen too), on for a fixed share of pixels that rises with the weight, so no piece switches at once. The M6
  band measurement that would set a default is not made.
- **Per-plant leaf growth cap (Plugin_Meshes#36).** `"overrides": {"max_boost": 4 | 6 | 8}` in `<name>.plantedit`
  (`PlantTuning::max_boost`, plant word bits 25-26, `mp_max_boost`; it scales `clade.max_boost`, as the other
  per-plant values scale their settings). Off by default and never chosen by the cook. Measured before (`study35`):
  spruce 1.36 M -> 390 k at 6, worst camera 2 to 4% off in area; with the one-triangle needle about half that is
  computed, not measured. Beech_B needs nothing: the cook's choice draws 363 k (`study34`).
- **Dropped rows (Plugin_Meshes#54).** The stored VG pass reports `foliage.stored.vg_dropped` (last read-back) and
  `foliage.stored.vg_dropped_frames`; 30 read-backs in a row with drops are a warning, so buffer growth alone is not.

### Crown sky occlusion (2026-12-21, written, not yet built or run)

A near plant darkens inside its crown as its impostor does. One rule, `helio_mesh_api::crown_sky_light`
(`//!use mesh_crown_sky`): the sky's light is scaled by `mix(CROWN_SKY_FLOOR, 1, visibility)`, the floor (0.3)
being what the leaves around a point scatter to it. The impostor's bake uses the same function.

- **Cook** (`meshes_component::clade_sky`, in `clade_vg_cook`): 64 points a placement, spread by area, trace 32 rays each
  over the sphere through the whole plant (the bake's weights, reach and BVH). A linear function of position is fitted
  to each placement's points and to the plant's (for the proxy), a point weighing by how much of it is seen from outside,
  as an atlas's texels do. Cut-out leaves count as whole triangles (the cook reads no textures).
- **Part occlusion (Plugin_Meshes#48, not yet built or run):** the word and the plane hold the whole hidden share,
  `1 - parts x crown_sky_light(sky hidden)`, what the impostor bakes. `parts` is 8 cosine-weighted rays a side of a
  point, to the bake's default reach (`helio_impostor_bake::REFERENCE_OCCLUSION_RANGE`, 0.15 radii), each side weighed
  by how much it is seen. The cook does not read the project's `bake_occlusion_range`.
- **File:** `.cladevg` version 6: one word a placement (hidden share at the sphere's centre, unorm8, and its gradient over the
  radius, 3 x snorm8, mesh space), 4 floats for the proxy. 0 is open.
- **Rows:** `OwnedPlacement::sky` (was padding), `OwnedComposedRow::proxy_sky` (row 36 to 52 bytes). `stored_vg.wgsl` writes the
  occlusion as a plane of the asset's space, four half floats in the fourth words of `normal_mat`'s first two columns.
- **Shade:** `vg_shade.wgsl` evaluates it at the pixel and scales `surface.ao` by what is left (1 - hidden). Not covered: a type that is not composed,
  and the classic near drawer.

#### Lighting inputs by form (Plugin_Meshes#48, read from the code 2026-12-22)

What each form of one plant writes to the G-buffer. "Classic" is `gbuffer.wgsl`, the stored near drawer included.

| Input | Classic | Clade (`vg_shade`) | Impostor | Far points |
|---|---|---|---|---|
| Colour | material graph, plant tint | the same | mean of the texel's samples, tint | the view's thumb, tint |
| Normal | leaf normal, mapped | the same | mean of the leaf normals turned to the view; `spread` shortens it for the sun unless drawn | the thumb's mean; view's mean spread |
| Occlusion | material | material x (1 - hidden) | material x part rays x crown sky | the thumb of the impostor's |
| Transmission | row's share x colour, one leaf's cosine | the same | baked share x colour, broad lobe `(1 - cos) / 2` | the view's mean share, broad lobe |
| Roughness | material, widened by specular AA | the same | baked mean; below 0.5 a Fresnel sheen replaces the lobe | the view's mean, the same sheen |
| F0, metallic | material | the same | `mix(0.04, colour, metallic)`: the material's F0 is not baked | the same, metallic 0 |
| Two-sided flip | back face of a double-sided material | the same rule | back hit flips, single-sided backs are passed | the bake's |
| Emission | material | the same | baked | none |

Fixed under #48: the bake kept no material occlusion (atlas bake revision 6), and Clade lacked the part occlusion.

Still different, each needing a measured decision:

- **Classic has no crown or part occlusion.** A mesh that is not a composed plant has no prepared value for it.
- **Crown transmission.** For leaves facing every way with the sun behind the crown, the broad lobe passes about twice
  what the mean of one-leaf cosines does. Marking Clade's enlarged pieces broad (3.7) would switch per piece and needs
  the band harness to set and to check for popping; the crown-normal blend needs the same. Neither is built.
- **F0** of a specular-workflow material, and emission in far points.
- **Second uv set.** The composed cook writes none and `vg_shade` gives a graph the first set for both; classic gives the mesh's own.
- **Graph cut-outs.** The virtual-geometry rasters test the base colour's alpha against the material's threshold; classic cuts
  what the evaluated graph leaves, and may hash the threshold.
