# Texture streaming: closing the gaps with top-end engines (plan, nothing built)

Status: prepared 2026-12-01 while `TEXTURE_STREAMING_PLAN.md` phases 1 to 3 are being built. No item here is started.
Rule from the user: **no trade-off of note is taken without an explicit, per-item confirmation.** Each item below ends
with a *Trade-offs needing confirmation* list. They are asked one at a time (never batched, never "approve all"), the
answer is recorded in the Decision register, and an item with an open decision is not implemented.

**What needs a confirmation (scope, clarified by the user 2026-12-01):** architectural trade-offs only: anything that breaks the
codebase's current architectural style or layering, has consequences for its established patterns (one sampling path, stable
slots, plugins own kinds, no dual modes), or changes the performance or capability of the engine. Tuning numbers (delays,
dead bands, floor sizes, preset caps, defaults) are not confirmations: they are set from measurements, shown in the final
report with the numbers, and changed freely later. The register marks each item **Arch** (asked) or **Tuning** (reported only).

**Updated rule (user, 2026-12-01, later):** the architecture questions are asked **once, at the end of the first batch of
texture work**, not during it. Behind-the-scenes machinery in between is fine **provided that** (a) users write material graphs in
the format they expect, they compile, and they behave as expected, and (b) it introduces **no inherent limitation**: the
renderer must be extremely scalable and extremely compatible (triple-A target). So an item that would cap capability,
platform reach or scale is **not a trade-off to accept: it is work to do.** Consequences recorded below: F2 (graph-compiled
materials and other kinds must stream like any other), F3 (baseline-WebGPU limit) and G5.3 (11 to 16 slot devices) are
requirements to solve, not options to decline; they are scheduled as the next batch and the question at the end is *how*,
not *whether*.

## Where this starts

Built or being built: stable slots, mip-range swap in the same slot (SceneDB), GPU demand feedback, a budget with a floor.
Whole-level residency only, a table of at most 4096 slots (11 to 16 on weak devices), three frames of feedback latency.

## G1. Tiled residency (virtual texturing): hold only the visible tiles

Today one huge texture costs a whole mip level even if a corner is visible. Top engines page tiles.

- wgpu has no sparse or partially-resident textures (Issue: verify against our wgpu fork before relying on this), so the
  way is software virtual texturing: a physical page cache texture (array), a per-texture page table (indirection), and the
  feedback buffer gaining tile ids, not only a mip.
- Fits the architecture: the slot stays the handle; the page table is data behind it; the feedback pass already exists.
- Needs: tile size and border policy (e.g. 128 plus a 4 texel border for filtering), BC7 pages (block aligned), a page
  allocator with LRU, a residency pass on the host, a shader sampling function (`sample_texture` is the single choke point,
  so one change covers every kind that goes through it).
- Phases: V0 measure what tiling would save on real projects (the Bistro, the voxel project) before building anything;
  V1 page cache and table on one texture class behind the existing API; V2 feedback with tile ids; V3 all of it, delete
  the whole-level path for the textures it covers.

Trade-offs needing confirmation:
1. **Shader cost on every texture sample**: an indirection fetch plus a manual tile-border filter. Anisotropic filtering
   across tile edges is harder (quality risk). Alternative: apply it only to very large textures (above a size you pick)
   which keeps hardware sampling for the rest but creates two sampling paths, against Helio's no-dual-mode rule.
2. **Border and padding memory** (a few percent) and a page cache sized at a fixed pool (one more budget).
3. **Complexity and risk**: it touches `sample_texture`, so every material, in every kind; render regression must hold.
4. **Do it at all**, versus relying on the whole-level streamer plus a lower default cap. This is the biggest decision.

## G2. Swap cost: the 1.25x peak and the copy bandwidth

- Measure first (phase 6): how often swaps happen on a real camera path, GPU time of the copies, the peak.
- Mitigations with no trade-off: only change by 2 or more levels while uploads are in flight (built), batch swaps per frame
  under the upload budget (built), swap order nearest first (built).
- Remaining options all carry a trade-off.

Trade-offs needing confirmation:
1. **Shrink delay and dead band** (built with provisional values: shrink only after 4 s without demand, restore below 85%
   of the budget): longer delays hold memory longer, shorter ones thrash. Values to be set from measurements, then confirmed.
2. **A preallocated pool of textures reused across swaps** (no allocation churn): holds spare VRAM permanently. Only if
   measurements show allocation cost matters.

## G3. Feedback latency and pop-in

- Floor tier (built): a texture is never below the coarse level, so late feedback shows blur, not holes.
- Options: velocity-predicted demand (ask for the level the camera will need), a shallower readback ring.

