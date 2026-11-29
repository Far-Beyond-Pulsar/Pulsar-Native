# Emissive lighting: sampling glowing surfaces as lights

Status: building (approved 2026-11-29, all phases). Started 2026-11-29 from
the ZeroDay import (`scene/zeroday.level` in the voxel reference project), a
tunnel lit only by emissive panels. See "As built" at the end.

## What happens today (read from the code)

- **No emitter is a light.** The only `LightSampler`
  (`helio_frame_api::rays::light_samples`) is the lights' one
  (`plugins/vendor/lights/feature/sampler`): point, spot and directional
  lights, all delta (`pdf = 0`). Deferred lighting's direct term is the tiled
  analytic lights only.
- **A glowing surface lights the scene only when a ray happens to hit it.**
  `gi_hit_light` returns the hit's `emissive` (`gi_hit.wgsl`); it reaches
  probes through probe rays, surfaces through cache rays, and **pixels through
  the gather's rays** (`gi_gather.wgsl`: `light.rest = reflected + emitted`),
  by default one ray a 4x4 block. There is no direct term from emitters at a
  visible pixel at all. Whether a block's one ray meets a small bright panel is
  close to chance: the variance the reuse and denoiser cannot remove.
- **A hit's emission is exact.** `mesh_hit_surface.wgsl` runs the material's
  own program at the hit (`MeshHitSurfaces`, binned by program), so any code
  that can name a point on a mesh (instance row, triangle, barycentrics) can
  get its emission, material graphs included.
- **Materials say nothing about emitting.** No flag tells the CPU which
  sections glow.

Not yet measured: how much of the visible noise is the gather and how much the
probes. Phase 0 measures it against the reference path tracer before anything
is built.

## How others do it

| Technique | What it does | Cost and limits |
|---|---|---|
| NVIDIA RTXDI (ReSTIR DI; Bitterli et al. 2020) | A GPU list of emissive triangles; each pixel resamples a few dozen candidates by unshadowed contribution, reuses reservoirs over time and neighbours, one shadow ray | Per pixel, independent of light count after list build; needs motion vectors and a denoiser; reuse bias near disocclusions |
| UE5 MegaLights | Fixed ray budget a pixel across all lights, light grid for candidates, denoised | Constant cost; emissive meshes are not MegaLights lights (they light through Lumen only) |
| UE5 Lumen (emissive) | Emission lives in the surface cache; final gather rays pick it up | Cheap, but noisy for small bright emitters: Epic documents this limit. It is what Pulsar does today |
| ReGIR / light BVH (Conty & Kulla 2018) | Spatial structure over many emitters for candidate quality | Build cost on change; better candidates far from emitters |

The good result for small bright emitters is explicit emitter sampling with
reuse (RTXDI's family). Hoping rays find them (Lumen, and Pulsar today) is the
cheaper and noisier family.

## Design

Meshes own emissive meshes, so the meshes plugin publishes the emitters and
registers the sampler. Consumers keep asking `light_samples`; none learns the
word "mesh".

### Phase 0: measure

Capture `zeroday.level` and a small test scene (one panel in a closed room)
against `helio-pass-reference`. Record per-pixel relative error and temporal
variance for the current frame, probes only (`quality = probes`) and
`pixels_1`. These are the numbers every later phase must beat. No renderer
change.

### Phase 1: the emitter list (meshes)

- A material says whether it can emit: the graph compiler marks a graph whose
  `emissive_color` is connected or a non-zero constant; surface documents by
  their values. Carried on the material asset, no per-frame cost.
- `MeshEmitters`: one row a triangle of each traced instance section whose
  material emits: instance row, triangle, area, **mean emitted radiance**.
  32 bytes a triangle (ZeroDay: about 11k triangles, about 350 KB).
- The mean radiance is baked on the GPU with the existing hit programs: a few
  stratified points a triangle become synthetic hit rows, `MeshHitSurfaces`
  shades them, a compute pass averages. Runs only for sections whose
  geometry, material or textures changed. A material that reads the clock
  re-bakes on a budget.
- An alias table over `area x mean luminance`, rebuilt when rows change.
- Scales with changed emitters, never per frame with the scene.

### Phase 2: the sampler (meshes)

`LightSampler { name: "emissive meshes" }`. For each query: K candidates from
the alias table, each weighed by unshadowed contribution at the point
(`radiance x cos x cos / d^2`), one kept by weighted reservoir sampling (RIS),
offered with a real solid-angle `pdf`. K is a setting. Radiance for the kept
sample uses the baked mean (documented bias: spatial detail inside one
triangle is averaged in the *direct* estimate; energy is preserved).

### Phase 3: GI counts each light once

With emitters sampled, a radiance-cache cell would receive an emitter twice:
its light sample **and** its own rays' `emitted` (`gi_light.wgsl`,
`rest = lit.emitted`). The sample contract gains no field; the **stream's**
hit gains one bit, "this emission is sampled", set by the meshes' surface pass
for rows in `MeshEmitters`. Readers that also take a light sample at the same
vertex drop that emission. Readers that do not (probe rays, which take no
sample of their own) keep it. MIS between the two is a later refinement; the
first version is the unbiased one-technique choice.

