# Mesh impostor plan

Status: **partly built** (2026-12-04): a mesh with `impostor` on is baked once
and drawn from its atlas in the engine at a distance. The bake runs on the GPU,
tracing and materials both, textures, graphs and cut-outs included (section 8).
Owner: `pulsar.meshes`.

Goal: a far representation of meshes at AAA quality: a baked multi-view atlas,
drawn as a proxy whose fragment shader finds the surface by marching baked
depth, correct in the G-buffer, in shadows, under motion, in large worlds and
through portals. The acceptance scene is SmartImposter's temperate forest,
rebuilt as a level in the test project.

Reference: [SmartImposter](https://github.com/SamG-Coder/SmartImposter) at
`f1a9995d` (MIT, Copyright (c) 2026 SamG-Coder; keep the notice on any code
adapted from it). Any work from this plan loads the `helio-architecture` skill
first.

## 1. The reference, and what changes here

SmartImposter is a Vulkan ray tracing pipeline renderer.

| Reference | Here |
|---|---|
| Procedural AABB per plant, intersection shader (`shaders/impostor.rint`) | Raster proxy; march in the fragment shader, writing depth and the G-buffer |
| Bake by RT pipeline, 12x12 hemi-octahedral views, 3x3 sub-samples (`shaders/bake.rgen`) | Compute bake that traces our own BVH and runs our material evaluator, so graphs and cut-outs are captured as drawn; no ray tracing hardware required |
| Frames cropped to the plant; 5.5 cm texels, at most 448 px a frame | Same cropping; resolution from a screen-error target |
| Coverage-weighted mips (`mip.comp`), BC compute encoder (`bcenc.comp`) | Same mip rule; encoding at bake time with our cooker |
| One view per sample, picked by sharpened barycentric weight; stochastic coverage | Decided by measurement in Phase 3 (D4) |
| Foliage shell (0.12 radius), front crossings only, one coverage test per crossing, layered shadow march | Port these: each fixes a named artefact |
| Normal spread (length of the averaged normal) per texel and mip | Required. No free G-buffer target, so it feeds roughness and diffuse wrap at resolve |
| Switch distance from plant height (`height / 16`, clamped) | Projected size: switch when an atlas texel is no larger than a pixel |
| Upper hemisphere only (views from below streak) | Hemisphere for rooted assets, full octahedron otherwise |
| No wind; poplar front-lit about 1.2x too bright | Wind through the foliage api; lighting error is a gate |

Their measured figures (their README, RTX 5080, 1440p; not reproduced here):
about 10 ms with DLSS Quality, 18.6 ms with DLAA, 4.2 GB of GPU memory,
about 6.2M plants. All 207 variants' full atlases total 5.5 GB.

## 2. Design note

**How others solve far geometry.**
- Octahedral impostors blending neighbouring frames with depth parallax (Ryan
  Brucks' impostor-baker talks and shipped in a large battle-royale game): cheap per instance and flat in
  triangle count; costs atlas memory, ghosts between frames, goes stale when
  materials change.
- Cluster LOD hierarchies (our virtual geometry): exact for solids; aggregates
  such as foliage do not simplify, and `VG_FOREST.md` records this as a limit.
- Voxel or aggregate far-field representations: better silhouettes under motion
  and from any angle; a much larger system.
- Billboard or HLOD proxy meshes: simple, visibly flat.

**Why impostors here.** They fill the recorded aggregate gap, run on raster
hardware without ray tracing, and share one mechanism for foliage, rocks and
buildings. Quality has to be shown against full geometry, not assumed.

**What scales with what.** Selection and culling: instances, on the GPU. Shading:
covered proxy pixels times march steps (overdraw is the main risk). Shadows:
covered shadow texels in updated faces. Memory: resident mips of visible
variants, under a budget. Bake: changed assets only. No per-frame CPU work over
all instances.

**Where it lives.**

| Piece | Owner |
|---|---|
| Atlas row ABI, march WGSL, bake settings contract | `plugins/vendor/meshes/api` |
| Selection, G-buffer, shadow and selection drawers | `meshes/feature/impostor` (new, `helio-pass-impostor`) |
| Asset format, bake job, component overrides, project settings | `meshes/component` |
| Registrations | `meshes_plugin` |
| Editor UI | `meshes/editor` |
| Blue noise, stochastic mask, shadow caster seam | Helio frame api and the lights plugin |
| Generated-texture streaming | SceneDB / the engine kernel, naming no kind |
| Tree-scale placement and wind | `pulsar.foliage`, through the meshes api only |

## 2a. Activation and bake lifecycle (user decision, 2026-12-04)

The feature works the way virtual geometry does (`virtual_geometry_host.rs`).

1. A switch in the mesh's details panel turns impostors on. As with
   `virtual_geometry`, the asset's setting (`MeshAssetSettings`) seeds an
   instance when it is placed, and the instance's own property then decides.
2. An impostor host in the meshes plugin follows the change journal. A wanted
   asset with no current bake gets one background job: load the stored bake if
   its key is current, otherwise bake.
3. The result is persisted before use, in a file beside the `.mesh` (user
   decision, 2026-12-04, replacing "embedded as VG data is": every mesh load
   reads the whole `.mesh`): `tree.mesh.impostor` for the asset's own
   materials, `tree.mesh.<variant>.impostor` for each set an instance assigns
   over them. The files are part of the project and ship with the mesh.
   Generated meshes, source formats and folders that cannot be written use the
   capped project cache. A shipped game reads the file beside the mesh and
   never bakes.
4. Until the bake is ready the mesh draws as before. Then the instance activates.
   A failed or refused bake leaves it as before and raises a finding.
5. The panel shows the state: off, baking (with progress), active, or failed
   with the reason.

Bake processor (D9, changed by the user on 2026-12-04): a compute bake. The CPU
builds the BVH and the atlas's views, then the GPU traces them, evaluates the
materials with the existing evaluator, resolves occlusion and filters each
texel; the CPU reads the finished texels back and makes the mips. This replaces
the first decision (CPU tracing, GPU materials only), whose round trip for every
chunk and every cut-out layer made bakes minutes long. It is not a raster
capture graph, so no orthographic view has to pass through our culling. A bake
needs an adapter; a game that ships its atlases never bakes.

Unlike VG, an atlas depends on materials as well as geometry. The key an
instance asks with covers what can be told without a renderer; what the
materials contain is the file's `materials` fingerprint (section 3a). A shipped
game, whose materials are the cooked ones, checks the geometry and baker part
only.

## 3a. As built (2026-12-04)

| Crate (in `plugins/vendor/meshes`) | What |
|---|---|
| `impostor/format` (`helio-impostor-format`) | Hemi-octahedral and octahedral view mapping, cropped frames, four RGBA8 maps with mips, the `PIMP` v3 file |
| `impostor/bake` (`helio-impostor-bake`) | The atlas plan (views and frames), the binned SAH BVH, coverage-weighted mips with per-level edge dilation, and the CPU reference tracer and march the GPU is tested against |
| `feature/impostor` (`helio-pass-impostor`) | Feature `helio.mesh.impostor`: the compute baker (`bake_trace.wgsl` and `bake_surface.wgsl`, driven by the preparation thread), atlas upload, march, `ImpostorCull` and `ImpostorGBuffer` passes, settings (`impostors`: enabled, switch pixels, per-sample leaf normals) |
| `api` | Per-view representation contract: representation rows, `mesh_impostor_takes`, instance flags |
| `component` | `StaticMeshComponent::impostor` (seeded by the asset setting), `impostor_host` (change journal, key, background bake task, `impostor_ready`), `impostor_store` (the files beside meshes, the capped cache), `impostor_materials` (the bake's batches, material slots and wait for texture levels), instance rows |

How it runs: the toggle gives the instance an atlas key (geometry, sections,
slot surfaces, the file it belongs to, baker and format revision). The host asks
the renderer for the definition of every slot's material and the files it reads,
fingerprints them, then loads the stored atlas or bakes it as a task, uploads it
and publishes it as ready.

A file stores an `Identity` of three parts: `shape` (geometry, sections, baker
and format revision), `content` (shape, slots and the file it belongs to) and
`materials` (the definitions and the bytes of the files they read). The editor
accepts a stored atlas only when `content` and `materials` match, and rebakes a
resident one when a material it was baked from changes. A shipped game never
fingerprints and never bakes: it takes the file beside the mesh when its shape
matches.
The `.mesh` cook (still in `asset_viewer`) ships the atlas files with their mesh
and warns when a mesh asset has impostors on and none. Per view, an instance whose bounding sphere projects at
or under the switch size (default 256 px) is skipped by the geometry cull and
drawn as a marched box into the G-buffer. A virtual geometry instance hands over
the same way: the instance derivation marks it (`VG_INST_IMPOSTOR`) and the
cluster cull asks the same function of the same bounds, in the frame's view only
(portal occurrences stay clusters, and instances outside the root space keep
their clusters).

Phase status:

| Phase | State |
|---|---|
| 0 | Partial: `plugins/installed/tests/impostor_acceptance.rs` compares engine frames on one synthetic mesh. Regression cases `impostor_far`, `impostor_near`, `impostor_shadow`, `impostor_traced_shadow` (meshes `regression/cases.toml`, executable `plugins/installed/examples/impostor_regress.rs`); no forest case, no full-geometry supersampled references |
| 1 | Not started |
| 2 | Format, baker, host, cache, disk budget, toggle, task and GPU material evaluation (D9) done. Findings for deforming and translucent meshes and failed bakes. Atlas files beside meshes, shipped by the cook. The details panel shows the bake state (not baked, queued, baking with progress, ready, stale, failed; `impostor_status`). Missing: block compression, `.mesh` cook move |
| 3 | G-buffer drawer with depth and velocity registered. Selection outline covers impostor instances (the select pass takes them from the batch's groups); click picking is a CPU ray against the mesh's triangles, whatever draws it. Missing: portal occurrences (they draw geometry); XR unchecked |
| 4 | Representation contract, per-view GPU selection and the virtual geometry hand-over done (the late Hi-Z phase and portal instances keep clusters). Dissolve band built (off by default; see "Earlier switch with a dissolve band"): with it the hand-over is continuous, so there is no threshold to flicker over and no hysteresis state is kept. Without it a camera moving back and forth across the switch flips the instance. Missing: instance-level occlusion culling of impostors (occluded pixels are already rejected per pixel: early depth in the raster march, the frame's depth first in the compute march) |
| 5 | Impostor casters for the sun's far faces done (section 4c). Layered transmission and shading beyond the shadow distance not started |
| 6 to 12 | Not started |

Engine frames (RTX 4090, release, 512 px, bumpy two-colour sphere, 76,800
triangles, one directional light; flat slot colours, no textures):

| Check | Result |
|---|---|
| Far, impostor against triangles | silhouette differs on 1.4 to 1.5% of pixels, luminance 1.004, mean colour difference 0.36 of 255 |
| Near, impostors on against off | identical |
| New renderer, same project | resident after 0.8 s, cache file not rewritten |

The reload took 0.8 to 5.9 s across runs. Bake times are in section 8. No pass
GPU time has been measured in the engine, so no cost is claimed.

Regression run with impostor shadow casters (same selection plus helio-pass-shadow, helio-light-api and helio-mesh-api, one test at a time): 975 passed, 10 failed, all listed in I15, 8 ignored.

Earlier regression run (release, 2026-12-05, every suite of the selection run one test
at a time): 885 passed, 12 failed, 7 ignored. `impostor_acceptance` (4),
`virtual_geometry_acceptance` (15), `virtual_geometry_dense_acceptance` (5),
`helio-mats`, `materials_component`, `helio_component` and `one_owner` pass.
The 12 failures are in I15. The suites share the process's open project and
settings: the impostor and virtual geometry suites hold a lock, so they also
run correctly in parallel; the others are to be run with `--test-threads=1`
(in parallel the render tests also run out of GPU memory).

The march differs from the reference in one measured way (the shell was 0.3 radius here for a while, raising
coverage 2 to 5% on three trees; the divergence ledger in `FOLIAGE_STORED_PLAN.md` reverted it to the
references' 0.12, and the steps to their 40, because a metric on three meshes is not a match of the look):

- **Shell 0.12 radius and at most 40 steps, as the references.** Same as the reference; no divergence left.
- **One normal drawn per sample** from the cap whose mean is the texel's averaged
  normal (the `drawn_leaf_normals` setting, on by default; off lights the
  average). Lighting the averaged normal left foliage down to 0.74 of the
  triangles' luminance; drawing from the cap gives 0.98 to 1.05 on two trees.
  It adds per-pixel normal noise that only a temporal resolve removes (I3).
  Close up (a pixel smaller than an atlas texel, a tree tens of metres away) the draw's
  cap narrows with the pixel's size in texels (`impostor_settled_spread`, under
  `settle_magnified_coverage`): a single unresolved frame (the editor's screenshot, a resting
  viewport) showed trunks as salt-and-pepper, dark where a drawn normal faced from the sun.
  The screenshot path (`capture_viewport_tile`) drew one frame with no history; as the references average
  the frames a still camera draws, it now draws `capture_settling_frames()` frames (the passes'
  `settling_frames`, 90 with the resolve) of the frozen scene before the one it keeps. Not yet seen live.

Measurements (RTX 4090, Windows; `tree_small_02`, 2.06M triangles):

  These were taken with the first, CPU baker and preview examples, both removed
  since; the atlas shape and the march are unchanged.
- Atlas: 12x12 views of 256x256 texels, 6 mips, 192 MiB raw, 85M primary rays.
- Against the triangles, 64 samples a pixel, five directions between the baked
  views, one asset, sun plus flat sky, no occlusion on either side:

| View size | Coverage ratio | Coverage error | Luminance ratio |
|---|---|---|---|
| 384 px | 0.97 to 1.01 | 0.10 to 0.15 | 1.00 to 1.03 |
| 96 px | 0.94 to 1.01 | 0.06 to 0.11 | 0.99 to 1.02 |
| 40 px | 0.96 to 1.02 | 0.06 to 0.08 | 0.98 to 1.02 |

- At 384 px the impostor is visibly softer than the triangles: its frames are 256
  texels. Selection (Phase 4) must keep a texel no larger than a pixel.
- WGSL against CPU, 40,000 random rays on a synthetic clump mesh: 14 disagree on
  hit; 19,641 of 19,661 common hits agree in distance, albedo and normal. On the
  tree, GPU coverage is 0.999 to 1.000 of the CPU's.
- March alone in compute, one coherent ray a pixel of a 1024 px view, 16 to 20%
  hits: 0.11 ms. This is not a pass time: no raster overdraw, depth write or
  G-buffer.
- Stochastic against nearest view: equal except near the top (el 82: coverage
  error 0.12 against 0.14 at 384 px). Not enough to decide D4; no motion measured.

Reproduce:

```text
cargo test --release -p helio-impostor-format -p helio-impostor-bake -p helio-pass-impostor
```


## 3. What is missing today

From a static read; line-level references were gathered by research passes and
only partly re-checked.

- No impostor, and no stochastic mesh LOD dissolve.
- `classic_suppressed` is binary, view independent and written only for virtual
  geometry. Authored LOD rewrites rows and re-sorts, so it cannot switch per view.
- Only the meshes shadow feature draws `Phase::ShadowCasters`; `ShadowPass` keeps
  its face selection private and draws the whole caster list per face. Shadow
  caching does not see a representation change.
- The G-buffer is at eight colour targets.
- TSR's stochastic widening is multiplied by stillness, so dither gets little
  history under motion. `STOCHASTIC_MASK` belongs to the TSR crate; blue noise is
  private to HLFS. `DeferredFxaa` has no temporal resolve.
- A fragment-depth shader loses early depth. The wgpu fork's HLSL backend appears
  to emit plain `SV_Depth` (no conservative depth).
- No GPU bake job service or multi-view attribute capture. `OffscreenTarget` is
  one RGBA8 image.
- Generated textures have no route into streaming demand, budget or eviction.
- The `.mesh` cook handler lives in `asset_viewer`, not in meshes.
- Meshes and foliage have no render regression cases.
- Foliage draws grass only; `mesh_or_impostor_id` is unused.
- Not established: whether an orthographic capture view works with our culling
  and Hi-Z; whether our instance path holds millions of plants (`GpuInstanceData`
  is 208 bytes per section instance, so it is expected not to); mesh part
  assemblies.

## 4. Phases

Every phase ends with the skill's report and its gate. Non-blocking issues go to
the log in section 7 and are resolved in Phase 11. Phases 1 and 2 can run side by
side; 3 needs both. 8 and 9 need 4.

### Phase 0: ground truth and measurement
- Meshes regression cases (`regression/cases.toml`): single assets and a forest
  from the `vg_stress` trees, fixed cameras at near, switch and far distances.
- Full-geometry supersampled references for each case.
- Metrics, always reported together: image error (perceptual and per-asset
  luminance ratio front-lit, back-lit, top-down), temporal flicker under a fixed
  camera path, GPU time per pass with pipelined interleaved A/B, VRAM.
- Run the reference renderer on the same machine once its assets exist.
- Gate: baseline numbers checked in; noise floor measured.

### Phase 1: frame contracts (no impostor yet)
- Blue noise becomes a frame contract; HLFS consumes it. Delete its private path.
- `STOCHASTIC_MASK` moves to the frame api with a merge rule for several writers.
- A shadow caster seam: publish the serviced face list and viewports so another
  feature draws into the same faces; per-face caster culling.
- Shadow cache identity includes representation and asset revision.
- Conservative depth in the wgpu fork for DX12 (and confirm Vulkan).
- Gate: preset pass lists and frames unchanged within noise; no GPU time regression.

### Phase 2: asset and baker
- Atlas row ABI with Rust/WGSL layout tests. Maps: base colour + coverage;
  octahedral normal; depth; AO, roughness, normal spread; transmission and
  emissive as optional layers. Formats fixed by measured error per byte.
- The baker of section 2a: orthographic views, supersampled, with AO and
  directional visibility; on the GPU, as D9 decides.
- The host, the persisted chunk and the details-panel switch with its states
  (section 2a), so a bake can be triggered and inspected from the start. The
  switch only activates drawing once Phases 3 and 4 exist.
- Coverage-preserving, frame-aware mips with dilation.
- Key: geometry, materials, textures, material instance values, settings, baker
  revision. Capped disk location in `engine_fs::disk_budget`.
- Runs as an editor task with progress and cancel, sliced to keep frames moving.
- Meshes takes over the `.mesh` cook; define the behaviour without a GPU.
- Refused with a finding in the Problems panel: blended materials, time-dependent
  graphs, skinned and deforming meshes (see Phase 10).
- Gate: deterministic bake; atlas views match direct renders within tolerance.

### Phase 3: the G-buffer drawer
- Proxy fitted to the cropped frames; march with the reference's rules plus
  adaptive steps and refinement; depth from the hit.
- Velocity and depth residual from the marched hit; two-sided transmission flags.
- Coordinate spaces, portal occurrences, mirrored and clipped views, large-world
  rebasing, both XR eyes with consistent view and noise choice.
- Selection outline and picking.
- Decide D4 by measurement: stochastic single view, three-view blend, or a hybrid.
- Gate: forced-impostor error and flicker inside agreed limits against Phase 0,
  with GPU time.

### Phase 4: selection and transitions
- A per-view representation contract (geometry, both with a fade weight,
  impostor) replaces `classic_suppressed`; delete the old buffer.
- GPU classification in indirect dispatch, with its own impostor indirect list,
  occlusion culling and hysteresis.
- Virtual geometry hands over at instance seed, including the late Hi-Z phase and
  portal instances.
- Complementary dissolve so exactly one representation owns a pixel, in the mesh,
  VG and impostor shaders.
- Authored LOD ordering defined: authored levels, then the impostor.
- A deterministic transition for presets without a temporal resolve.
- Gate: no popping or doubled coverage on the camera path; moving-camera noise
  measured.

### Phase 5: shadows
- Impostor casters through the Phase 1 seam; view chosen from the light
  direction; deterministic coverage, layered march for crown transmission.
- Representation chosen per shadow face from texel footprint, so cached faces
  stay valid. The default shadow budget does not change.
- Beyond shadow distance, baked directional visibility shades the sun term.
- Gate: shadow shape and density against geometry; static faces stay cached;
  pass time reported.

### Phase 6: streaming and memory
- A kind-agnostic route for generated textures into demand, budget and eviction.
- Always-resident base mips per variant; higher mips by screen demand, ranged
  reads, no frame stall. Devices with 16 texture slots get a working path.
- VRAM owner scopes and claims; Memory Explorer rows; quality groups and presets.
- Gate: stays under budget on a long flight; no pop larger than the transition.

### Phase 7: authoring
- Per asset: enable, hemisphere or full, views, resolution or error target.
- Per instance: `ImpostorComponent` overrides (disable, bias, shadow).
- Per project: `helio-settings` group (enable, quality, memory budget).
- Asset viewer atlas and view preview, debug views (representation, steps,
  overdraw), automatic rebake on dependency change, packaging, MCP.
- Gate: edit a material, see the impostor update; a packaged game draws it.

### Phase 8: scale and aggregates
- Compact instance sets (cell-streamed GPU records, no entity per plant) in the
  meshes api; near cells promote to full instances where interaction needs it.
- Part assemblies: a mesh made of instanced parts, expanded on the GPU near the
  camera, and understood by the baker and virtual geometry. The reference's trees
  reach 519M expanded triangles from shared parts and cannot be flattened.
- Foliage places tree-scale instances through the meshes api; wind sway matched
  between geometry and impostor, with velocity.
- Far aggregate tier: dithered thinning and canopy into the terrain surface.
- Gate: 6M plants in 8 km with frame cost flat in total instance count.
- Instance sets and assemblies are each large enough to need their own design
  note before building.

### Phase 9: rays and GI
- First: rays keep seeing the fallback triangles; check lighting agreement.
- Then: AABB proxies answered by the impostor march in ray queries. The wgpu fork
  has AABB geometry; Helio's `BlasManager` takes triangles only.
- Gate: GI and reflections match between representations within tolerance.

### Phase 10: animated and special cases
- Animated and skinned impostors (frame sets), blended materials where a faithful
  capture exists, per-instance tint and variation without rebaking, non-mesh
  producers if wanted.

### Phase 11: cleanup
- Resolve the issues log, remove temporary measurement code, update `LOD.md`,
  `VG_FOREST.md`, the descriptors, ledgers and this file's "As built" notes.

### Phase 12: the demo scene as a level
Target: the reference's default temperate forest, as
`scene/smartimposter_forest.level` in the test project
(`voxel-reference-project`). The globe, lawn and flight modes are separate scenes
and out of scope unless asked for.
- **Assets are not in their repository** (Quixel Clade and Megascans from
  Fab, whose licence the README says forbids redistribution) and the local clone
  has no `assets` folder. The user downloads them with their own account and
  the marketplace's own tool, then their converters make `assets/species/*.mtree`. Nothing from
  Fab is committed to any repository. Species: beech, alder, poplar, aspen,
  hazel, heather, huckleberry, bracken, six grasses, boulders and deadwood,
  ground surfaces.
- An importer for the converted packs (parts, textures, tints, variants).
- An export from a local copy of the reference of the terrain heights, water and
  every plant's transform and variant, so the layout is theirs rather than
  re-simulated; their cameras and fly path become level cameras.
- Terrain as tiled meshes with virtual geometry; ground blending as a material
  graph with hex tiling; rivers and lakes with the water plugin; sky, sun and
  clouds with the sky plugin.
- The test project enables `pulsar.voxel`, whose tracer caps mesh rays
  (Pulsar-Native#1741, noted in its `Pulsar.toml`): benchmark this level with it
  disabled.
- Gate: their views side by side on the same machine, with error, GPU time and
  VRAM. Proposed target: 1440p at or under their frame time at comparable quality.
- Asset download and conversion can start during Phase 0 so real species are used
  from Phase 2 on.

## 4a. Forest level and measurements (2026-12-04)

`scene/impostor_forest.level` in the test project: 1840 trees (four CC0 Poly
Haven trees, 1.1 to 2.1 million triangles each, virtual geometry and impostor
on) over 340 m on a textured height field, one atmosphere and sun. It is a
stand-in, not the reference scene (Phase 12: its Fab assets are not here). The
level was written by a one-off generator that is not in the repository. The
copies of the trees under `assets/nature` differ from their sources: leaves are
authored cut-out (the sources export them blended, which draws no leaf
shadows), and the UV set and texture transform a material reads are baked into
set 0.

Measured headless at 2560x1440 on an RTX 4090, default deferred pipeline, with
other programs using the GPU (repeats of the walk view ranged 14.9 to 18.2 ms):

| View (camera still, median GPU ms) | Impostors | Virtual geometry only |
|---|---|---|
| walk, 1.8 m | 14.9 to 18.2 | 27.1 to 28.1 |
| canopy, 28 m | 9.5 to 11.8 | 22.6 |
| aerial, 110 m | 5.5 to 6.3 | 17.9 to 18.0 |

| 900 frames walking the path, GPU ms | p50 | p95 | p99 | max |
|---|---|---|---|---|
| impostors | 14.7 | 169 | 195 | 224 |
| virtual geometry only | 35.2 | 188 | 262 | 278 |
| of which `Shadow: static layer`, impostors (369 frames) | 38.8 | 156 | 189 | 206 |

Moving, the level is not playable: the sun's cached static layer is rebuilt as
the cascades follow the camera, and shadows draw every caster as full classic
geometry (I26). The numbers with the camera still hide this.

Seen side by side, the two variants differ very little in the three views (no
error was computed for these frames; `impostor_acceptance` computes it on its
own scenes). First load bakes the four atlases and the clusters (192 to 247 s,
frames of 50 to 200 ms meanwhile); with the atlas files present the level was
ready in about 20 s. Each atlas file is 192 MiB.

## 4b. Moving-camera shadow spikes (2026-12-05)

The same walk, with per-pass GPU timings and a temporary log of the faces the
shadow pass rebuilt. Causes found, in the order they were fixed:

1. **One cascade redrew all four.** The matrix pass hashed a light's six
   matrices together, so one cascade crossing its lattice dirtied every cascade.
   Now `LightDirtyFlags` carries a bit a face and only a face whose matrix
   changed is redrawn. These GPU-detected redraws bypass the update budget
   (I31).
2. **Every static face ran every caster's vertices** (about 2.9 billion
   triangles a face here). Up to eight serviced faces a frame now cull the
   static casters to their frustum on the GPU into their own indirect list
   (`helio-pass-shadow`, `caster_cull`). The test rejects only what the
   rasteriser would clip whole.
3. Not fixed: **texture streaming invalidates every cached face** (I32), and
   **far cascades draw the whole forest as triangles** (I26).

| 900 frames walking, GPU ms | p50 | p95 | p99 | max | frames with a static layer |
|---|---|---|---|---|---|
| before (2026-12-04) | 14.7 | 169 | 195 | 224 | 369 |
| per-face redraws | 15.1 | 65 | 71 | 191 | 186 |
| and caster culling | 14.2 | 51 | 54 | 99 | 87 |

One run each, other programs on the GPU. With culling the static layer takes
about 9 ms for a near cascade and about 38 ms for a far one. The maximum is the
first rebuild after the level is ready. Two later runs of the final code, with
an editor open beside them, read p50 17.7 and 17.2, p95 66 and 64, p99 72 and
70 (near cascade about 11 ms, far about 49): the whole frame was slower, and the
earlier rows were not rerun under the same load, so compare them with care.

### Verification of the caster cull (2026-12-05)

Depth, through the real pass (`helio-pass-shadow` test `caster_cull_gpu`): 1500
boxes of random size and pose, the sun's cascades and two point lights, run
through the default graph on a device with a GPU draw count (culled faces) and
one without (every face draws the whole list). The cached static atlas is equal
bit for bit in every resident tile after the first build and after three legs of
camera motion (3.6 to 4.5 million caster texels a comparison). 203 faces were
culled, 77 of them into a partial list that still drew casters. Not covered:
coordinate spaces other than the root, cut-out materials, virtual geometry (the
forest comparison below has the last two).

Forest still views, 2560x1440, culling switched off by a temporary local edit
(removed), runs interleaved culled, unculled, culled, unculled. Mean absolute
difference of 255, with the mean difference of 16x16 block averages in
brackets; the brightness ratio is 0.9997 to 1.0004 in every pair:

| Pair | walk | canopy | aerial |
|---|---|---|---|
| culled against culled (noise floor) | 0.33, 0.38 (0.11, 0.13) | 2.34, 2.36 (0.49) | 4.08, 4.10 (0.84) |
| unculled against unculled | 0.33 (0.11) | 2.34 (0.49) | 4.09 (0.84) |
| culled against unculled | 0.33, 0.37 (0.11, 0.13) | 2.34, 2.35 (0.48, 0.50) | 4.09, 4.10 (0.84, 0.85) |
| culled against the 2026-12-04 frames | 0.27, 0.33 (0.08, 0.11) | 2.33, 2.34 (0.48, 0.49) | 4.09 (0.84, 0.85) |
| one run, 8 frames apart | 0.82 (0.25) | 2.56 (0.55) | 4.12 (0.84) |

So the differences from the 2026-12-04 frames are the views' own noise: no pair
involving culling or that date stands above two runs of the same code. The noise
is attributed to the impostors' per-frame draws of view, coverage and normal
(I3); a geometry-only floor was not measured to separate it from other temporal
noise. A device without a GPU draw count cannot render this level: the whole
unculled path lost the device in the first run (I34).

The same interleaved runs, 900 frames walking, GPU ms (the second pair ran under
a heavier load from other programs):

| Run | p50 | p95 | p99 | max | static layer p50 / p95 / max, in frames that had one |
|---|---|---|---|---|---|
| culled | 14.3 | 52 | 54 | 100 | 0.01 / 39 / 88 |
| unculled | 14.6 | 54 | 55 | 168 | 38.7 / 39 / 156 |
| culled | 19.4 | 69 | 77 | 109 | 0.30 / 55 / 97 |
| unculled | 19.0 | 72 | 76 | 227 | 50.9 / 55 / 209 |

Culling removes the cost of most static-layer frames and about halves the worst
one, but moves the walk's p95 only by 2 to 4 ms: the far cascade, which holds
the whole forest either way, sets it (I26). The 65 to 51 ms step in the table
above compared two single runs and overstates what culling did to p95.

## 4c. Impostor shadow casters (2026-12-05, built)

**How others do it.** Far foliage shadows from a representation instead of the
mesh: octahedral impostor shadow passes in other engines' pipelines (Brucks),
proxy or card casters, and in virtual shadow maps cluster LOD casters (exact
within a texel for solids, weak for leaf aggregates). A cluster or authored LOD
caster bounds its depth error; our trees' leaves do not simplify, so the atlas
is the caster, and the self-shadow problem is solved by who may cast through it.

**Choice, per face on the GPU** (`caster_cull.wgsl`, `casts_proxy`). A caster
with a resident atlas casts through it into a face only when:

1. the face is orthographic (the sun's cascades);
2. no receiver that reads the face can be a triangle of that instance: at the
   nearest distance from the eye at which it could read the face
   (`helio_light_api::csm_nearest_receiver` less its radius) the view draws it
   as its impostor (`mesh_impostor_takes_at`, the geometry cull's own rule).
   So a mesh never shadows itself through atlas depth, with no added bias, and
   the choice does not depend on where the camera is, so cached faces stay
   valid;
3. a texel of the face is no finer than a texel of the atlas.

No distance or size is tuned: cascade splits, the view's switch size, the
atlas's frame size and the face's texel decide. With the default splits the
first cascade never takes a proxy, and the second (read from 15.2 m) only for
meshes whose switch distance is inside it.

**Drawing.** `helio_mesh_api::ShadowProxies` is the seam: the impostor feature
offers a drawer, the mesh shadow pass lists the chosen instances by atlas slot
(count, lay out, list in the same cull) and calls it inside the static layer.
`impostor_shadow.wgsl` marches the light's ray and writes the hit's depth. The
view and the coverage threshold are hashed from the light-plane texel and the
instance, so a redraw writes the same depth and the filter averages to the
atlas's coverage. No slope bias is added. The atlas slot is now in every
section's representation row. Cached faces are redrawn when the atlases, the
switch or the view's projection or height change.

Setting `impostors.cast_shadows` (live, default on).

**Forest, 2560x1440, RTX 4090, one process, casters toggled and interleaved**
(impostor, triangle, impostor, triangle for the walk; GPU ms, 900 frames):

| Walk | p50 | p95 | p99 | max | static layer, redraws over 1 ms: count / p50 / p95 / max |
|---|---|---|---|---|---|
| impostor casters | 14.6, 14.7 | 23.7, 24.1 | 40.1, 40.0 | 47.2, 47.2 | 57, 63 / 9.9, 10.0 / 24.8, 24.7 / 35.2, 34.8 |
| triangle casters | 14.6, 14.6 | 51.7, 51.7 | 55.2, 55.2 | 101, 102 | 89, 90 / 38.9, 38.9 / 40.0, 39.9 / 89.7, 90.0 |

Still views are unchanged in cost (cached faces): walk 15.0 to 15.5, canopy 9.5
to 9.7, aerial 5.4.

Image error against triangle casters (means of 48 frames, two pairs each, with
the same-casters pair as the noise floor; mean absolute difference of 255,
99th percentile of 16x16 block mean luminance differences, pixels differing by
over 12, luminance ratio):

| View | triangle / triangle | triangle / impostor |
|---|---|---|
| walk | 0.17, 0.45, 0.003%, 1.0004 | 0.15, 0.50, 0.001%, 1.0002 |
| canopy | 0.41, 0.78, 0.001%, 0.9997 | 0.51, 2.6, 0.13%, 0.9990 |
| aerial | 0.64, 0.82, 0.001%, 0.9999 | 0.99, 5.6, 0.38%, 0.9975 |

The walk is at its noise floor. From above, the differences are tree shadows on
the ground whose patches are displaced by a few texels (the atlas view nearest
the light is not the light's direction) and slightly darker, grainier shadow
under the farthest trees. Crops and difference maps:
`fab-forest/morning-report/1x_*`.

Not measured: the atlas depth error in the shadow map itself (only its effect
on the final image), a per-cascade split of the remaining redraws (p95 24 ms,
p99 40 ms: which faces still draw triangles was not attributed), scenes with
instances scaled unevenly, and devices other than this one.

## 4d. Material-table refresh of cached faces (2026-12-05)

On the Fab forest (`scene/fab_forest.level`, 2560x1440, RTX 4090) a trace of
the 900-frame walk showed why the static layer redraws: 88 frames rebound the
material table (texture streaming), each invalidating all four cascades, which
the 4 Mtexel budget then redrew one a frame (about 3, 23, 131 and 4 ms).
Static caster membership and proxy state changed in none of the walk's frames;
the rest were cascades crossing their lattice.

**Now** (`helio-pass-shadow`, `material_refresh`): a rebinding marks the faces
behind. A face behind is redrawn when the table has been quiet 30 frames and
the face is 240 frames old, or once it has been behind 600 frames. Light,
caster membership and proxy changes redraw at once, as before.

Others avoid the question by caching shadow depth per page and invalidating on
geometry and light changes only (virtual shadow maps), not on texture
residency; this keeps convergence to the resident levels with a bounded rate.

Walks alternating the old and new rule in one process, GPU ms:

| Walk | p50 | p95 | p99 | max |
|---|---|---|---|---|
| redraw on every change | 21.5, 21.5 | 150.7, 151.2 | 153.8, 153.6 | 178, 177 |
| settled refresh (first form of the 600-frame rule) | 20.9, 20.9 | 25.1, 25.3 | 44.6, 151.0 | 179, 178 |
| final code, two walks | 21.1, 21.2 | 25.1, 25.1 | 150.8, 149.9 | 177, 182 |

At the walk's last pose, the frame left by the walk against the same pose with
every face redrawn (48-frame means) differs by a mean of 0.540 and 0.539 of 255
with the new rule and 0.541 and 0.538 with the old one: no difference
attributable to the rule at that pose (two redrawn frames: 0.36).

**Open at the time, resolved in section 4e.** Each final walk still had 9
frames over 100 ms in the static layer. They were then inferred to be cascade 2
crossing its lattice; the trace of section 4e found that only partly right.

## 4e. Static redraws spread over frames (2026-12-05, built)

**Trace** (same walk, a temporary log of every rebuilt face and its reason; p99
148.5, max 178.3 ms). The costly frames: the camera's jump back to the start of
the walk (step 4, every cascade moved); material-table refreshes of cascades 2
and 3 (steps 62, 436, 712); the GPU finding cascade 2's matrix moved (136, 154,
324, 526, 740: one lattice cell in x or y, and at 324 and 740 only along the
light, 30 m; 526 also refreshed cascade 1). Cascade 2 holds about 2.07e9 caster
triangles (2.6e9 while loading), cascade 1 about 3.2e8 (about 40 ms frames).

**How others do it.** Virtual shadow maps cache depth in pages, scroll them with
a snapped clipmap and spend a page budget a frame; cascade-caching engines
update far cascades on alternate frames or a part at a time, keeping the old
matrix until the new face is complete. Lattice hysteresis alone only delays a
redraw; scrolling the cache would not cover a material refresh and needs a CPU
knowledge of the texel offset, a depth shift pass and scissored sub-rect culls.

**Built** (`helio-pass-shadow`, `spread.rs`).

- A face whose casters hold more triangles than
  `ShadowBudget::static_triangles_per_frame` (setting "Shadow Redraw Triangles
  per Frame (M)", default 150, 0 off) and that already holds a shadow is not
  redrawn in place. Its matrix is frozen, one slice of the casters (a hash of
  the caster, so the slices partition them) is drawn a frame into a back depth
  tile with the atlas tile's viewport, and the finished tile and frozen matrix
  replace the published ones in one frame (`retire.wgsl`, held and swapped).
  Meanwhile the dynamic layer is drawn against the published matrix.
- The triangle count of a face is measured by the caster cull and read back.
- One redraw at a time, round robin. It is dropped if the face's owner, tile or
  light generation or the proxy set changes.
- The cascade's along-light snap is now 500 m (`CASCADE_ALONG_STEP`), so a walk
  no longer redraws a cascade for depth range alone. Only the stored depth
  changes; texel density does not.
- A receiver outside the first cascade chosen for it reads the next coarser one
  (`shadow_filter.wgsl`), which covers a published matrix that lags the camera.
- Coarser casters per cascade were not needed.

**Verified.** `caster_cull_gpu`, test
`a_redraw_spread_over_frames_has_the_depth_of_a_whole_one`: static and dynamic
atlases and published matrices equal bit for bit to unspread redraws after the
first build, three jumps and three walks, with movable casters; during a redraw
the published matrix and both layers do not change.

**Forest, 2560x1440, RTX 4090, 900 frames walking, GPU ms**, spreading off and
on alternated in one process (off still has the 500 m along-light snap):

| Walk | p50 | p95 | p99 | max |
|---|---|---|---|---|
| whole | 20.85, 20.91 | 24.35, 24.05 | 43.50, 42.19 | 178.0, 179.9 |
| spread | 20.98, 21.07 | 30.62, 30.74 | 33.46, 33.31 | 38.4, 41.4 |

The first value of each column is the final code; the second is a run before
the shader fallback (its other spread walk read max 42.2).
A slice costs about 9 ms (p50 9.1, max 10.7)
in 116 of 900 frames.

Stills p50 / p99: walk 20.6 / 22.2, clearing 16.8 / 18.1, canopy 19.6 / 21.8,
aerial 10.8 / 14.6. Mid-walk frames (every sixth step) against a whole walk
differ by a mean of 1.89 to 1.90 of 255, a second whole walk by 1.91: at the
noise floor, which is high enough to hide very small differences. Walk-end
frames against fully redrawn ones: 0.36 spread, 0.36 whole, 0.32 between two
redrawn frames.

Not verified: movables that move during a redraw, tinted glass shadows with
spreading, fast camera turns and cuts by eye, devices without a GPU draw count.

Test run of the final tree (the plan's selection plus helio-light-api,
helio-pass-deferred-light and helio-pass-hlfs, one test at a time): 1070 passed,
12 failed, 44 ignored. Ten of the failures are in I15. `batched_clear` lacked
the new binding of `retire.wgsl`; it now binds it and checks the held and
swapped modes, and passes. The other is I42.

**Virtual geometry that does not build** (looked into, not changed;
`COOK_REVISION` unchanged). hazel_C (365k triangles) stops at about 146k
triangles in 1539 clusters with about 75% of vertices locked and 22% in floating
islands; no group is accepted at level 15 even at 128 times the error limit: 32
root pages (limit 16). alder_A (1.68M) is nearly all floating islands (94 to
99.8%, locked 0.1%) and stops at about 104k triangles in 2027 clusters, level
21: 41 pages. The limits relax only when no group of a level progresses. Their
fallbacks therefore show every triangle; other trees' fallbacks show 18 to 88%
(beech A and B about 60%, C and D 19 to 24%, aspen 18 to 25%, alder B to D 38 to
60%, hazel A, B, D 72 to 88%), probably because a fallback is a cut of the same
hierarchy and stops at the same clusters (inferred). Leaf cards need a
simplification that removes or merges whole islands while keeping coverage; the
earlier thin-and-grow attempt gave no gain and was reverted.

## 4f. Traced impostor sun shadows (2026-12-05, prototype, off by default)

**Default: on** since 2026-12-07 (approved 2026-12-06 with the other parity defaults, see the header of
`feature/impostor/src/settings.rs`). The measurements and the "keep it off" verdict below are the 2026-12-05
prototype's, before that decision; its accuracy table has not been measured again (I55).

Setting `impostors.traced_shadows` (changing it rebuilds the renderer graph) takes the trees out of the sun's shadow maps and traces
their atlases per pixel instead. `impostors.traced_shadow_block` 2 traces one pixel of each 2x2 a frame.

**As built** (`helio-pass-impostor`, `traced.rs`):

- **Which casters** (`mesh_traced_caster`, `helio-mesh-api` `TRACED_SHADOWS_SNIPPET`, the one rule the trace and
  the shadow caster cull share): static, impostor representation with a ready atlas, root coordinate space, atlas
  slot below 128, world radius at most 64 m. `ShadowProxyState::traced` makes the caster cull leave exactly these
  out of the sun's orthographic faces. Everything else (terrain, grass, meshes with no atlas or one not resident,
  movables, which keep casting geometry into the dynamic layer, point and spot faces) keeps its shadow maps.
- **Grid** (GPU, `ImpostorTraceGrid`): 512 x 512 cells of 8 m in the plane across the lights' primary sun
  (`helio_light_api::DIRECTIONAL_LIGHTS`, row 0; no grid when it casts no shadow), the window snapped by 512 m round
  the camera. (It scanned the light list for the brightest light with a shadow index before 2026-12-10, which a
  ray-traced sun has none of: with `shadows.sun_mode = rays` nothing was ever traced.) A ray towards the sun is one
  point of that plane, so it reads one cell and walks nothing, whatever the sun's height or the world's up (the
  reference's ground grid with a pyramid of tree tops walks cells, further the lower the sun). A GPU key (sun,
  window, atlas revision, caster count, and the object batch's static order word, `SHADOW_CASTER_COUNTS[5]`, and its static move count, `[6]`) decides
  through indirect dispatches whether it is built again; otherwise the frame costs four small dispatches. The trees
  name instance rows, so the key must move in the very frame the batch re-sorts them: the order word hashes each
  static caster with its sorted position, written by that frame's run. A run that only moves objects re-gathers their
  placements without a re-sort, so the gather counts the static rows it finds somewhere new (word 6, copied from
  the batch's sorted-position buffer); movable objects do not count. The batch's CPU
  `shadow_static_generation` is a readback frames late and does not see a re-sort of the same casters (a material
  swap, an object added before them), so the grid marched other objects' rows for every moved tree (#2277).
- **Trace** (`ImpostorTrace`, Lighting inputs): per G-buffer surface within the cascades' reach, each listed tree's
  sun-facing view marched from the sun's side, front crossings and a coverage decision per 0.12 R layer, 16
  thresholds a march, up to 40 steps and 5 refine steps. Averaged over up to 16 frames through the frame's pixel
  history; a pixel with little history borrows from its 3 x 3 neighbourhood on the same surface. Written as
  `directional_visibility`, multiplied into an earlier occluder's for the same sun, so terrain shadows and traced
  tree shadows combine in the deferred lighting.
- **Nothing exists while off**: a graph built with the setting off has none of the passes. Their shaders,
  layouts and pipelines are made on a task, inside the device's error scopes. A rejected shader is logged,
  `impostors.traced_unavailable` counts it, the casters stay in the shadow maps and the graph runs on. The
  casters leave the faces only after a frame that traced them. The tracer asks for the frame's pixel history
  where its pass stands.
- **Debug views** (category Mesh Impostors, only with the setting on): 72 traced term, 73 casters listed per
  grid cell, 74 casters marched, 75 march steps. **Stats** `impostors.traced_*`: casters, references, dropped references, cells used, longest
  cell, builds, sections waiting for an atlas, casters left to the maps, grid and image bytes, unavailable.
- **Tests**: `tests/traced.rs` (every receiver's ray through the GPU grid against a brute force march of every
  caster, high and low sun, 2400 casters with every excluded kind: no ray differs), `tests/traced_backends.rs`
  (every pipeline on Vulkan and DX12; a rejected shader is an answer), `tests/shaders.rs` (naga, all four).

**Captures (2026-12-22, #2217).** A capture (water's planar reflection, the only secondary view there is) left
the once-a-frame grid pass out of its graph and so never traced, while its sun maps had no traced casters either.
With `impostors.traced_shadows_in_reflections` (default off) its graph has `TracePass::for_capture`: the grid comes
from the buffers the frame's grid pass publishes (none on a frame with no casters, so nothing is dispatched), the
lookup is the same bounded one, there is no history (one frame's 16 thresholds are the coverage, so it is noisier
than the main view) and no earlier occluder's term. GPU test (written 2026-12-25, not yet run):
`impostor_acceptance.rs`, `a_reflection_capture_traces_the_casters_when_asked`. HLFS no longer exists (deleted
whole), so it needs nothing. Fog reads the coarse map below.

A capture used to inherit everything its requester had published, so it sampled the main view's screen-space
`directional_visibility` (and history, occlusion, sun visibility) at its own pixels. A view graph now takes only the
frame's work: what `once_per_frame` passes write, what the host supplies, and what is declared with
`RenderGraph::declare_frame_resource` (the voxel terrain's sun occlusion); `helio-core`, `tests/views.rs`.

**Fog (#2217): built 2026-12-25, not compiled or run.** A small shared coarse sun-visibility map that the fog
samples, off by default, no tracing per fog sample.

- **Contract** (`helio-light-api`, `coarse_sun.rs`): `coarse_sun_frame` (axes across the sun, window corner, texel
  size, the distance within which the maps still hold the casters, the sun's shadow index) and `coarse_sun_map`
  (per texel the height towards the sun of the occluder and the share of that sun line it stops), the WGSL lookup
  `coarse_sun_visibility`, and `CoarseSunPublished`, the build-time marker. A reader builds the lookup in only where
  the marker is present, so otherwise its shader and bindings are unchanged.
- **Producer** (impostor feature, `traced/map.rs`, `traced_map.wgsl`, node `impostor_coarse_sun`): one bounded sun
  line a texel over the tracer's grid (instance and placed casters) from 2048 to 3072 m below the eye, once a frame, only while a reader demands the frame
  row. The window moves by 64 texels; it is built again only when the grid's key, the window or that start changes, decided on
  the GPU. Settings `impostors.fog_shadows` (off, needs `traced_shadows`), `fog_shadow_resolution` (512),
  `fog_shadow_reach` (512 m each way).
- **First reader**: ray fog's march over the shadow maps (`ray_fog_mapped_coarse.wgsl`). The ray-query march meets
  the meshes itself and is unchanged. Volumetric fog does not read it yet.
- **Known limit**: within the maps' kept range the lookup reads 1, so placed casters (in no shadow map) cast no fog
  shaft there.
- **Limits.** Placed casters (stored plants) are left out: by default they are in the sun's faces
  (`foliage.stored_traced_in_maps`); with that off, fog does not see them. A texel holds one height, the crown centre
  of the highest caster on the line, so a sample above it is lit however many lower casters it passed. Receivers
  nearer than the first traced cascade's split read the maps only.
- **Cost, by count, not measured.** 2 MiB at 512 x 512; a build is 262,144 lookups, each at most 512 references and
  the pixel step budget; nothing but the decision dispatch while the key is unchanged; a moving sun builds every
  frame. A fog sample reads four texels.
- **Tests**: `helio-light-api` (frame layout), impostor `tests/shaders.rs` and `tests/traced.rs`
  (`the_coarse_map_holds_what_every_caster_stops_of_its_sun_lines`, GPU), ray fog `tests.rs`
  (`the_coarse_sun_march_validates_and_only_it_binds_the_map`). The picture with fog has not been looked at.

**Placed casters (2026-12-10, stored foliage).** Casters with no instance row are offered to the tracer through
`helio_mesh_api::TracedCasterSource` (`ShadowProxies::offer_traced`): on a frame the grid builds (`dispatches`
word 0), after the instances' `gather` and before `allot`, each source records its own dispatches that append
`TracedTree` rows with `instance = TRACED_PLACED` and their own placement (frame-space `origin` and the 3x3
matrix to mesh space as nine snorm16 over a half float, `size` and `home`: any turn, stretch or mirror) and add to the cells' counts. The grid's rows
(`TracedFrame`, `TracedTree`, 64 bytes now, `mesh_traced_cells`, `mesh_traced_placed`/`_home`) moved into
`TRACED_SHADOWS_SNIPPET`, the one place both sides read them (layout test `wgsl_rows::the_traced_grid_rows_match_the_rust`).
`fill` runs over the whole tree list (its own dispatch word), so it covers the sources' casters. A source's
revision folds into the grid key. Placed casters cast into no face, so every receiver traces them, including
those nearer than `traced_near` (where the cascades keep the instances' casters, which are skipped there); with no
cull leaving instance casters out of the faces only the placed ones are listed, and the receivers' reach is the
window less half a snap (1792 m) instead of the last cascade. The stored foliage offers its plants as such a source
(`foliage/feature/place`, `stored_traced.rs`, `stored_traced.wgsl`; setting `foliage.stored_traced_shadows`, on,
and `foliage.stored_traced_casters_k`, 1024): one lane a plant of the stored cells the window reaches, only on a
building frame. The lights' canopy cover stand-in starts past `shadows.sun_far_cover_from` (1800 m) so it does not
shade what the tracer already shades.

**Grid cell size and the world origin (2026-12-10, second parity pass).** The grid is 512 cells across; a cell's
side is the setting `impostors.traced_cell_metres` (8 m default, 4 to 32, rebuilds the renderer), handed to the
builder in `GridParams.cascades.y` (f32 bits) and to the trace through `TracedFrame.u.w` as before; the reach is
`traced_reach(instances_traced, cell)` (8 m: 1792 m, 16 m: 3584 m). A wider cell lists the plants of a window four
times the area (the casters grow with the square) and a ray tests more casters a cell; the trace's per-pixel
cost and the rebuilds (every 64 cells of eye travel) are otherwise the same. **Fixed:** the grid holds casters in the
frame's space but its build key had no world origin, so after the origin moved with the eye (a jump between
stations) the window could come out the same, nothing rebuilt, and every ray missed every caster (debug view 74
black, no traced shadow anywhere: the "first capture after a setting change showed no traced shadows" of the
stored-foliage plan, and later a persistent one). The origin's bits now fold into the grid's revision.

**Fixed 2026-12-05:** a tree built between two edits of `traced_grid.wgsl` held a reserved word (`from`); the
pipeline was then made inside the graph build, so the whole default Deferred pipeline failed with the setting
off. Hence the lazy, scoped creation above.

**Measured 2026-12-05** (forest level, 2560x1440, RTX 4090, DX12; images `Downloads\fab-forest\morning-report\7x_*.png`).

*Two prototype defects found and fixed first:*

- Turning the setting on in a running renderer did nothing: the graph had the history's passes after the tracer
  (placed by GI, a later reader), so the tracer returned early every frame and the casters stayed in the maps;
  only the grid ran (so `impostors.traced_casters` looked right). The setting now rebuilds the graph (trade-off:
  a toggle is a rebuild, 20 to 50 s on the memory-starved forest runs, not timed on a free card).
- Debug views 60, 62 and 63 were already taken (60 materials' shading cost, 62 and 63 the path-traced reference,
  which then ran and made 600 ms frames). They are 72 to 75 now.

Tests (`installed_plugins`, `impostor_acceptance`): `traced_casters_leave_the_sun_faces_and_come_back` (a sphere:
22,961 caster texels off, 0 on, bit-equal faces after off again; tracer images present; debug modes unshared) and
`with_traced_shadows_off_the_frame_is_one_that_never_had_them` (off after on against never on: mean 0.063 of 255,
two never-on renderers 0.071; an opaque sphere's traced ground shadow overlaps the triangles' by 96.8 %).

*Conditions, which limit the timings:* other programs held 13.3 GB of the card (the running editor about 10 GB of
dedicated memory) and the engine needs about 8 GB, so it was oversubscribed: `GBuffer` took 9 to 14 ms against
1.2 ms in the 6x run, and a walk still 38 ms against 22.4 ms. Absolute frame times are about 1.7 to 2 times too
high; pass differences are indicative. Toggling in one process was unusable (after rebuilds, passes moved by
12 ms and later frames took 890 ms), so off and on each ran in their own process, once, with repeats inside it.

| Still, GPU ms p50 / p95 / max | off (two) | on (two) | on, block 2 |
|---|---|---|---|
| walk | 38.2 / 44.9 / 57.5, 38.0 / 44.7 / 57.3 | 40.0 / 45.5 / 54.8, 39.2 / 45.7 / 52.5 | p50 39.5 |
| clearing | 30.1 / 36.2 / 45.8, 30.4 / 36.9 / 44.7 | 31.4 / 37.2 / 48.6, 31.6 / 37.5 / 56.7 | p50 31.4 |
| canopy | 28.9 / 35.7 / 45.3, 29.0 / 35.8 / 42.0 | 30.5 / 37.0 / 45.2, 30.7 / 36.9 / 45.9 | p50 30.2 |
| aerial | 17.3 / 22.1 / 32.2, 17.2 / 21.9 / 33.0 | 18.7 / 24.1 / 28.4, 18.6 / 24.3 / 26.2 | p50 18.6 |

| Walk, 900 frames | p50 | p95 | p99 | max | shadow pass mean | trace + grid mean |
|---|---|---|---|---|---|---|
| off (two runs) | 45.2, 45.5 | 55.8, 56.0 | 61.0, 60.5 | 83.9, 75.0 | 1.56, 1.52 | 0 |
| on (two runs) | 45.5, 45.3 | 53.6, 53.3 | 59.3, 57.5 | 69.5, 67.3 | 0.18, 0.16 | 1.21, 1.22 |
| on, block 2 | 45.3 | 53.3 | 59.3 | 70.2 | 0.17 | 0.99 |

- Passes: `ImpostorTrace` p50 on the stills walk 1.02, clearing 0.93, canopy 1.52, aerial 1.57 ms (block 2: 0.83,
  0.75, 1.26, 1.39). Cached stills pay it for nothing. In the walk, off spends about 8 ms in each of about 150 of
  900 frames on spread sun redraws; on has none of those slices.
- Grid: 0.09 ms a frame unchanged, 0.15 ms p50 (max 0.16) on 16 forced builds. 21,279 casters, 226,000
  references, longest cell 37, none dropped or left to the maps.
- VRAM: grid 38 MiB, tracer images 32 MiB. Whole-card peak 21,374 MiB on against 21,120 MiB off; the other
  roughly 180 MiB were not attributed.

*Accuracy: the traced image is wrong in the foliage.* Reference: shadows `ultra`, 1024 MB (2048 was not tried, for
memory), 2048 tiles, 1024 updates, 64 Mtexel, no triangle budget, triangle casters. 8 x 8 box-averaged luma against
it (mean absolute difference of 255 / share of boxes over 8 / mean signed):

| View | off (current default) | default maps, triangle casters | traced |
|---|---|---|---|
| walk | 1.9 / 5 % / +0.2 | 2.4 / 7 % / +0.4 | 4.9 / 22 % / -3.7 |
| clearing | 2.8 / 9 % / +0.8 | 3.4 / 11 % / +1.1 | 5.2 / 22 % / -3.0 |
| canopy | 3.2 / 11 % / 0.0 | 3.2 / 11 % / +0.1 | 10.7 / 43 % / -9.7 |
| aerial | 4.0 / 17 % / -0.6 | 3.8 / 15 % / -0.1 | 15.0 / 54 % / -14.1 |

Looking at the crops (`7x_walk_crop_*`, `7x_aerial_crop_ref_off_on`): shrubs and the sun side of crowns that are
lit in the reference are near black when traced. Open ground is close (aerial meadow 1.2 against 0.4, walk
foreground 1.6 against 1.2), with tree shadows of similar place and shape. Likely cause, not proven: a surface on a
tree marches its own tree's atlas, whose sun-facing view does not agree with the drawn surface, and the coverage
decision at every 0.12 R layer compounds. The sphere test cannot show it (opaque), and `tests/traced.rs` compares
the grid with a brute force of the same march, not with triangles. Temporal noise (on against on) equals off
against off at every camera. Block 2 against block 1 is within that noise on stills; motion was not judged.

*Verdict:* not a net win, keep it off. Estimate for an RTX 3060 (4090 times 2.5 to 3, not measured): trace and
grid cost 2.5 to 5 ms at 1440p; cached stills pay 3 to 5 ms more; the walk's median and mean are unchanged (shadow
saving about 1.4 ms on the 4090, tracer cost 1.2 ms); the walk's p95 falls by perhaps 6 to 7 ms. Nothing was
optimised: no waste without a quality cost showed (grid builds are cheap; block 2 saves 0.2 to 0.3 ms), and the
march has to change for accuracy before its cost is worth tuning.

## 5. Decisions to confirm

One at a time, before the phase that depends on it.

| Id | Decision | Recommendation | Phase |
|---|---|---|---|
| D1 | Decided, changed: a file beside the `.mesh`, capped cache otherwise (section 2a). Accepted cost: one more file to move, rename and commit with the mesh | decided | 2 |
| D9 | Decided, changed: compute bake, tracing and materials on the GPU (section 2a) | decided | 2 |
| D2 | Conservative depth: change the wgpu fork, or accept late depth on DX12 | Change the fork | 1 |
| D3 | Atlas channels and optional layers (memory against fidelity) | Decide from Phase 2 measurements | 2 |
| D4 | View reconstruction: stochastic, blended, hybrid | Measure; do not assume | 3 |
| D5 | Built: stochastic per light-plane texel, stable across redraws (section 4c); keeps the expected coverage a threshold would not | to confirm | 5 |
| D6 | Rays against raster mismatch until Phase 9 | Accept fallback triangles | 4 |
| D7 | Transition without TSR | Deterministic fade in a wider band | 4 |
| D8 | Default atlas memory budget | Scales with adapter VRAM | 6 |

## 6. Gates for every phase

`just arch`, `cargo test -p one_owner`, contract layout tests, clippy and the
touched crates' tests, installed pass lists and render acceptance, submodule pin
checks. Submodules merge dependency-first. New crate: workspace members,
`render_features()`, `pulsar-plugin.toml`, `ledger.toml`, `meshes/AGENTS.md`
commands.

## 7. Issues log

| Id | Issue |
|---|---|
| I1 | `impostor/bake` has its own SAH BVH; `component/src/mesh_spatial.rs` has a median-split one. One owner: move picking onto the baker's and delete the other |
| I2 | Atlases are raw RGBA8 (16 B a texel, 192 MiB for one tree) with 8-bit depth. Block compression and a depth precision measurement are needed before any scene uses them |
| I3 | Drawn normals add noise under a temporal resolve; a preset without one (D7) needs a deterministic alternative |
| I4 | Views near the top of a hemisphere atlas are the weakest (smeared leaves at el 82) |
| I5 | Resolved: every mip level is dilated on its own |
| I6 | Resolved: the preview examples are removed |
| I7 | `just arch` was not run: no Python in the agent shell |
| I8 | Resolved (section 8): textures, material graphs and cut-outs are evaluated |
| I9 | Resolved: a stored atlas carries a fingerprint of every slot's material definition and the files it reads (`MaterialAsset::inputs`), so an edited material or texture rebakes it, in a running editor too (section 3a, file format v3) |
| I10 | Resolved: atlases of `.mesh` meshes are files beside them and ship. Open: packaging cannot tell whether a stored atlas is current (only a renderer tells what materials contain), it never bakes, and an instance that assigns materials on a mesh whose asset setting is off gets no warning when its atlas is missing. Renaming a mesh in the editor leaves its atlas file behind (it is rebaked) |
| I11 | Each resident atlas is about 192 MiB raw on the GPU and again in host memory, with no streaming or budget (up to 1024 slots). Turning the toggle on for many meshes can exhaust VRAM |
| I12 | Virtual geometry instances now hand over in the frame's view (`impostor_acceptance`: far cluster view shows no clusters). Open: shadows and portal occurrences draw geometry; virtual geometry outside the root space never hands over; the selection outline covers impostor instances (Pulsar-Native#2213) |
| I13 | The switch is a hard cut |
| I14 | Resolved: the `meshes_component` tests pass |
| I15 | Failing for reasons outside this work (2026-12-05). The same way on the committed tree: `a_mirrored_mesh_shows_its_outside`, `a_realtime_viewport_keeps_rendering_animated_content`, `an_idle_scene_encodes_nothing_and_an_edit_wakes_it`, `a_cut_out_casts_the_shadow_of_its_leaves_only`. The same way in test builds of 2026-12-02, before this work: `portals_show_their_destination_in_every_runtime_until_disabled` (Standalone, 361 pixels), `demand_measured_by_the_feedback_passes_trims_resident_textures` (its level is the user's Coin Town), `widgets_are_in_every_shipped_pipeline_and_absent_when_disabled` (`selection_mask` has a drawer and no opener), the `catalog` and `traits` undeclared trait definitions. `api_statics` names two statics that are in the materials' committed api. `classify_with_undrained_transitions_panics_in_debug` cannot panic in release |
| I16 | The shared FXC test support uses `std::fs`, which clippy warns on; `meshes_component` tests already have `std::fs` clippy errors in `mesh_cache.rs` |
| I17 | Mostly resolved by the compute bake (section 8). The editor's bake still advances at most 4 batches a drawn frame; a cook with no frame loop need not |
| I25 | Not measured: the bake pass's GPU time a frame, and whether a multi-million triangle mesh with many cut-out layers (up to 4 batches of 192 layers a frame) stays under the driver's watchdog |
| I18 | Resolved (#2215): a bake waits for the tiles it reads ("Materials a bake takes" below) |
| I19 | Resolved (#2215): an emission layer for meshes that glow. Open: the far mean look (the points past the impostor) carries no emission |
| I20 | A bake is evaluated by the renderer whose host started it. If that renderer stops drawing without being dropped, other renderers wanting the atlas wait for it |
| I21 | Untested: the refusal when the texture budget never gives a level or the tiled pool a tile (it takes the 120 s stall), a whole bake of a tiled texture, two renderers sharing a bake, a host dropped mid-bake |
| I22 | Resolved: `plugins/installed/tests/impostor_acceptance.rs` runs as it is, with a mesh-file case |
| I23 | Seen in the textured test's triangle frame: pale rims around the cut-out's holes that the impostor does not have. Not investigated |
| I26 | Mostly resolved by impostor casters (section 4c): walking p95 51.7 to 24 ms. Open: near cascades still draw full classic geometry (about 10 ms a redraw), a second cascade takes proxies only for meshes whose switch distance is inside it, and virtual geometry has no cheaper near caster |
| I27 | The mesh importer reads only UV set 0 and ignores `KHR_texture_transform`; assets that use either import with wrong textures |
| I28 | The forest places one entity per tree; scale beyond thousands needs Phase 8 |
| I29 | `render_acceptance`, run serially, has one more failure that moves between runs: `a_rigid_frames_meshes_move_with_it_in_the_frame` (mesh not drawn) in one full run, `a_fisheye_lens_widens_the_render_and_the_lens_crops_it_back` (no depth change) in the next; each passes three times alone. Both runs had other builds on the machine. Not attributed: the harness renders a fixed number of frames while pipelines and assets arrive off the frame, and whether the impostor passes' compiles lengthen that was not measured. 2026-12-05, after section 4b: the serial run also failed `a_portal_shows_the_decals_of_the_far_side` (depth differs with decals) beside the fisheye one; both passed twice alone. The harness still waits a fixed number of frames: it needs a readiness signal from the renderer (pipelines compiled, assets bound), which it does not expose |
| I30 | Resolved: `helio-pass-mesh-rays` is in the selection and its GPU suite passes (15, 1 ignored), `a_hit_s_surface_is_the_g_buffer_s_at_the_same_pixel` included. The 17:16 failure of 2026-12-04 fell between edits of that day's hit kernel and its test |
| I31 | A cascade or light the GPU finds moved is redrawn without being charged to the shadow update budget (the CPU only learns of it two frames later), so several faces can redraw in one frame. Metering them would delay a moving light's shadow by the readback latency: a decision for the user |
| I32 | Resolved for rate (section 4d): a material-table rebinding no longer invalidates cached faces at once; a face behind the table is redrawn once it settles, or after a bounded time. Open: no exact test of whether a cached face sampled a level that changed, so a face can hold the older cut-out level for up to 10 s of frames at 60 fps; material row edits that rebind nothing still redraw nothing (as before) |
| I35 | Impostor casters: only the caster cull chooses them, so faces past its 8 regions and devices without a GPU draw count draw triangles. A second camera with a taller view than the main one, and instances seen through a portal, can draw triangles of a mesh that casts through its atlas into a cascade they read. An instance whose impostor is turned off keeps its proxy shadow in cached faces until they redraw, unless its edit moves the static caster generation (not checked) |
| I36 | No GPU test compares proxy and triangle depth on a synthetic scene; the forest A/B of section 4c is a one-off harness |
| I33 | The caster cull covers the static layer only, at most 8 faces a frame; faces past that draw the whole list. Its lists take 20 bytes a static caster row a region. Resolved: culled and unculled faces are compared bit for bit (`caster_cull_gpu`, section 4b) |
| I34 | Without `MULTI_DRAW_INDIRECT_COUNT` (so with no caster cull either) the forest level loses the device on an RTX 4090 while loading; the cause (most likely a frame past the driver's watchdog) was not established. Devices without a GPU draw count need the far casters of I26 or a bounded static rebuild |
| I37 | Spread redraws (section 4e), accepted costs to confirm: a distant cascade's new depth appears about 14 slices and 2 to 4 frames of readback later (cascade 2 of the forest); the walk's p95 rises from about 24 to 31 ms; a redraw holds a back depth texture reaching the tile's far corner (4 B a texel, size on the forest not measured), 147 KB of frozen matrices and a one-region caster cull; movables are redrawn into a held face every frame of a redraw. Devices without a GPU draw count do not spread. The default of 150 million triangles a frame was chosen on an RTX 4090 |
| I38 | Camera turns faster than the old face covers (estimated about 0.25 degrees a frame sustained over a cascade 2 redraw) leave receivers to the next coarser cascade; after a cut or teleport distant cascades refresh over up to about 40 frames, and where the coarsest is stale too the receiver is lit. Helio has no camera-cut signal; with one, a cut could redraw in place |
| I39 | The coarser-cascade fallback is only in the surface lookup (`shadow_filter.wgsl`); fog and lens flare lookups do not have it |
| I40 | The triangle budget bounds triangles only: alpha-tested fill, proxy marching and the final swap are not metered |
| I41 | Virtual geometry root pages of alder_A and hazel_C, and weak foliage fallbacks (section 4e) |
| I42 | `a_played_voxel_world_renders_as_the_editor_shows_it` failed once in the run of section 4e (embedded game against editor at the near-ground pose: mean difference 1.37 of 255, limit 0.87; foliage brightness, not edges) and passed twice when rerun alone with its sibling selection; it passed in earlier full runs. Not attributed, and not run against the tree without section 4e |
| I43 | Forest level, water plugin: a bounded `WaterVolumeComponent` (100 x 3 x 596 m) gave frames of 100 to 500 ms (2560x1440, RTX 4090: walk p50 365 ms, clearing 448, canopy 121, aerial 124), card VRAM peak 19.3 GB, and the clearing view drew as underwater with the camera above the surface. Removing it restored about 21.7 ms. Cause not investigated; the level uses a plain glossy ribbon mesh instead |
| I44 | Forest level, clouds: near cumulus show ripple stripes. Jittering the traced lattice with interleaved gradient noise in `cloud_trace.wgsl` did not remove them (change reverted), and extinction 14 against 40 made no difference. Cause unresolved |
| I45 | Virtual geometry, distant foliage: young aspens at 44 to 63 m show leaf cards far larger than their 0.07 to 0.19 m leaves, and distant grass shows yellow flecks. Likely the card merging of coarse levels (`merge_cards`, `vg/build/src/simplify.rs`) under-reporting its error; not proven. A fix changes cooked output. Since cook revision 19 (2026-12-23) card merging is gone (`thin`, `VG_SHAPE_FIDELITY.md`); the symptom has not been looked at again |
| I46 | Forest level, aerial perspective is weak: raising Mie scattering from 0.004 to 0.09 barely changed the stills. Possibly little backscatter with the sun behind the camera; not verified against a reference |
| I47 | Forest level, memory and load: card VRAM peak 15,175 MiB (including about 3.7 GB of other programs) against 14,324 MiB in the earliest run of the same pass, so the engine alone is probably above a 12 GB card (impostor atlases 2.9 GB on disk, none reduced or streamed). The scene was ready after about 330 s against about 135 s before the far trees (15 atlases at about 320 s against 61 s); why atlases now take longer was not traced. 474 virtual-geometry fallbacks never clear (I41) |
| I48 | Forest level, global illumination: about 2 ms GPU (canopy 20.39 against 18.42 ms, walk 22.82 against 20.81) for a mean difference of 3.8 and 2.1 of 255 (walk noise about 1.9). The project setting is unchanged |
| I49 | Forest level, far terrain: its baked albedo carries the river bed colour up one distant hill (visible in the canopy view) |
| I50 | Resolved: traced shadows measured on the forest (4f, 2026-12-05), on an oversubscribed card; absolute frame times need a rerun with the editor closed |
| I51 | Resolved: `impostors.traced_shadows` applied live never traced (the history's passes stood after the tracer); it rebuilds the graph now, with tests that require the tracer's own images. Earlier "on" runs, before and after the first live fix, showed mapped shadows |
| I52 | Traced shadows, known limits: volumetric fog and other shadow-map readers lose the traced trees' shadows (ray fog reads the coarse sun map with `impostors.fog_shadows`); reflections trace only with `traced_shadows_in_reflections`; no traced shadow past the cascades' end; casters over 64 m or past slot 128 stay in the maps; sun faces past the 8 cull regions would still draw the trees (double shadow); the reference list is capped at 8 M (counted when it drops). The faces' exclusion is now tested on a GPU |
| I53 | Resolved: the full selection and `caster_cull_gpu` were run (see I54) |
| I54 | Full selection, 2026-12-05, first run: 966 passed, 13 failed, 7 ignored. Eleven are in I15 or of I29's kind; `a_camera_lens_defocuses_the_frame_and_follows_its_enabled_state` and `authored_lod_is_ignored_while_virtual_geometry_is_active` are new names that passed on rerun alone (not attributed). Second run, after the fixes: 970 passed, 11 failed, 7 ignored; all eleven are in I15 or of I29's kind (`a_portal_shows_the_decals_of_the_far_side` passes alone) and the two new names passed |
| I55 | Open, blocks any use of traced shadows: foliage is far darker than every shadow-map result (4f accuracy table) |
| I56 | `helio-pass-vg-cull` `cull_shader_compiles_under_fxc` takes about 10 minutes: FXC needs 323 s for `cs_traverse` without the impostor test and 340 s with it |
| I57 | A graph rebuild on a card near its memory limit can leave the renderer paging (890 ms frames after on/off toggles on the forest with the editor open); not investigated whether the old graph's resources are freed before the new ones are made |
| I58 | Nothing checks that two passes do not claim one debug view id (found by the tracer's collision); only the tracer's four are tested |
| I59 | Open (#2216): far crowns get less direct light than the same trees as geometry. `impostor/bake/tests/crown_light.rs` shades one leaf set both ways on the CPU (triangles, and the baked atlas through the reference march). In it the crown's lighting and the atlas's normals do not lose direct light (the crown lobe gives more than leaves do); the atlas's points lie off the leaves' own surfaces, so with no shadow bias they see less of the sun, and with 5 cm they do not. Contact shadows with the plane normal from depth are modelled too (`crown_light`, 2026-12-25): both lose 14 to 49% to the march, about equally, and the atlas keeps 1.27 to 1.37 times the leaves' direct light, so they are not the cause in the model. Not modelled, so not ruled out: the shadow atlas's own bias and caster faces, the traced term, real leaf cards. Next: in the editor, compare the two with the Shadow Heatmap (debug view 10) |

### Choices made while the user was away (to confirm, one at a time)

All are local and reversible; nothing is committed.

1. Shell 0.3 instead of the reference's 0.12 (measured above). Returned to 0.12 on 2026-12-09 (divergence ledger row 1): the 3-tree coverage metric did not justify the difference.
2. Normals drawn from the texel's distribution by default; made a setting on the user's instruction.
3. New crates `impostor/format`, `impostor/bake`, `feature/impostor`.
4. Raw RGBA8 maps for now; defaults 12x12 views, 256 texels, 3x3 sub-samples,
   4 occlusion rays.
5. Switch at 256 projected pixels, the atlas frame size.
6. Atlas cache cap 16 GiB, 1024 entries.

Traced impostor shadows (4f), to confirm one at a time before any default changes: fog loses the traced trees'
shadows; shadows are a 16-frame average (noise on disocclusion, lag on moving light); `traced_shadow_block` 2;
casters over 64 m or past 128 atlas slots stay in the maps; no traced shadow beyond the cascades' end (1400 m);
changing `traced_shadows` rebuilds the renderer graph; the tracer's debug views exist only with the setting on;
reflections trace only with `traced_shadows_in_reflections` (off).

## 8. GPU material evaluation (D9)

Built 2026-12-04. Decided: the ray tracer and the bake share one material
evaluation (user decision, 2026-12-04).

Step 1, built: `helio_mats::compute` (Plugin_Materials `api/`) owns programs,
compiles, the sort by program, material bindings and dispatches; the mesh ray
tracer's surface pass is its first user (`HIT_KERNEL`). It is a module of the
materials' api crate, not a crate of its own, because the impostor may depend
on another kind's api crate only, never on a feature crate. Ray GPU tests
pass unchanged; hit-pass timings are no slower than before.

Step 2, built: the impostor's own kernel over the bake's hits, first fed by a
CPU tracer, then by a compute tracer (D9). The choices:

1. Cut-outs, decided (user, 2026-12-04): the bake traces again. A ray whose
   hit the material rejects is traced on from that hit, for as many layers as
   there are, and not capped by hits recorded in advance. A batch with rays left
   after its layers is run again with twice as many, up to 192.
2. Textures, decided (user, 2026-12-04): the bake uses texture streaming. It
   requests the levels its footprint needs and waits for them, with no second
   copy of a texture. The streaming budget bounds how fine a level can get: a
   bake whose textures never reach the level asked for saves no atlas, says
   why in the Problems panel and leaves the mesh drawing its geometry.

### As built

- The bake is one compute pipeline in the `ImpostorBake` node
  (`feature/impostor`, `bake/`): primary rays of a batch of texels through a
  software BVH walk, then layers of material evaluation and further tracing,
  occlusion rays from the hits, and a filter into 64-byte texels. Only the
  finished texels are read back. Its buffers (the ray buffers alone about
  230 MiB) are held only while a bake runs.
- A host queues batches on its renderer's `ImpostorRuntime`, up to 16 ahead
  once the first is accepted; the pass records at most 4 a frame, once every
  program they name has compiled (never the table-driven stand-in). A mesh
  whose slots are all opaque tables skips material evaluation on occlusion rays.
- Sky visibility (2026-12-10, `bake_visibility_rays`, default 12): after its
  occlusion rays a sample traces that many rays uniform over the sphere through
  the whole mesh (2.2 radii, cut-outs passed as for any occlusion ray), and the
  texel's stored occlusion is multiplied by `mix(0.3, 1, v)` (`crown_sky_light`, the near
  plant's rule: CLADE_PLAN "Crown sky occlusion"), `v` the reference's
  visibility fit `a + 2/3 b.y` (the mean of `V(L) (1 + 2 L.y)`: sky seen,
  weighted about up). SmartImposter keeps the fit in a fourth map and applies it
  in the hit shader; a rooted plant only turns about up, so `v` is one number a
  texel and folds into the occlusion channel, which (like the reference's `ao`)
  scales only the sky's light: no new map, no format version, no runtime read.
  The blocked rays share the sample's `blocked` word (occlusion count in bits
  0..8, visibility count 8..16, weights in 16ths 16..32). The option joins the
  stored identity only when above 0, so atlases baked without it keep theirs and
  every atlas bakes again once with it.
- Material occlusion (Plugin_Meshes#48, bake revision 6): a texel's occlusion also holds the material's own
  (`SurfaceData::ao`, what the near drawers write to the G-buffer), carried beside the emission's blue in the
  bake result and in the sample's `covered` word: no new buffer or map.
- `impostor_materials` (`component`) maps slots to material rows and programs
  and accepts a batch only when every texture level it read was resident both
  when it was sent and when it came back. Otherwise it asks the residency for
  the levels (`helio_component::texture_demand::{held, submit}`) and runs the
  batch again. After 120 s of drawn frames without progress the bake fails with
  the reason, which reaches the Problems panel.
- A texture's own settings (group bias, size limit) bound what is asked: the
  atlas shows what the mesh's triangles can show.
- A single-sided material has no surface on a ray that meets it from behind, as
  the drawers cull it.
- A host that goes away mid-bake abandons it; the next host wanting the key
  bakes it. A host loads or bakes two atlases at once.

Verified against the CPU reference tracer (`feature/impostor/tests/bake.rs`):
the same atlas twice, a solid seen from between the views, and rays through 40
sheets of holes. The tracing shader compiles under FXC.

Engine frames (RTX 4090, release, 512 px, bumpy sphere, 76,800 triangles, one
directional light), from a temporary harness (I22):

| Check | Flat slot colours | Graph materials, 1024 px texture, lower half cut out |
|---|---|---|
| Far, impostor against triangles: pixels covered differently | 1.5% | 8.0% |
| Luminance ratio | 1.006 | 0.983 |
| Mean colour difference (of 255) | 0.35 | 1.36 |
| First bake | 4.0 s | 7.9 s |
| Batches, run again | 325, 0 | 326, 1 |
| First bake with CPU tracing, for comparison | 58 s | 172 s |

The harness draws frames far less often than an editor does, so these times are
paced by it. No GPU time of the bake pass has been measured (I25).

## Staged atlas upload, no host copy, one atlas a device (night 2026-12-06, step 2c)

As built (`helio-pass-impostor`, `meshes_component::impostor_host`):

- **Staged upload.** An atlas's textures are made when a renderer first binds
  it (`AtlasGpu::new`, nothing uploaded) and filled by `AtlasGpu::advance` a few
  slices a frame (whole rows of a map's level, `Cursor`), through
  `helio_core::upload::write_texture`, from the impostor pass's `prepare`. The
  per-frame size is the project setting `impostors.atlas_upload_mb` (live,
  default 4; 0 is the old behaviour, every level in one frame). An atlas is
  drawn, and its instances switch to it (`impostor_ready`), only once its last
  slice is up (`ImpostorRuntime::mark_resident`): until then the meshes draw
  their geometry, as they did while it loaded.
- **No host copy.** The host's `Atlas` keeps only `Loaded` (shape, byte count,
  a weak reference to the texels). The texels go to the first renderer that takes
  the atlas and are released with the last slice. A renderer that needs the
  atlas after that finds the textures on its device; one that finds neither
  starves (`ImpostorRuntime::starve`) and the host loads the atlas again from
  its `.impostor` file (the same path as a material change).
- **One atlas a device.** `AtlasGpu` is shared through a process registry keyed by
  (mesh content, load version) and checked against the device; each renderer
  only makes its own bind group. The runtime holds the `AtlasGpu` so a graph
  rebuild does not upload again. The Memory Explorer row and the VRAM claims
  now count one set of textures a device (they counted one a host).

Expected bytes (derived from the 15 atlases of the forest, 3,019,161,600 B,
not measured after the change): host RAM after load about -2.88 GiB (the
transient while a pair loads, about 770 MiB, is unchanged); VRAM with N
renderers on the one device -(N-1) x 2.88 GiB; `atlas_bytes` unchanged; no frame
writes more than 4 MiB of an atlas (about 1 ms of copying, derived) against
192 MiB, so the 114 to 300 ms frames at atlas settle should go; an atlas takes
48 frames (0.8 s at 60 fps) to come up, two at a time.

Not verified on a GPU (the GPU belonged to another run): the frame times, that
no frame shows a tree missing between the geometry and the atlas (the
`impostor_ready` publication follows the last slice by one to two frames while
the atlas is already bound), the debug views 149-157 on an atlas that is still
coming up (they show it as waiting), and the three GPU tests in
`feature/impostor/tests/staged.rs`, written and compiled but not run.

Trade-offs to confirm (one at a time):

1. **Atlas upload budget, default 4 MiB a frame.** Visible: a loaded atlas shows
   about 0.8 s later than before (its trees draw geometry until then). Cost: none
   per frame beyond 4 MiB of copying. `atlas_upload_mb = 0` restores the single write.
2. **A renderer without textures or texels reloads the atlas from its file.**
   Cost: a read of the 192 MiB file (a task) when a second renderer on another
   device opens the level after the first had its texels released. Not seen on
   the one device the editor uses.

## Atlas streaming within the memory budget (#2214, built, not compiled or run here)

As built (`helio-pass-impostor`, `meshes_component::{impostor_host, impostor_residency}`):

- **Levels, not a second format.** An atlas can be held without its finest
  levels (`AtlasTexels::from_level`): frame, square and mip count shrink
  together, so no shader changes. The coarse tier (`coarsest_base`, frames of at
  most 64 texels where the sides divide exactly) always stays.
- **Demand, measured on the GPU** only while a budget is set
  (`impostor_demand.wgsl` in the cull pass): per atlas slot, the widest any
  listed instance is drawn, over the object batch's lists and every offered
  source's, at most 64 instances a band and slot a frame (rotating), read back
  without waiting.
- **Policy** (`impostor_residency::plan`): budget 0 keeps everything whole.
  With a budget, nothing is made coarser while everything fits; past it, atlases
  no view drew for `SHRINK_DELAY` (the texture streaming's, 4 s) go first,
  longest first, then levels finer than sampled (one level of margin), last what
  is sampled. The coarse tiers stay even past the budget. A finding names each
  atlas held softer than the view asks.
- **No pop.** Another resolution is read from the `.impostor` file (the block
  compressed form where there is one) in a task, one at a time, frees before
  grows, and goes up in the staged slices while the old textures stay drawn
  (`ImpostorRuntime::replace`, `swapped`). An atlas is never missing.

Not done: only resolution streams, not map types (all four maps are marched);
the file is read whole, not by level range; the atlases bind their own textures,
so this does not go through the SceneDB texture store's demand.

Trade-offs to confirm (one at a time):

1. A budget now softens atlases instead of drawing those meshes as geometry.
2. Demand sees the views' draw lists, not the shadow casters': an off screen
   caster's atlas may be coarse under pressure, and its shadow with it.
3. An atlas never measured (all of its meshes drawing geometry) is coarse under
   pressure, and soft for a moment after they first switch.
4. During a swap both textures are on the device, so the budget is passed by up
   to one atlas until the old one is let go.
5. A budget costs one compute dispatch a list a frame and a 4 KiB readback.

GPU tests (not run): `feature/impostor/tests/{staged,demand}.rs`. Not verified:
the frame image and load memory on the forest level (#2211), the swap on a real
scene, the cost of the demand dispatch.

### Night 2026-12-06, step 2d: memory and spikes (writer), choices to confirm one at a time

Built behind a setting, default unchanged:
1. Hidden level tabs free their renderer: `editor.viewport.hidden_release_seconds` (default 0 = off). Above 0, a
   tab hidden that long frees its renderer's GPU resources and rebuilds them when shown (seconds of hitch on show);
   tabs that start hidden build only when shown. Which N, and should the default leave 0?
2. Texture cap precedence (finding, resolved by #2261): `streaming.max_texture_size` used to be read only by the
   Custom preset, so under `auto` (High on any desktop GPU) colour and normal maps loaded at 4096 whatever the cap
   said. The cap now clamps every preset: the smaller of the preset's size and the cap wins, Ultra's no limit gets
   the cap, and `0` there disables the cap. With the shipped default of 2048, High and Ultra therefore resolve to
   2048 unless the project raises the cap or sets it to 0. Custom's `-1` keys still inherit the cap and an explicit
   group key wins over it.
Built without a trade-off (no visible change): water's ocean (about 27 MiB of FFT textures) is allocated when water
first joins the frame and freed when it leaves (`LazyOcean`); the file manager's folder listing and the layout file
write run in editor tasks.
Not built, needs a decision: foliage placement (173 MiB with no foliage in the level) is shared by `Arc` with the G-buffer
pass built beside it, so freeing it while the level has no foliage needs the graph to hand such buffers over through
the resource registry instead of constructor-cloned `Arc`s: a new seam. Rebuild-free setting changes need each pass to
read its setting each frame; the rebuild now logs which settings caused it so each can be moved to `live`.

## CPU frame and load attribution (night 2026-12-06, step 2a, measured)

Fab forest, 2560x1440, RTX 4090, four fresh-process runs interleaved (ray queries off, on, off, on), pipelined with two frames in flight. Full tables: `fab-forest\night\attribution.md`.

- The walk is GPU-bound: `render_frame` 5.1 ms CPU, per-pass GPU sum 26.1 ms, frame interval 26.4 ms (synced 31.9 ms: the old "cpu 39-43 ms" included the wait). The pass sum is within 1% of the interval in all four cameras. With ray queries on: CPU 11.9 ms (`ray_scene.prepare` 3.2, `queue.submit` 3.1), GPU 29.9 ms.
- CPU is 99% attributed by scopes already in the engine (profiler scopes read in process); reading them costs nothing measurable.
- The level load is dominated by two render-thread frames: `World::attach_gpu_mirror` 165 s (the replay of the whole populated world into the mirror; the harness populates the world first; the editor's order is not verified) and `virtual_geometry.apply` 64 s (all instances swapped in one frame under the scene write lock; audit S5/S6). Together about 245 s of the 310-360 s until ready. Settled load spikes: `impostors.sync` up to 93 ms, `Texture::cooked_for` up to 23 ms and `Texture::cook_from_source` up to 17 ms on the render thread, atlas upload 7-30 ms.
- Scopes added (no behaviour, no setting): renderer host `prepare_frame` (`helio_follow_pipeline`, one per host part, `helio_scene_read`, `helio_scene_payloads`, `helio_apply_render_settings`, `helio_ground_clip_range`, `helio_view_overscan`, `helio_coordinate_spaces_sync`) and the meshes host part (`meshes: scene read lock`, `meshes: impostor settings`, `impostors.stream`, `virtual_geometry.apply` with its write-lock wait).
- Open: the inner split of the 165 s (needs a rebuilt `scenedb_impl.dll` with a scope per archetype in `replay_gpu_mirror`); whether the editor pays the replay at open.

## Load-frame spikes (night 2026-12-06, step 2b, spikes WP2 / impl-diff WP5)

Goal: no frame of a level load takes a long time on the render thread. Attribution (step 2a): of a 310-360 s load,
165 s was frame 0 inside `World::attach_gpu_mirror` and 64 s was frame 2 inside `virtual_geometry.apply`.

Cause found by reading, not by profiling (the inner split was never measured): a mesh instance's `vertices` and `indices`
are `#[gpu(content_id = "geometry_key")]` fields, interned once per content id. Every further instance of the same
content is a refcount bump, but `InternedVarLenPool::intern_locked` still hashed the instance's whole payload
(`fingerprint`, a diagnostic that catches two different payloads under one id) on every hit: tens of MB of vertices and
indices per instance, about 1-2 ms and, per tree, about 7 ms (165 s / 21.5 k trees). The replay of a populated world into
a new mirror (`attach_gpu_mirror`) and each swap that rewrites a mesh component (`virtual_geometry.apply`) both go through
it.

Built (SceneDB submodule `crates/external/scenedb`, used by path, so no rev to bump; the code is generic and lives in
`scenedb_api`, compiled into the consumer, not in `scenedb_impl.dll`):
- `InternEntry::source` keeps the address and length of the slice the fingerprint describes. A hit from that same slice
  is the same bytes and is not hashed. A hit from another allocation is hashed once; when it matches, the entry adopts
  that slice, so its next hits are free too; when it differs, the once-per-id collision warning fires as before and the
  first writer's bytes stay. Test: `interned_var_len::a_hit_from_the_slice_on_file_is_not_hashed_and_another_allocation_is_checked_once`.
  Limit: a freed payload whose address is reused by different bytes under the same id would not be flagged (a diagnostic only).
- `VirtualGeometryHost::apply(world, budget)` makes swaps until `budget` is spent (at least one a call), in order; the
  rest stay queued (`has_swaps`) for the next frame. The scene write lock is held for the budget, not for all swaps.
  Setting `virtual_geometry.swap_budget_ms` (project, Rendering / Virtual Geometry, default 4, 0 = all in one frame).
  Tests: `a_swap_budget_spreads_the_swaps_over_calls`, `the_swap_budget_reads_and_clamps`.

Trade-off to confirm (visible only while loading, nothing at rest): with a 4 ms budget the instances switch from their
full geometry to the fallback over several frames instead of one, so a forest of 21 k trees takes seconds of frames to
finish swapping. Which default (4, or 0 to keep the old single frame)?

Not built, measured small: `Texture::cooked_for` / `cook_from_source` on the render thread (max 23 ms and 17 ms in 27 frames
of a load; 0.4 s in total), `impostors.sync` identity per changed mesh (JSON plus two hashes, microseconds an instance,
max 93 ms in one frame), `SharedTextures::trim` (1.4 ms). The audit's per-mesh memo of `impostor_key` needs the slot and
section data hashed to look it up, which costs about what the key does; left until a measurement shows it.

Verified so far: the CPU tests above pass (`virtual_geometry_host::` and `vg_settings::`, release). Not yet measured: the load timeline after the change and the new SceneDB GPU test (the GPU lock was held by another job). Expected, unmeasured: frame 0 falls from 165 s to the replay's remaining per-row work (marking rows, one private section write per instance); frame 2 from 64 s to the budgeted frames. Measure with `fab-forest\tools9\cpu.sh` and compare `World::attach_gpu_mirror` and `virtual_geometry.apply` with the 165 s and 64 s above.

### Correction: the upload budget is per unit of time, not per frame (night 2026-12-06)

The first version sent `atlas_upload_mb` (4 MiB) every frame. A forest harness
never became ready: while an atlas is missing its trees draw as virtual geometry
and frames take seconds, so 15 atlases x 48 frames of that length is past any wait.
Fixed in `frame_upload_budget`: the setting is the bytes of a 60 Hz frame, scaled by
`max(1, frame time / 16.7 ms)` (frame time is the larger of the graph's
`delta_time` and the wall time since the pass last prepared, so a host that sets no
delta time is covered; scale capped at 4096; 0 stays "all at once"). An atlas is up
in about 0.8 s of wall time whatever the frame pace (a 3 s frame carries all 192 MiB
at once: one copy of about 0.1 s inside a 3 s frame). Nothing else waits on a
frame count: `impostor_ready` follows the last slice by the one to two frames a
derivation takes. Tests: `the_upload_budget_grows_with_the_frame_time_and_zero_stays_zero`
and `a_slow_frame_finishes_an_atlas_in_bounded_wall_time` (`feature/impostor/src/lib.rs`).
Trade-off 1 above now reads: an atlas appears about 0.8 s after it is loaded, at any frame rate.

### Bake pacing and cost (2026-12-07)

**Pacing.** Bakes no longer run in a renderer's frames: they are prepared on the preparation thread
(`.agents/ASSET_PREPARATION.md`), which also removed the per-frame batch pacing and the `ImpostorBake` node the
sections above describe.

**Cut-out layers.** A batch records a trace, a material evaluation and a resolve per see-through layer, whether or not
a ray reaches it. Measured on 8000 blades (RTX 4090, 16 batches): all rays done by layer 16, yet a batch took 5 ms at
24 layers and 26 ms at 192 (GPU and recording). One ray running out used to double the layers of every batch after
it. The shader now reports the deepest layer that had a ray (`BakeAnswer::deepest`); later batches record a few more
than that (`cutout_layers`), and only the batch that ran out is traced again at twice as many. Same texels
(`tests/layers.rs`). The bake's log line says how deep its rays went. Not measured: a whole level.

**Interrupted bakes carry on.** Accepted batches are kept, exactly as traced, as segments in
`.pulsar/cache/impostor/<content>.v<format>.partial/` (`impostor_progress`), written every 2 s or 16 MiB, checked
against the mesh, options, materials and textures, and removed once the atlas is saved. Closing the editor or
switching level loses about two seconds. Up to 52 bytes a covered texel (under 500 MiB for a 256 px, 12 x 12 atlas),
within the cache's 16 GiB.

Still open: the bake's material programs compile once a session (about 20 s before the first batch in the user's
forest), and 36 occlusion rays a texel are traced (4 a sub-sample); fewer would change the atlas.

## Earlier switch with a dissolve band (night 2026-12-06, step 5, impl-diff WP3, built, off by default)

Setting `impostors.dissolve_band` (project, Mesh Impostors; a fraction of the switch width, default 0 = the instant
hand-over of before; rebuilds the graph like `switch_pixels`). The knob that moves the switch is the existing
`impostors.switch_pixels`; the band only hides the hand-over.

How it works (one rule, one owner: `helio-mesh-api`, `api/src/shaders/representation.wgsl`, "Dissolve band"):
- An instance whose projected width is `r` switch widths (`mesh_impostor_switch_ratio`) keeps its geometry for `r > 1`
  (the geometry cull and the VG cull are unchanged) and is also drawn by the impostor for `r < 1 + band`
  (`mesh_impostor_draws_at`, used by `impostor_cull.wgsl`). In the band each pixel belongs to exactly one of them:
  the geometry's level `mesh_dissolve_level` falls from 32768 to 0 across the band; a pixel is the geometry's where its
  dither value `mesh_dissolve_mask(pixel, key)` is under the level, the impostor's otherwise. All integers, so the
  different shaders agree exactly. The dither is a 16x16 Bayer order shifted by an instance key (`mesh_dissolve_key`, a
  hash of the object row's bounds centre, the same bits in every drawer), so neighbours do not dissolve in step.
- Who discards: the impostor's fragment (`impostor_gbuffer.wgsl`, `impostor_dissolved`); every virtual geometry raster
  stage through `vg_dissolved` beside the portal chain clip (`vg_bindings.wgsl`: the hardware raster's two fragment
  stages, the 64-bit SW kernels and the tile fallback), compiled in only with a band (`VG_DISSOLVE` override, set by
  `dissolve_constants`; without it the default raster is the one without the test); the classic geometry's fragment
  (`gbuffer.wgsl`, `MESH_DISSOLVE_BAND` override, the level and key travel in the `chain` varying that only portal
  occurrences otherwise use). `ImpostorSwitch::dissolve_band` carries it to every consumer; the VG raster's uniform grew
  from 32 to 48 bytes (`VgRasterParams`, layout test updated), the impostor's `Globals` and `CullUniforms` took the
  switch (the cull's `_pad` became the band).
- Not covered: portal occurrences (a chain draws the geometry whole), the shadow casters (they keep the switch rule),
  the temporal resolve is not told. The dither moves each frame where the view's projection is jittered (the
  temporal resolve averages it into the blend) and stands still where it is not (`mesh_dissolve_frame`), where a
  moving pattern only shimmers.

Measured (night\switch-dissolve.md, Fab forest walk, 4090, 2560x1440, pipelined, fresh process each, atlas budget 0):
default 256 px 27.4 GPU ms, 847k VG clusters emitted a frame; the band adds only impostor time (+0.4 to +0.7 ms at
256 to 384 px for a band of 0.5) and does NOT lower the VG cost: the cull still emits every cluster of an instance in
the band, the raster just discards pixels. The savings come from the switch size alone: 384 px 21.8 ms (400k clusters),
512 px 19.3 ms (253k). Smaller switches (192, 128, 96) cost 35.8, 56, 70 ms.

Trade-off for the user's one-at-a-time confirmation: **which switch size and band by default?** Nothing changed; the
defaults stay 256 px and band 0. A band of 0.5 with 384 px costs 22.1 ms against 27.4 and hides the pop in the images
saved beside the report; the price is softer trees from 384 px (impostors are softer than the atlas frame past 256) and
the band's extra impostor time. Not verified: motion (the pop is judged from stills; a 300-frame dolly through the band
is the acceptance check in WP3 and was not run), the debug view 140 shows the overlap as a speckle of both colours by
design, and exactly one representation per pixel is by construction, not by a GPU readback test.


### Night 2026-12-06: sun penumbra (writer), full report in night\sun-penumbra.md

Built, default unchanged: a directional light's `source_radius` is now its disk's angular radius in degrees (the sun is
0.27) and `shadow_softness` scales the penumbra (1 = physical). `LightSourceRow::of` writes the tangent into
`GpuLight::inner_angle` (a directional light has no cone); `shadow_filter.wgsl` `sample_cascade_shadow_sun` does a blocker
search and a filter whose width is the blocker's distance from the receiver times that tangent (hard at contact, soft
under a tall caster), with the receiver's own depth slope so a wide filter does not shadow it with itself. Taps are the
shadow quality's `pcss_blocker_samples` / `pcss_filter_samples`; reach is capped at 24 texels of the face. Radius 0 (the
default, every saved level) takes the old path. Before this, `source_radius` and `shadow_softness` fed no shader, and the
sky's `sun_angular_radius_deg` only sizes the sky's disc.

Trade-offs for the user's one-at-a-time confirmation:

1. **Give the shipped sun a physical radius by default (0.27 degrees)?** Visible: every tree, wall and pole shadow
   softens with its height. Nothing changed; the radius stays 0 in saved levels and the sun presets.
2. **One authored sun size.** The sky's `sun_angular_radius_deg` (disc), the light's emitter disk radius (flare, default
   2.5) and this `source_radius` are three copies. Make the light's the one the sky reads?
3. **The older per-cascade PCSS at High/Ultra (`pcss_light_size`, 2 to 16 "metres") is kept for lights without a radius.**
   It is not physical; retiring it makes High/Ultra shadows of a radius-0 sun hard. Retire it?

### Night 2026-12-06: physical sun shadows (shadows agent), report in night\shadows.md

Against Cycles (sun-only direct term, Blender 5.2) the sun shadows leaked 20-30% sun inside true shadow and had a soft
constant ~18 cm edge at the contact (Sponza 75 degree sun, mobile_test cubes). Causes by experiment: cascade tiles are
1024, not 2048, by default (`ShadowBudget::largest_face`: res^2 x 3 must fit `update_texels_per_frame` = 4 M); stacked
biases (1 texel constant depth shift, normal offset of filter-radius texels, raster slope bias 2.0, minimum filter radius
1.5-3.5 texels); High/Ultra PCSS (`pcss_light_size`) removed shadows outright (shadow factor 1.00). Changes (uncommitted):
- `shadow_filter.wgsl`: one sun path, receiver-plane depth bias (slope x half texel + quarter texel), minimum filter half a
  texel, blocker-distance penumbra; the older per-cascade PCSS and `pcss_light_size`/`enable_pcss` are deleted
  (answer to trade-off 3 above: retired).
- meshes `shadow` pipeline: raster depth bias removed (the receivers carry it, once).
- `LightSourceRow::of`: a sun with `source_radius` 0 takes the real sun's radius (0.2679 degrees); `shadow_softness` 0 is
  a hard edge (answer to trade-off 1: the physical radius is the default; still a confirmation item).
Not changed: the 4 M update-texel default. 2048 cascades need `shadows.update_megatexels` >= 13 and `memory_mb` ~1024
and halve the remaining comb along grazing edges (1024: ~2x larger teeth; the teeth scale with the texel). Tried and
removed: the receiver plane from the geometric (depth-derived) normal and a geometric back-face cut: no change in the
teeth, slightly more false-lit pixels. Ray-traced sun shadows: built, next section.

## Sun shadows: ray-traced tier and the paged virtual shadow map (night 2026-12-06)

Design, numbers and sheets: `night/shadows-virtual.md`. The sun's shadow has two quality routes above the cascade maps; both
reuse existing seams.

**Ray-traced sun (built).** Setting `shadows.sun_mode` (`helio_light_api::SunMode`) = `rays` (default; `maps` where the device has
no ray queries) | `maps`. Since the lighting rewrite's r6 the sun is the direct pass's: `direct_infinite` (Plugin_Lights,
`feature/direct`) traces one ray a traced pixel to a point of the sun's disk through the frame's ray streams, denoises the visibility
and packs it into `DIRECTIONAL_VISIBILITY`, times an earlier occluder's term for the same sun (the impostors'). Deferred takes that
as the sun's whole shadow. The disk is `GpuLight::shape.y`, one size for the maps, the rays and the shading. With `maps` the kinds
that draw into the maps are answered from them and the others (voxel terrain) still trace (`Stream::from_shadow_maps`). Cut-outs are
alpha-tested with the meshes' shared `cut_out_shadow`, at most `MAX_CUT_OUTS` a ray (further ones dim it by their
material's mean coverage). A shadow ray never meets the far canopy's boxes
(`RAY_MASK_SURFACES`); past `shadows.sun_far_cover_from` the cover grid dims the sun instead (`CANOPY_COVER_SNIPPET`, in the pack
stage). The sun ray pass that did this first (`SunRayPass`, with `sun_ray_samples`, `sun_ray_cut_outs`, `sun_ray_range`,
`sun_volume_shadows`) is deleted: Helio `rendering.md`, "What the review of r1 to r6 found".

**No maps for a traced sun nobody samples (2026-12-07).** The forest drew the sun's cascades (4.7 ms average, 14 ms
redraw bursts on a 4090, from a recording of the user's editor) while the lighting read none of them. The shadow
allocator (`shadow_casters.wgsl`) now gives the primary sun no faces while the direct pass is in the graph
(`DirectBuilt`) and no pass declares the frame demand `helio_light_api::SUN_SHADOW_MAPS`. Demanded by: fog with live media,
transparent layers drawn last frame, tinted shadow casters, a live lens flare, and any view whose sun is not traced (the
graph now counts its view graphs' demands as its own). Without a ray scene or a ray pass the maps are drawn as before.
**Rule: a new pass that samples a directional light's maps must declare that demand.** A reader that appears gets the maps
back with the usual fade-in (12 frames) after one full draw. Other suns keep their maps.

**Cut-out alpha stays resident (2026-12-07).** Shadows of leaves came and went with where the camera had been. Rays alpha-test
cut-outs from the finest resident level, but rays are no view: texture feedback never named those textures, so once no raster
sampled one (a tree drawn as an impostor, or off screen) it fell to the coarse tier (128 px) after the shrink delay, thin
leaves read below the cutoff and let the sun through. `WorldRayScene::stream` now asks every frame for the finest level of the
base-colour texture of every cut-out surface; the texture budget still limits the level. Cost: those textures stay in video
memory as they already were whenever the camera was near. **Rule: a texture read by something that is not a view must be
asked for by its reader.** Not changed, and also a source of shadows that appear as the camera approaches: meshes past
`ray_tracing.culling_radius` (300 m) spanning less than `culling_angle` (1 degree) are not in the ray-traced scene.

**Paged virtual shadow map (partly built).** The sun already has a virtual clipmap contract (`helio_light_api::sun_occlusion`: pages,
epochs, filter, coarser fallback) produced only for voxel terrain (`voxel/.../sun_pages.rs`); mesh casters become a second producer of
the same contract, not a second structure. Built: the depth-driven request step (`SunPageRequests`, `sun_page_requests.wgsl`: each
G-buffer pixel asks for the pages at the level whose texel is about its footprint) and the shared `sun_occlusion_request` snippet
(`SUN_OCCLUSION_REQUESTS_SNIPPET`; the voxel pass's private copy is deleted), with a CPU reference
(`SunOcclusionFrame::request_bits`) and a GPU test (`tests/sun_page_requests.rs`). Also built (#2245, not yet compiled or run): the CPU
per-page caster cull, `helio-pass-shadow-matrix` `sun_page_casters` (`pages_of`, `cull_pages`: capped lists of the casters each
requested page covers, cost following the casters' covered pages; no pass calls it). Not built: drawing mesh casters into physical
pages from those lists, moving the page manager out of the voxel crate, and sampling; nothing of the mesh side is in the
graph, no setting, the default path is untouched.

**Orthographic face cut, CPU reference only (2026-12-25, not yet verified by a run).** `helio-pass-vg-cull` `reference`:
`OrthoFace` (a shadow face as a box, unbounded along the light) and `project_error_ortho` (the same error at every
distance) choose the clusters of an instance a face draws: no hysteresis, no depth or Hi-Z test, the four side planes
only, resident parents standing in for missing groups and no page requests. `vg_cull.wgsl` has no orthographic mode yet,
so no frame uses it.

## Surface response: graph normal frame, specular AA, detail layers (night 2026-12-06, realism surface)

Diagnosis in `night/surface-diagnosis.md`. Two bugs found and fixed, five material-graph seams added.

Bugs (every imported material is a graph, so these hit all of the forest and Sponza):

- A graph's `normal_map` node (PSGC `pn_normal_map`) built its tangent frame from screen derivatives. Virtual
  geometry's shade, the impostor bake and a ray's hit run without them (`explicit_gradients` zeroes every
  derivative), so the node returned the geometric normal: no normal map on any VG mesh (all near trees), and
  none in their impostor atlases or GI hits. The graph adaptation (`materials_component::graph`) now replaces
  that helper with `material_graph_normal_map` (`material_surface.wgsl`), which decodes on the mesh's tangent
  and bitangent sign (`MaterialInput`) like a material's own normal map (`material_tangent_space_normal`, one
  decode for both). A mesh with no tangent gets a frame from its normal instead of NaN.
- A graph's roughness replaced the default path's specular anti-aliasing: shiny detail shimmered. The graph body
  now runs `specular_aa_roughness` on the graph's roughness: the normal maps' mean length (Toksvig 2005; Neubelt
  and Pettineo 2013; noted by `material_graph_normal_map`) and the geometric normal's turn (Kaplanyan et al.
  2016). On for every graph; identical to the default path. A graph material's look changes slightly (shinier
  detail is widened), which is the correction.

New graph nodes (the materials' own catalogue, `graph_nodes.rs`, no PSGC change, no new UI): `detail_normal`
(UDN blend, Barre-Brisebois and Hill 2012; tile the overlay with `texture_transform`), `micro_roughness`
(two-octave value noise, default amount 0.25 at 8x), `instance_color` (value and hue by a hash of the
instance, default 0.08), `instance_roughness` (0.1), `grazing_gloss` (roughness lowered to 35% less edge-on,
default 0.35). An unwired amount takes the default; a graph that uses none compiles as before. The importer
writes `grazing_gloss` and `instance_color` into graphs it imports as foliage stencils (blended base colour
that is a stencil: `add_foliage_response`), which is the only graph it changes.

Defaults and trade-offs:

- The instance key is set only by virtual geometry's shade (`inst.object_row + 1`). The classic raster path,
  ray hits and impostor atlases leave it 0 (no variation): an impostor is one baked atlas per mesh, so a far
  tree does not vary and its tint can differ from the same tree near by by up to the amount (8% value, 0.08
  rad hue). Varying the impostor draw needs the instance key in its shading pass: not done.
- `grazing_gloss` is a roughness change (a narrower lobe toward the silhouette), not a sheen term: the
  G-buffer has no sheen field (realism-feature-map C8b, not recommended). The Fresnel term stays the lighting's.
- Parallax or relief: not built. The graph is fragment-only and the VG shade writes no depth; a parallax node
  would shift UVs without moving depth, shadows or the silhouette, which reads as a decal on bark and stone.
  The AAA routes are tessellated displacement (needs a displacement-capable geometry path) or a baked
  height-to-normal detail layer, which `detail_normal` provides at no extra cost.
- The detail overlay's texture is a normal-use texture (data, not sRGB) and never fills the row's normal role.

## Night 2026-12-06: foliage translucency (writer), choices to confirm one at a time

What was built (details in `.agents/MATERIAL_IMPORT.md`, "Thin surfaces that let light through"):
a material graph's output property `transmission` (0 to 1) makes its surface the frame's two-sided
one, so the deferred lighting lights the back of a leaf with each light's own shadow; the row
carries the share (`class_params.x`, `FLAG_TRANSMISSIVE`) for the rays, the voxel drawer and the
impostor bake, whose atlas already stored it (`BakeResult.transmission`, the fourth channel of the
surface texture, so no channel was added and `impostor_gbuffer.wgsl` needed no change).
A graph without the property compiles, keys its atlases and shades exactly as before.

Update 2026-12-10 (all-foliage lighting audit, `.agents/FOLIAGE_STORED_PLAN.md`): the share now runs to
`helio_mats::TRANSMISSION_MAX` (8, a multiple of the colour), bounded by energy in the frame's
`surface_transmission_bound` (colour plus light through at most one). The atlas stores it over
`helio_impostor_format::TRANSMISSION_SCALE` (8; WGSL `IMPOSTOR_TRANSMISSION_SCALE` of `mesh_impostor_mean`), decoded in
`impostor_gbuffer.wgsl`, the mean rows and the far points; atlas `FORMAT_VERSION` 4.

Choices to confirm:
1. **Leaf share 0.4 on the forest's 16 tree leaf materials** (`assets/fab/trees/*/*_leaf.material`,
   property set in the saved graph, the same place `blend` and `alpha_cutoff` live; no importer rule,
   because glTF has no thickness and an alpha-stencil rule would turn every cut-out texture into a
   leaf). Grass and the far cards are untouched. Visible effect: backlit sun-lit leaves.
   The tree atlases were baked again once (their identity changed): 16 files of about 200 MB.
2. **No UI field.** The property has no editor field (like `blend`/`alpha_cutoff`): a field needs a
   `transmission` pin on PSGC's `fragment_output`, and a new pin changes the generated source of
   EVERY graph, which re-bakes the impostor atlases of every project. Choose: pin and a one-off
   re-bake, or keep the property.
3. **The lobe stays Lambert** (view-independent). A forward-scatter lobe needs the BSDF furnace
   test to accept a non-Lambert back lobe (audit question 7); not built.
4. **Where it shows.** In the walk and canopy cameras the change is inside the noise (near crown
   +0.2 of 123 luma; distant trees: indistinguishable from TAA noise), because the sun shadow map
   treats a crown as opaque: leaves seen from the shade side are shadowed by the leaves behind
   them, so only sun-lit leaves seen from behind (silhouettes, undersides) glow. Light through
   several layers needs the shadow's occluder depth (a foliage transmittance by thickness) in
   `shadow_filter.wgsl`, which is the sun-penumbra writer's file; not built. Confirm before it is.

## Night 2026-12-06: ambient occlusion (writer), choices to confirm one at a time

Built: `helio-pass-gtao` (`ambient_occlusion` node, `Slot::LightingInputs`), a horizon-based, cosine-weighted ground-truth occlusion at half resolution, folded into per-view history by the frame's reprojection (`helio_frame_api::history`, same depth/slope tolerances as the denoiser), then a 3x3 depth/normal-aware bilateral resolve to full resolution. It publishes the frame texture `helio_frame_api::lighting::indirect_occlusion::TEXTURE` (`Rgba8Unorm`: r visibility, gb octahedral bent normal), snippet `//!use frame_indirect_occlusion`. Deferred lighting reads it (binding 11 of the base and reflection groups): indirect diffuse is multiplied by the multi-bounce visibility (Jimenez et al. 2016, from the albedo luminance) and indirect specular and reflections by the cone-cone specular occlusion (visibility cone from the bent normal, specular cone from the roughness). Settings group `ambient_occlusion` (`quality` off/low/medium/high/ultra, `radius` 0.1-4 m, `intensity` 0-2; all rebuild). Design: `crates/renderer/helio/docs/architecture/rendering.md` section 7.

What the paper's method does here (as built):
- Thin leaf cards: a horizon that drops behind a thin occluder falls back toward the lower sample by a share of the drop (thin-occluder compensation, 0.5), and a two-sided receiver (the transmission flag, `SURFACE_FLAG_TWO_SIDED`) takes a smaller strength (0.5) with its normal flipped toward the eye, so a crown is not blackened by its own leaves.
- Surfaces that carry their own occlusion (`gbuffer_own_occlusion`: foliage blades, voxel traced surfaces) and sky read 1 (not darkened twice).
- The radius is capped by what the GI already resolves (`indirect_occlusion::distance`): probes offer 2x their spacing, the per-pixel gather millimetres; below 0.1 m the pass logs and does not run (no double occlusion).

Verified paths (read, plus the measured images): impostor G-buffer (`impostor_gbuffer.wgsl`) writes the true hit depth and normal; VG shade writes `out_normal` and the final depth pass writes `frag_depth`; foliage blades write their own occlusion flag. Tree crowns in the forest cameras darken between crowns and at the trunk bases (images below).

Measured (4090, 2560x1440 at render scale 0.75, probes GI, pipelined, p50 of 120, no ray-query device, `FOREST_ATLAS_MB=0`; process-to-process drift is up to 1.5 ms so totals are not the cost, the pass timing is): `GtaoPass` 0.11-0.13 ms on every forest camera (walk 0.12, clearing 0.11, canopy 0.12, aerial 0.13), medium quality (2 slices x 6 steps). Totals walk 30.82 off / 29.72 on, canopy 30.29 / 28.06 (drift, not a gain). Image change: 3.2% (walk), 9.0% (canopy), 4.5% (clearing) of pixels darker by more than 8 levels, mean luma -0.1 to -0.3: AO at crowns, trunk bases and clump gaps, visible in `night\realism-images\ao_forest_*_off_on.png` (left off, right on). Sponza was measured off only (9.42 / 9.23 / 8.54 ms); the on run was cancelled by the user directive.

Defaults (decision 1): ON at medium, since the measured pass is far below the 0.8 ms bar. Trade-offs to confirm one at a time: (1) medium (2x6) rather than high (3x8) as the default; (2) multi-bounce uses the albedo luminance (one value for three channels); (3) the two-sided strength 0.5 and thin-occluder 0.5 are constants, not settings; (4) the pass is built for the deferred lighting model only: the HLFS model does not read the texture (no AO there, not wired); (5) world-space radius in metres, capped by the GI's reach.
Not verified: Sponza with AO on, a 3060, motion/TSR ghosting of the AO history, hlfs/forward lighting, the ray-query forest, just arch / one_owner / render-regress / clippy, the `ledger` test binary (it did not start in a cold target: STATUS_ENTRYPOINT_NOT_FOUND, a missing impl DLL, not a failure). Unit tests that ran and pass: `helio-pass-gtao` shader contract (5: naga validation of `gtao.wgsl` with the frame snippets, the 240 B params size, the snippet's functions, defaults and choice mapping, the reach cap), `helio-pass-deferred-light` (3 + 21 + 18), `scene_inventory` architecture (6).

## Settings pages (2026-12-06, impostor agent)

The `impostors` group (`feature/impostor/src/settings.rs`, listed in `.agents/SETTINGS.md`, "`project.impostors`") is split
into sections Selection, Quality, Bake, Memory, Shadows and Debug, and grew from 9 keys to 24. Every default is the value the
code used before, so nothing changes for a project until a key is set. New keys and what reads them:

- Selection: `draw_distance` (impostor cull pipeline constant; instances past it are counted as `meshes.impostor.distance_culled`).
- Quality: `depth_shell`, `max_march_steps`, `refine_steps`, `mip_bias`, `trilinear`. The march's constants became WGSL
  `override`s (`impostor_views.wgsl`, `impostor_march.wgsl`), set by the drawer, its debug program and the shadow caster from
  `ImpostorMarch` (a graph setting, so a change rebuilds). `impostor_lod` gives the level with its fraction;
  `impostor_trace_lod` reads colour, normal and material at it while the depth march stays on a whole level (the reference's
  `LOD_BIAS` and trilinear read). The traced shadow prototype keeps the defaults.
- Bake: `bake_views`, `bake_resolution`, `bake_views_from` (hemisphere or full sphere), `bake_supersample`,
  `bake_occlusion_rays`, `bake_occlusion_range`, `bake_visibility_rays` (the host's `BakeOptions`; other values are folded into the stored identity by
  `baked_with`, the built-in ones leave it as it was so stored atlases stay current; a change gives every atlas up),
  `bake_batches_per_frame` (`ImpostorRuntime::bake_batches`, was the constant 4), `bakes_at_once` (was `AT_ONCE` 2).
- Memory: `atlas_budget_mb` (0 = no limit). Since #2214 an atlas past it is held at a lower resolution instead of being
  left out (see "Atlas streaming within the memory budget").

Tests: `settings::tests` (6), `views` (every backend compiles the cull and drawer with non-default constants),
`impostor_host::tests` (`the_built_in_bake_keeps_the_stored_identity_and_other_options_change_it`,
`a_change_of_bake_options_gives_every_atlas_up_and_a_budget_change_does_not`).

## Block-compressed atlases, frame bounds, traced shadow receiver (2026-12-06, impostor agent)

**Block compression (I2, impl-diff WP1).** A renderer uploads `AtlasTexels` (`feature/impostor/src/texels.rs`): each map
in its own texel format from its own first level. The host compresses in the load task (`meshes_component::impostor_host::
gpu_texels`, strips of 64 rows on rayon, through the engine's one encoder `helio_component::cooked_texture::compress_level`)
when the renderer's device samples BC and `impostors.atlas_compression` is on (default): colour (sqrt albedo, AO) and
material BC7, depth with coverage and the normal BC5, and the material map from level 1 (`compressed_first_level`; the
shader reads it at `impostor_surface_lod`, `ImpostorDesc::surface_level`). That is 3.25 bytes a texel against 16, the
reference's figure, without its padding of every atlas to the largest. Atlas files stay `PIMP` v3 RGBA8 (no rebake, no
file rewritten); storing blocks on disk is a follow-up (4x smaller files, no compression at load). The upload goes in
rows of blocks (`AtlasLayout`, `Cursor`). A device without BC keeps raw atlases; an atlas compressed for another
device is not drawn there (logged). Tests: `texels::tests` (3), `impostor_host::tests::{a_compressed_atlas_is_a_quarter_and_less_and_valid,
levels_that_are_not_whole_blocks_stay_raw, block_compression_keeps_depth_and_coverage_close}` (BC5 depth and coverage
within 2 of 255 on a ramp and an edge), `lib` cursor tests with a compressed layout.

**Frame bounds (impl-diff WP6b).** `helio_impostor_format::frame_bounds` gives each view the frame rectangle of its
covered level-0 texels and the range of their depths; the atlas binds them (`impostor_bounds`, binding 6) and
`impostor_content_range` cuts the march to that box (padded by two texels of the level marched and by the shell and
block error in depth) before any texture read. A ray through the empty corners of a tree's box now costs one buffer
read instead of a march. Samples move within the narrowed range, so images are not bit-identical; the CPU twin
(`reference.rs`) still marches the whole box.

**Traced sun shadows: the receiver's own surface (I55).** The traced march ran from the sun's side down to the receiver
itself, so a sunlit leaf found its own surface in the sun-facing view (the views disagree on its depth by texels) and
every sunlit crown was shadowed: the "foliage far darker" verdict of 4f. The march now stops 5 cm, a quarter pixel
and a texel of the level short of the receiver (`traced_march`'s `skip`; the reference offsets its shadow ray the
same way).

**Defaults approved by the user (2026-12-06):** `mip_bias` -0.75 with `trilinear` on, `atlas_compression` on, and
`traced_shadows` on (with the receiver fix above). Images: `Downloads\fab-forest\impostors\02-sharp-read`, `03-bc-atlases`,
`04-traced-self-shadow`.

**Near cascades keep the trees (traced shadows).** Traced shadows took every tree out of every sun face, so the ground near
the eye lost the sun flecks the leaves' gaps make in triangle shadows (atlas texels at the march level are partly covered,
and the 16-frame average converges to their mean transmittance: one flat dark shade). Setting
`impostors.traced_shadow_first_cascade` (default 2): faces of cascades below it keep every caster (caster cull,
`MeshTracedSun::cascades`, written by the grid), and the tracer skips receivers nearer than that cascade's split
(`traced_near`, `ScreenParams::near`), so each caster is in exactly one system for each receiver. In the lookup's blend zone
at the split each side errs by half the band. Cost: those cascades redraw the near trees when the camera moves (the
spread redraws of 4e), the far ones stay traced.

## Stored plants: why they looked fuzzy, banded draws, and what the cost is made of (2026-12-09, impostor perf agent)

Details of the stored side are in `FOLIAGE_STORED_PLAN.md` ("Impostor cost, capacity and thinning"). Here: the drawer.

**Fuzzy impostors in the 10 km walk image (`forest10km_stored_v2_walk.png`): cause, with evidence.**
1. *Not a bug in the atlas lookup.* The march, mip choice and view blend are the entity path's, unchanged
   (`stored_expand.wgsl::instance_of` writes the same row an entity does; `flags` and the dissolve band are the same
   bits; the atlas is shared by key with the entity of the same mesh).
2. *The plants are impostors at every distance.* With virtual geometry off (the project default and the 10 km run),
   `stored_cull.wgsl` turns every near plant into far, so a tree 5 to 30 m away is drawn from the 12x12-view
   atlas whose texel is `2 * radius / 256` metres (about 8 to 12 cm for a 16 to 24 m tree). A pixel at 20 m is 1.2 cm:
   the atlas is magnified about 8 to 10 times. The mip is clamped at level 0 (`impostor_lod` clamps to 0), so the
   bilinear read is as sharp as the atlas gets: no bark, blobby crowns. `impostors.switch_pixels` (512) is the size
   *below* which the impostor is meant to draw, i.e. an impostor is sharp from about its switch distance outward;
   the entity path draws geometry nearer. Nothing replaces it in a stored layer without `virtual_geometry`
   (the classic near-mesh path for stored plants is a separate task, not built here).
3. *The stipple on trunk edges is the random coverage threshold.* A hit needs the baked coverage `g` of the texel to
   exceed `0.03 + 0.94 * random`. Magnified, `g` is a bilinear ramp across one texel (10 or more pixels wide), so
   every silhouette gets a dither band that wide, per pixel and per frame. The temporal resolve averages it away
   only while the camera is still: the walk screenshot is taken at the end of 300 moving frames, the centre and
   aerial shots after 300 still ones (and look clean). Fix (no cost): `impostor_pixel` pulls the threshold to 0.5
   as the pixel gets smaller than a texel (`xi.y = mix(0.5, xi.y, saturate(footprint / texel))`), so the edge is
   the ramp's middle, stable and not noisy. The shared CPU reference (`helio_impostor_bake::reference`) takes `xi`
   as input, so its parity does not change; only the drawer's call site did (the shadow and batch callers are as
   before).
4. *The harness atlas upload knob is not a resolution.* `FOREST_ATLAS_MB=0` is `impostors.atlas_upload_mb`: 0 is
   the old single-write upload of the full atlas, not a smaller one. Resolution per atlas is the bake setting
   (`resolution` 256 by default, `texel` 0 = sphere diameter over 256; `max_resolution` 448).
5. *What would make magnified impostors sharp:* more texels (a bake `texel` of 5.5 cm gives about 448 at 24 m, 2.4x
   the memory per atlas), or geometry. Not changed: both cost. Open decision for the user.
6. *The v2 screenshot predates the frame-origin fix* (see the stored plan): the plants it shows are the ones of a
   place `world_origin` away from the camera. The magnification argument does not depend on it, but the image should
   be re-taken after the fix before judging anything else about it.

**Banded draws.** `ImpostorSourceBuffers::bands` (at most `IMPOSTOR_MAX_BANDS` = 8): a source's draw table is band by
slot (`(band * IMPOSTOR_MAX_SLOTS + slot)` draws). The drawer issues band 0 first and rebinds a slot's atlas for each
band that has it. A source with one band is unchanged. The object batch's own draws are one band.

**What the drawer's time is made of** (code reading; the harness runs below measure it):
fragments marched = sum over boxes of the box's projected area (overdrawn boxes included) x steps (6 to 64, plus 6
refine), each a BC5 fetch from an atlas whose view cell changes per pixel. Per-plant cost is small (1M vertices
for 30k plants); the 8 ms of the walk is the nearest few thousand plants' area.
Experiments for the harness, one variable at a time, same camera, interleaved A/B on the pipelined GPU time of the
pass `FoliageGBuffer+ImpostorGBuffer`:
(a) bands on vs one band; (b) `IMPOSTOR_CONSERVATIVE_DEPTH` off (no early depth) to see what early depth already
saves; (c) one fixed view cell for all pixels of a box (coherent fetches) to measure the cache cost of the random
view pick; (d) march steps clamp 16 instead of 64; (e) walk camera but with the plants within 40 m removed, to see
the near boxes' share. None is built as a knob.

### Stratified view and coverage draws (2026-12-09, grain at ground level)
The G-buffer drew the view pick and the coverage threshold of each pixel from a white hash re-seeded every
frame: with the temporal resolve's history short (the camera moving, a rejected history) the average had not
converged and the leaves showed as grain. `impostor_stratified` (the meshes api's `impostor_view_mapping.wgsl`) draws both from the pixel's
interleaved-gradient value, moved every frame by an additive sequence's steps (corrected 2026-12-21, below): neighbouring pixels differ like blue
noise and a pixel's draws over 16 frames cover 0..1 evenly (test `tests/stratified.rs`, software adapter, runs
the function out of the shader file). Same cost as the hash; only the view pick and the threshold use it (the
normal's spread stays random). The mip bias default (-0.75, `impostors.mip_bias`) is sharper than the pixel
footprint on purpose; it is the other source of grain while the history is short and is not changed here.
Unverified: how it looks (the user's eye, the walk and mid-range views with the camera moving, against the old
build); whether `mip_bias` -0.5 is wanted is a quality trade-off to confirm.
Near plants (about 10 m and closer) are the magnified-atlas case of the earlier section; real geometry is the near
agent's work, not this.

### Upscaled impostors: grain that never settled, and far points that were cut (2026-12-21)
Still camera, `rendering.tsr_quality = performance`: grainy crowns, and a far forest with no trees in it. Three causes,
none of them the temporal resolve (no change there):
1. *The draws moved in step with the jitter.* `impostor_stratified` added 0.7548776662 and 0.5698402909 a frame, the
   very steps of `helio_core::temporal::r1_r2_jitter`. The resolve builds an output pixel from the frames whose jitter
   puts a sample near it (sigma 0.4 output pixels: 0.2 of a render pixel at half scale), and in those the draws were
   nearly one number, so each pixel converged on one view and one threshold: a fixed grain, coarser the lower the
   scale. The steps are now 1 / golden ratio and sqrt(3) - 1. A CPU port of the resolve over a synthetic crown field (320
   frames, error against the expected image in 8-bit levels): half scale 3.57 before, 1.16 after; 0.75: 2.45, 1.07;
   native: 1.66, 1.03. With no clamp, no depth rejection and no change detection the old draws stay at 3.5. Same cost.
   `tests/stratified.rs` holds the draws to it (evenness over the frames of one jitter neighbourhood).
2. *Far points were cut to 4 x 4 pixels.* `MAX_SPAN` was 4, right for the default handover (2 pixels) and wrong for the
   6 the bench project sets: a plant 6 pixels wide kept its top left 16 pixels of 36, one of 7.5 a quarter. It is a loop
   bound now (32), over the widest point the setting allows (test `the_span_holds_the_widest_point`).
3. *Far points were spread over the wrong area.* The foliage share is of the atlas frame's texels, the rectangle was
   the square round the plant: 1.4 (beech) to 1.8 (aspen, alder) times the frame, so a tree was a wide translucent square.
   The slot's mean row carries the frame's half extent and the rectangle is that. Points draw their coverage with the
   impostors' stratified draws instead of white noise.

**Points are drawn from thumbs.** With 2 and 3 fixed the far forest was still pale, evenly filled rectangles at a
handover of 6. A point had one mean colour, one normal and one depth, so it lacked the light and dark sides of a crown:
in a CPU model with a self shadow and the sun behind the trees, alder and aspen came out 30 to 40 % too light. And the
reducer decoded the normal map with the atlas's *view* mapping, while it is always on the sphere's octahedron: every
upper-hemisphere atlas (all the trees) had wrong mean normals. Now `IMPOSTOR_THUMBS` (`impostor_thumbs`, published
with `impostor_mean`) holds each view's frame boxed down to 16 x 16 texels of 8 bytes: albedo, coverage, normal,
occlusion, depth. A point's pixel draws one of the three views as the march does (`impostor_view_drawn`), reads one
texel, and is as deep as the texel. 288 KB an atlas of 12 x 12 views, 2 MB for seven. The mean's blend of three views,
the 4 x 4 shares and the points' own brightness of +-10 % (which no impostor has) are gone.

*The size of a point.* The handover is the width by distance, the width in the middle of the view. At the side of a wide
view a plant is wider on screen by (distance / depth) squared across: 6 pixels are 18 x 11 at the side of a 60 degree
view of 2.6 : 1. That is why the thumbs have 16 texels (8 turn to blocks there), and `MAX_SPAN` is 128. The slant of
the rectangles there is the perspective's: a real tree leans the same. Measuring the size on screen instead would keep
an estimated 3.6 times as many plants as impostors in that view, so the test stays as it is.

`foliage.far_point_pixels`, `stored_thin_pixels` and `impostors.switch_pixels` are sizes in render pixels: at half
scale a plant hands over at twice its size on the display.

Checked on a software adapter with five of the project's atlases at 6, 4 and 3 pixels, 512 jittered frames, no sun
shadow, beside the CPU reference march (`helio_impostor_bake::reference`): the shader's plants look like the march's.
Unverified: the look in the editor, the sun's shadow on the points' new depth, and the time on a GPU.

### Render CPU per frame (2026-12-09)
`show_performance`'s "cpu per frame" is the wall time of the scheduler's `draw` (`render_runtimes/scheduler.rs`,
`frame_us`: lock, prepare, `output.draw` with the whole render and submit), not a sum of pass CPU timers. It
therefore holds whatever the frame waits on (surface acquire, submit permission, the in-flight limit's backpressure)
as well as the recording. Read-only data on hand: `meshes.cpu.impostors_sync_us` 2, `ray_scene_prepare_us` 19,
`virtual_geometry_sync_us` 23 (microseconds); the impostor and stored-foliage passes record a handful of
dispatches and 8 x slots indirect draws (0.21 ms measured, `tests/encode_cost.rs`). Not enough to name the owner of
the other 30 ms.

**Recorded (editor, 20 s, 159 frames, `.pulsar/profiling/flamegraph/flamegraph_2026-12-09_21-04-31.pprec`):** the
frame period is a steady 125.7 ms (8 fps), the `helio_frame` cost 52.7 ms, and 43.3 ms of it is one scope with no
child: `RenderGraph: queue.submit (graph)` (p50 42.6, max 77.6). All recording, `encoder.finish` (each under 1 ms) and
prepare is about 2.5 ms. The bench project's `.pulsar/project/rendering.toml` has `gpu_pass_stepping = true` (set
2026-12-09 19:17, the "Enable Debug Logging for GPU Driver Failures" toggle): with it the graph submits every segment on
its own and waits for it (`graph/stepping.rs`), so the submit scope is the GPU's own time, the compute and graphics
streams no longer overlap, and every GPU figure read in that editor (31, 42 ms) is pessimistic. It is a diagnostic
("makes rendering much slower"), not real CPU work. Measure with it off; the settings entry says so.

## Traced shadow lookup bound (2026-12-11, as built)
`traced_lookup` (`shaders/traced_core.wgsl`) walked every reference in the pixel's grid cell, and each could run a
whole `traced_march`; the count was bounded only by the reference capacity (8 M). A crowded cell made one pixel's
work unbounded, a suspect for the device loss that hits the showcase and the Clade-on `forest_ref_layout` once the
atlases become resident (frames of 0.7-1.3 s, then DXGI 0x887A0005; not yet confirmed).

The lookup now stops at two bounds, both mirrored in `src/traced.rs` and tested to match the shader:
`TRACED_MAX_REFS` (512 references walked) and `TRACED_PIXEL_STEPS` (328 = eight whole marches of
`TRACED_MAX_STEPS + 1`). A ray already stopped for every threshold is never counted as cut. Two GPU counters show
what the bound costs: `impostors.traced_lookups_cut` (pixels whose lookup stopped with casters left unwalked) and
`impostors.traced_pixel_steps_most` (the most march steps one pixel took). The trace screen group gains binding 8,
the stats buffer (a no-op buffer when stats are off); each workgroup adds once.

Test numbers (`tests/traced.rs`, 4090):
- Grid vs trace-of-every-caster, two scenes (2160 casters; 7882 and 7762 references; longest cell 8 and 27): 0 differ, 0 cut,
  most steps 40 and 51, against the 328 budget.
- Crowded cell, 3000 casters stacked within 1 m: 4096 receivers, 2048 above the stack are cut with mask 0 (they pass every caster
  by depth along the sun, so they walk the 512-reference bound), the most steps one lookup took is 46 to 60 (the bound plus one
  march), where a trace of every caster takes 17598.
- Sparse stack (24-triangle crowns, so the rays under it are not stopped early): asserts at least one receiver reaches the
  328-step budget and is cut. This test was added after the last GPU run of that file; its numbers are recorded below when it runs.

Verified: `tests/traced.rs` (as above), naga and fxc shader tests, and the 4090 bench on
`forest_ref_layout` (3440x1440, editor flags): cut 0 at walk, canopy and far, most steps 114-117, ImpostorTrace
0.89/0.82/0.63 ms before and after, images within run noise. Not verified: whether it ends the showcase device loss.

## Materials a bake takes (#2215, as built; not compiled or run here)

**Tiled textures** are sampled as the mesh samples them. A read of a tile that is not resident takes a coarser one and
records the page-table word it wanted, so a batch is accepted only if every tile its reads wanted was resident both when
it was sent and when it answered (`tiles_verified`, `impostor_prepare.rs`). Otherwise it is traced again once they are.
The preparation asks for the tiles of the batches on their way and of the next one to repeat only, and places them
itself (`texture_tiles::advance`): the asset pump does so only while it has other work. It also waits, before the first
batch, for each tiled texture's smallest levels (`texture_tiles::tails_pending`): without them a read is white and
records nothing. A batch that reads more tiles than the pool holds never passes and the bake fails with that reason.

**Emission.** An atlas of a mesh that gives off light has a second layer of its colour map (the map is a 2D array for
every atlas, of one layer otherwise): `sqrt(emission / scale)`, `scale` being `ImpostorDesc::emissive`, the largest
component any texel emits (header word 17, zero in older files, so `FORMAT_VERSION` is unchanged). No other mesh pays
memory for it. The march reads it and `impostor_shade` puts it on the surface. The bake's result packs it in half
floats. The identity changes only for a mesh that glows (a material that says so, or a slot's own surface), so only
those atlases are baked again.

**Refused, with the reason in the Problems panel and the component's status:** a mesh that can deform, one that can be
cut away, a slot with a translucent surface, and now a material that blends or refracts
(`impostor_materials::refusal`), which was baked as a solid before. A shipped game reads no materials, so an atlas
prepared before this for such a mesh stays until the project is prepared and packaged again.