Trade-offs needing confirmation:
1. **Velocity prediction raises resident memory** (it loads finer levels earlier) and can request things never seen.
2. **A shallower ring** (fewer frames of latency) risks stalling the CPU on a map that is not ready; the ring today never
   blocks. Not recommended unless measured.
3. **The floor size** (`coarse_texture_size`, 128 today): a larger floor means less pop-in and more baseline memory.

## G4. Sparse binding

Not available in wgpu. Options: (a) software virtual texturing (G1, the recommendation); (b) a native Vulkan/D3D12 path
through wgpu-hal; (c) wait for wgpu. 

Trade-offs needing confirmation:
1. (b) breaks portability and the single code path; it is not recommended and only listed so it is declined explicitly.
2. Choosing (a) means G4 is closed by G1's decision.

## G5. Slot limits (4096 on desktop, 11 to 16 on weaker devices)

- No trade-off: free the slot of a texture that is not seen (needs the demand signal and `evict`/`vacate`, both built or
  being built); report exhaustion as a Problems finding; normalise the variant so identical cooks share a slot (in progress).
- For devices without bindless: texture arrays by size class, or G1's single physical page cache (one binding for all
  textures), which removes the limit instead of working around it.

Trade-offs needing confirmation:
1. **Texture arrays by size class** (if G1 is declined): textures of one array share a size and format, so some are padded
   or resampled (memory and quality cost), and filtering across layers needs care.
2. **Lowering the default slot reservation** or raising the table above 4096: a larger table costs bind-group memory and
   may exceed some drivers' limits.
3. **What to do on a device with 11 to 16 slots**: today the answer is "most textures draw as fallback"; the options are
   the above or declaring those devices unsupported for textured scenes. A product decision.

## G6. Quality and defaults

Trade-offs needing confirmation:
1. **Preset values** (low/medium/high/ultra caps, the 128/256 floor, the 3072 MB default budget): the numbers in the
   settings design are proposals, not measured.
2. **BC7 for everything** (normals included, no BC5): BC5 halves normal-map memory and is higher quality for two channels,
   but needs a different sampling expression (the cook code says so). Neural texture compression
   (`NEURAL_TEXTURE_COMPRESSION_PLAN.md`) cannot save VRAM under the repo's rule.
3. **Anisotropy stays global** (one shared sampler); per-group would need several samplers.
4. **The default `max_texture_size` of 2048**: raising it costs memory; lowering it costs close-up sharpness.

## Decisions already taken by engineers in the running work (to confirm or revert)

These were made inside the build because the brief said to take the conservative option. Each is a trade-off and is
**not yet confirmed by the user**; at the prompt each is asked on its own and reverted if declined.

| # | What was decided | Cost |
|---|---|---|
| D1 | `streaming.texture_stream_pool_mb` removed (it bounded nothing) | a visible setting disappears; saved values are ignored |
| D2 | A dead band: bias drops above 100% of the budget and restores only at or below 85% | after a level unloads, detail returns later and memory sits lower than the budget allows |
| D3 | Per-texture demand: grow at once, shrink after a delay, one level finer than measured | more memory than strictly needed for a few seconds |
| D4 | No link from mesh LOD to texture detail; demand decides | far LOD does not shrink textures by itself |
| D5 | The detail bias restages already-bound textures within per-frame budgets | brief extra upload traffic after a bias change |
| D6 | A trim is refused (`Busy`) while an upload for that texture is in flight | memory is not freed until the upload ends |
| D7 | `COPY_SRC` added to every store-made texture | slightly more driver state per texture |
| D8 | The ABI version moved from 6 to 7 and the SceneDB API changed | every plugin built against SceneDB is rebuilt; pins must move together |

## Decision register