This phase improves probes, cache and the gather's *hits*. **It does not fix
noise at visible pixels by itself.**

### Phase 4: direct emissive light at pixels (the visible fix)

A ReSTIR DI pass in the meshes' or the lights' feature, consuming the same
emitter sampler:

- initial candidates from a light batch (one query a pixel at the traced
  block rate), one visibility ray through the frame's occlusion stream;
- temporal then spatial reuse with the frame's surface stops
  (`frame_surface_stops`, which GI's gather already uses);
- shaded with the frame BSDF, **specular included**, so metals get highlights
  from panels;
- written as a denoiser signal and composited as direct light;
- the gather then drops sampled emission from its own rays' first hit.

Memory: two reservoir buffers at the traced resolution, 32 bytes a texel.
Cost: per traced pixel, independent of emitter count. Both scale down with the
block rate and are zero where the scene has no emitter (the pass is not a
member).

### Phase 5: emissive strength

An emission strength on the material (graph output and surface document) and
on import (default: the source's factor times 1). Without it a texture caps
emission at 1.0. This is content range, independent of phases 1 to 4.

## Not in this plan

Reflections. Deferred lighting reads `indirect_specular_0/1`, which nothing in
the Deferred pipeline writes on this level: screen-space reflections are off
by default and there is no ray-traced reflection pass. That is a separate
design; phase 4's specular highlights do not replace it.

## Verification, per phase

- reference comparison from phase 0 (error and temporal variance);
- energy: a panel in a closed box, mean irradiance against the reference;
- no emitters: the pass list and GPU time are unchanged (`plugin_pass_lists`);
- meshes plugin disabled: GI and lights still build (`absent_plugins`);
- GPU time and VRAM per phase, from the pass timings and the VRAM Map.

## As built

| Phase | State |
|---|---|
| 0 measure | not started |
| 1a materials say they may emit | **built** |
| 1b GPU emitter list, mean-radiance bake, alias table | not started |
| 2 sampler | not started |
| 3 GI counts each emitter once | not started |
| 4 direct emissive light at pixels | not started |
| 5 emissive strength | **built** for import; surface documents already had `emissive_intensity` |

- **1a.** `helio_mats::FLAG_EMITS` is set by surface values with a non-zero
  emission and by graphs whose `emissive_color` is fed or a lit constant
  (`materials_component::graph::emits`). The meshes' ray-traced scene marks
  such rows `RAY_INSTANCE_EMITS` and logs the traced emitting sections and
  triangles. Checked on ZeroDay MEASURE_SEVEN: 13 emitting sections (its 13
  emissive materials), 10,997 triangles (the dataset's README: 10,989
  emissive triangles).
- **5.** The mesh importer's `emissive_strength` option is carried on
  `SourceImage::strength`; the material companion adds a `with_alpha` node
  (PSGC) ahead of `emissive_color`, whose alpha the output multiplies by.

## Issues log

- A reimport keeps materials that already exist (edits are preserved), so a
  new `emissive_strength` does not change ZeroDay's 13 emissive materials until
  they are deleted before reimporting, or edited in the graph.
- The FBX `EmissiveFactor` (0.5 on ZeroDay) is not applied; the strength
  option is the only multiplier.
- `RAY_INSTANCE_EMITS` has no WGSL constant yet; add it with its first reader
  (1b).