| Id | Item | Status |
|---|---|---|
| G1.1, G1.3, G1.4 | tiled residency: shader cost on every sample, touching `sample_texture` for every kind, doing it at all | **Arch**, open |
| G1.1 alternative | tiling only above a size = two sampling paths (against the no-dual-mode rule) | **Arch**, open |
| G1.2 | border and padding memory, one more pool budget | Tuning (reported with numbers) |
| G2.1 | shrink delay, dead band | Tuning |
| G2.2 | preallocated texture pool | **Arch** (permanent spare VRAM), open, only if measured to matter |
| G3.1 | velocity-predicted demand | **Arch** (extra memory and a camera-motion input into residency), open |
| G3.2 | shallower readback ring (stall risk) | **Arch** (breaks the never-blocks property), open, not recommended |
| G3.3 | floor size | Tuning |
| G4.1, G4.2 | sparse binding via wgpu-hal / software VT | **Arch**, open |
| G5.1 | texture arrays by size class | **Arch** (a second texture-binding model), open |
| G5.2 | table size above 4096 | Tuning, unless it breaks a driver limit (then Arch) |
| G5.3 | support policy for 11 to 16 slot devices | **Arch** (capability), open |
| G6.1, G6.4 | preset values, default max size | Tuning |
| G6.2 | BC5 for normals (different sampling expression) | **Arch**, open |
| G6.3 | per-group anisotropy (several samplers) | **Arch**, open |
| D1 | `texture_stream_pool_mb` removed | Tuning (a setting that did nothing); reported |
| D2, D3, D5 | dead band, grow/shrink timing, restage after a bias change | Tuning; reported with measured numbers |
| D4 | no mesh-LOD to texture link; demand decides | **Arch** (a capability decision), open |
| D6 | trim refused while an upload is in flight | Tuning |
| D7 | `COPY_SRC` on every store-made texture | Tuning |
| D8 | SceneDB ABI 6 to 7, API change, pins move together | **Arch** (consequence for every plugin built against SceneDB), open |
| F1 (as built 2026-12-01: shading passes bind none; only a kind's feedback pass and compute readers bind it, see the plan's "Texture feedback pass") | Demand buffer is one more storage binding in every drawer that includes `material_surface`; the demand work edited the meshes drawers (gbuffer, forward, transparent, rays, vg-shade, shadow depth) and 7 test fixtures in other plugins, mechanically. Alternative is a frame contract, which still needs a binding per drawer | **Arch** (a cross-plugin binding contract), open |
| F2 | Shaders that bypass `sample_texture` feed no demand: compiled material-graph samples, voxel `scene_materials`, sprites, decals, `ui_common`, cables, `vg_alpha`. A texture only they sample looks unseen and is never promoted. Routing them is a larger change (graph compiler emits a helper call) | **Arch** (capability: which kinds stream), open |
| F3 (resolved 2026-12-01: no shading stage binds it) | Baseline-WebGPU path gains a read-write storage buffer in every stage that samples materials, against per-stage storage-buffer limits | **Arch** (a capability limit on one platform), open |
| F4 (resolved 2026-12-01: the shadow pass records nothing) | The shadow pass feeds demand at shadow-map texel density, which can ask for finer mips than the camera needs | Tuning unless it measures badly; options keep it or skip it in `depth_material.wgsl` |
| F5 | Anisotropy is not modelled in the demand level (isotropic footprint, one level finer on the host) | Tuning; reported |
| F6 | Resident first level is a stub (0) in the feedback consumer until `helio_component::slot_first_level` exists | Implementation gap, routed to the integration engineer; not a decision |

## Decisions confirmed by the user (2026-12-02)

| Item | Decision |
|---|---|
| G5 slot limit, G5.3 weak devices | **Yes: virtual texture ids plus a GPU indirection table** (no fixed cap; a SceneDB allocator and ABI change, every kind's texture reads, one extra small read per sample). Accepts D8 (ABI bump, pins move together). |
| G1 and G4 tiled residency | **Opt-in per texture group, keeping both paths** (whole-level stays the default; accepts the two-sampling-path cost). Built in stages: measure on the Bistro and voxel projects first, then the page cache and tables, then tile feedback. |
| G6.2 normal maps | **BC5 for normal maps** (half the memory, better quality; a normal-specific sampling expression in the shared sampling function). |
| G6.3 anisotropy | **Per texture group** (several samplers; each texture slot names its sampler; one extra indexed read per sample). |
| G3.1 velocity prediction | **Yes, as a setting.** Default off (it costs resident memory and adds camera motion as a residency input); the user can turn it on. |
| D4 mesh LOD to texture link | **Confirmed: demand decides, no LOD link.** |
| G2.2 spare texture pool, G3.2 shallower ring | Not implemented (recommended against; no trade-off taken). |
| F1, F2 | Accepted: the feedback passes bind the demand buffer per kind; every kind (voxel included) is being routed through demand. |

### Corrections and further decisions (2026-12-02, after the design document)

| Item | Decision |
|---|---|
| G6.2 normal maps (replaces the earlier BC5 decision, which rested on a wrong claim: BC5 does not save memory over BC7, both are 16 bytes per 4x4 block) | **Keep BC7; BC5 is opt-in per texture group** (constant spread on a BC5 group). |
| N2 devices without binding arrays | **Tiled residency is the only path on those devices** (a single page cache binding). |
| N3 anisotropy mechanism | **Six samplers everywhere** (accepts the larger shader compile on devices without binding arrays). |
| G3.1 / N7 prediction | **A dropdown setting with several modes**: off (default), mip-trend, mip-trend plus an extrapolated feedback view, camera extrapolation only. The modes that render an extrapolated view add a second view in Helio terms; they are opt-in. |
| N4, N5, N6 (taken as defaults, not asked: tell me to change) | N4: tiled anisotropy is capped by the 4 texel border and the setting text says so. N5: the physical table follows the device limit. N6: 24-bit id plus 8-bit generation. |
