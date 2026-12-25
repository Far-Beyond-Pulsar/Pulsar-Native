# Pipeline audit (2026-12-24)

A read-only audit of every render pipeline, the switching path, and the forward pipeline.

**How sure this is.** Everything here comes from reading the source. Nothing was built,
run or looked at on screen. "Read" means the code says so directly. "Inferred" means it
follows from several pieces of code and needs a run to confirm. Helio was being edited on
`feat/typed-bindings` while this was written, so line numbers under
`crates/renderer/helio` are approximate.

Short paths used below:

| Short | Path |
|---|---|
| `helio/` | `crates/renderer/helio/crates/` |
| `hr/` | `crates/core/engine_backend/src/subsystems/render/helio_renderer/` |
| `rr/` | `crates/core/engine_backend/src/services/render_runtimes/` |
| `plug/` | `plugins/vendor/` |

## 0. Most important findings, in order

1. **Forward runs the ray-traced direct-light chain and throws it away** (inferred, likely the largest GPU waste). `lights_direct` sits in `Slot::LightingInputs` 1 (`plug/lights/feature/direct/src/lib.rs:1397-1422`), which Forward opens. Its build (`lib.rs:1251-1270`) checks enabled, primary view and tracers, not the lighting model. It reads the G-buffer, which nothing writes in Forward.
2. **Forward renders shadow maps every frame and opaque geometry never samples them** (read). `shadow_atlas_needed` returns true for the forward model (`plug/lights/feature/shadows/src/feature.rs:63-67`). The forward opaque shader includes the unshadowed light snippet (`plug/meshes/feature/forward/src/lib.rs:19-34`).
3. **Forward draws only static and skeletal object meshes** (read). Every drawer placed in `Phase::GBuffer` is absent: foliage, virtual geometry, mesh instance sets, impostors, decals, voxel terrain, portals. Nothing tells the user.
4. **Forward has no ambient or indirect light** (read). The engine's ambient light has intensity 0 (`hr/scene_renderer.rs:370-375`), so sides facing away from every light are black.
5. **Switching gives almost no feedback** (inferred). The old picture keeps drawing while the new graph builds, with no lasting indication.
6. **A rebuild can keep the wrong camera-jitter flag** (read in the code path; visual effect inferred). Turning upscaling on or off rebuilds the same pipeline, and that path never recomputes `enable_jitter`.
7. **No regression case uses Forward** (read: no `plug/*/regression/cases.toml` mentions it).
8. **Three of the five example pipelines do not do what they claim** (inferred): they contain no pass that draws meshes.

## 1. Every selectable pipeline

A pipeline is a `.rendergraph` asset and its id is its project-relative path. There is no
engine default. "None" is a valid choice.

### 1.1 Shipped by `pulsar.default_pipelines`

Generated in memory from `helio-presets` for the enabled plugins
(`plug/default_pipelines/src/lib.rs:82-133`). The pass order is `Preset::nodes`
(`helio/helio-presets/src/presets.rs:161-230`).

| Pipeline | Claim | What it really runs | Verdict |
|---|---|---|---|
| `Deferred` (lib.rs:82-97; also the fallback, :317-320) | "Full deferred pipeline: shadows, GI, sky, fog, post-processing; TSR when the project enables it, FXAA otherwise." | frame setup, prepare, shadow casters, background, visibility (culls, Hi-Z), G-buffer phase, geometry slot, feedback, lighting inputs, deferred lighting model, lighting slot, overlay, media, transparent, anti-aliasing, post-process, selection, display | Matches, for the plugins that are enabled. |
| `DeferredFxaa` (lib.rs:98-104) | "Deferred lighting with FXAA instead of temporal resolve." | Deferred with the FXAA node | The anti-aliasing claim matches. With project upscaling on, it still renders at the reduced TSR scale with no TSR pass (section 3.3). |
| `Forward` (lib.rs:105-111) | "Forward-lit opaque geometry, no G-buffer." | frame setup, prepare, shadow casters, background, visibility, forward opaque, feedback, lighting inputs, lighting slot, overlay, media, transparent, FXAA, post-process, selection, display (presets.rs:521-533) | The literal claim holds. It does not say that there are no shadows, no ambient, and most object kinds are missing. |
| `Sprites2D` (lib.rs:112-119; role `world2d`, :322-326) | A 2D world, nothing lit, no tone map; what a `.level2d` runs | frame, prepare, canvas, selection mask, display, output (presets.rs:167-178) | Matches. It has no background pass; check that uncovered pixels clear. Non-primary views compose the Deferred model (presets.rs:436-446). Renders at render scale 0.75 by default, so pixel art is resampled (section 3.3). |
| Lighting-model pipelines | one per extra lighting model a plugin brings | none exist today | |

A missing lights plugin changes what Forward is: the forward model is registered by lights
(`plug/lights/feature/cull/src/feature.rs:30-35`). Without it Forward resolves to `unlit`,
which is G-buffer shaded. "Forward, no G-buffer" is then false (inferred).

### 1.2 `render_bps` examples

Served read-only under `plugins/<plugin>/examples/` from
`plug/render_bps/examples_assets/`, and selectable in World Settings. Another agent was
editing this plugin; re-check the node lists before fixing.

| Example | Claim | Nodes | Verdict (inferred) |
|---|---|---|---|
| Minimal | smallest graph, the frame draws nothing | start to output | Matches, but selecting it gives an undefined or black view and a "no pass writes the output" routing issue. |
| LeanForward | frame setup, background, depth pyramid, unlit geometry, FXAA, post-processing | frame(forward), background, hiz, unlit, fxaa, post_process | **False.** No geometry pass (no forward_lit, no gbuffer), so `unlit` reads a G-buffer nothing writes and no mesh appears. |
| NoPostProcess | deferred-model pipeline with FXAA, to look at raw scene-linear output | frame(deferred), background, hiz, gbuffer_clear, fxaa | **False.** No geometry and no lighting. |
| DebugOverlays | forward pipeline ending in the debug display passes | frame(forward), background, unlit, fxaa, post_process, buffer_view, perf_overlay, debug_draw | **False.** No geometry pass. |
| Resources | resource nodes | background plus unused texture and depth nodes | Matches roughly; no tone map. |

`examples_assets/README.md` repeats these claims.

### 1.3 Sample projects

No `.rendergraph` file of their own was found in `D:\Pulsar Projects` (empty-test,
Samples\ElectricDreams and its project folders, voxel-reference-project),
`D:\voxel_project` or `D:\pulsar-demo`. The ElectricDreams levels read name
`plugins/Default Pipelines/default/Deferred.rendergraph`. A level without
`render_pipeline` migrates to `helio.deferred`, which `Deferred` replaces.

## 2. The switching path

### 2.1 Steps

1. World Settings: `select_pipeline` writes `world_settings.render_pipeline` and bumps the version (`crates/editor/ui_level_editor/src/ui/world_settings/panel/pipeline_section.rs:217-228`). The "None" button is at :161-176.
2. A poll loop copies the value into every viewport's mailbox, main and split (`.../ui/panel/lifecycle.rs:605-618`).
3. `set_render_pipeline` stores `requested_pipeline` (`hr/renderer.rs:688-689`).
4. `needs_build` is true while `applied_pipeline` differs from `pipeline_state(requested)` (`hr/renderer.rs:1610-1618`).
5. The render scheduler sees that and submits a pooled task "Build Helio renderer: <label>" (`rr/scheduler.rs:250-264`, :440-524). Only one such task runs at a time across all runtimes.
6. The task calls `prepare_for_render`, which calls `swap_pipeline_if_changed` (`hr/renderer/prepare.rs:106-121`) and records the pipeline as applied at once.
7. `set_pipeline_state` asks the registry to create the pipeline (`hr/scene_renderer.rs:448-479`). The editor viewport uses `Background` mode (`services/gpu_renderer.rs:54-57`).
8. Helio starts an off-thread build (`helio/helio/src/renderer/pipeline_control.rs:279-336`). A newer request replaces the one in flight (:260-277).
9. `finish_pipeline_build` installs the graph, or on failure replaces the picture with a status screen (:497-545). `needs_frame` stays true while a build is in flight (`renderer_impl.rs:847-852`), so the view keeps polling.

### 2.2 What the user sees

| Case | What shows |
|---|---|
| First build, or from "None" or Invalid | Status screen "Building the render pipeline" and the editor loading overlay |
| Switch between two working pipelines | The old picture keeps drawing. The "Building" screen is only shown when nothing is ready (pipeline_control.rs:320-324). The panel shows the new name at once, with no progress. |
| Build fails | Status screen with the reason, plus an error finding "The render pipeline X does not build" in Problems (`services/renderer_findings.rs:118-140`). The working graph is gone. |

The loading overlay (`.../viewport/helio_viewport/frame_pump.rs:30-52`) follows
`runtime.is_building()`, which is the short scheduler task, not Helio's off-thread build.
During a switch it would flash or not appear, and the Tasks window shows a "Build Helio
renderer" task that ends before the pipeline is ready (inferred).

**Fix:** drive one indicator from `pipeline_change_pending()` plus the requested id
(overlay or viewport badge "Switching to Forward...", and the same in World Settings), and
show the active pipeline, not the requested one, until the swap.

### 2.3 What blocks

- `pipeline_state(requested)` is called from the panel's render on the UI thread (pipeline_section.rs:114) and can reach `ensure_project_pipelines`, which holds a lock while it registers everything (`hr/pipelines.rs:636-671`). `list_pipelines` is also called in render (:51, :116).
- `probe_cache` holds its mutex through a 1 to 2 s probe and may run it on the caller's thread (`hr/pipelines.rs:304-453`).
- A pipeline build waits behind any other runtime's build task (scheduler.rs:440-443).

### 2.4 What can fail silently

- The registry watcher drops events when it lags (`hr/pipelines.rs:697`), so a saved graph edit can be missed.
- `refresh_project_pipelines` swaps the registry before it records failures (`hr/pipelines.rs:504-606`, window around :588-600). A graph that just became invalid can look `NotFound` ("no provider offers") for an instant (inferred).
- A broken edit of the current pipeline removes the last working picture (`hr/pipelines.rs:181-200` then `show_invalid`). Keeping the old graph and reporting the error would be kinder.
- The panel's watcher loops with `continue` on every receive error, including a closed channel, which would spin (pipeline_section.rs:205-208).
- Pipeline factories capture the node registry as it was at registration (inferred). After a plugin is enabled or disabled, pipelines may keep the old nodes until a `.rendergraph` file event.
- `guard_build` catches panics and validation errors (pipeline_control.rs:731-771). Error scopes are per thread, so errors raised on batched compile threads may escape (inferred).
- Known issue, not fully fixed: a settings change can leave the viewport on "Building the render pipeline" (`.agents/RENDER_RUNTIMES.md`, "Known issues", around :292-321).

### 2.5 State that survives a switch

| State | Where | Risk |
|---|---|---|
| `enable_jitter` | Set from the graph only in `install_pipeline_graph` (`setup.rs:120`). The rebuild path for a ready pipeline goes `install_replacement_graph` (`resize.rs:107-124`) to `replace_graph` (`renderer_impl.rs:933-940`), which does not set it. | **Likely bug.** Upscaling turned off leaves jitter on under FXAA (whole-picture shimmer). Turned on, TSR gets no jitter (no anti-aliasing gain). Fix: set it in `replace_graph`. XR's forced-off flag (`renderer_impl.rs:1033`) needs keeping. |
| Scene and feature derivations | Only ever added (`renderer_impl.rs:944-954`) | A derivation from the old pipeline keeps running and costing after a switch (inferred). |
| Persistent pass state | Inherited only for the same id (pipeline_control.rs:523) | Fine. |
| Debug view mode | Re-applied to the new graph | A mode that needs a G-buffer does nothing in Forward, with no notice (inferred). |
| Render scale | Follows the TSR setting, not the graph | Section 3.3. |
| Host parts, view payloads | Persist (`hr/scene_renderer.rs:530-550`) | Intended. |

## 3. Forward in detail

### 3.1 How it draws

- `forward_lit` opens `Phase::Forward` (`plug/meshes/feature/forward/src/feature.rs:35-56`) and clears depth itself (`forward/src/lib.rs:560-567`).
- One pipeline set and indirect draw per material segment, no depth prepass, no front-to-back order (`lib.rs:925-946`).
- The pixel shader runs the material, then the tile and depth-bin light lists (directional and local), ambient and emissive.
- It uses a fallback pipeline until the segment readback arrives (`lib.rs:906-923`).
- `forward_lit_feedback` draws the geometry a second time at reduced resolution for texture streaming (`feature.rs:63-92`).

### 3.2 Correctness gaps against Deferred

| Gap | Evidence | Sure? |
|---|---|---|
| No shadows on opaque geometry (maps or traced); transparent surfaces and fog are shadowed, so they disagree with the ground | forward `lib.rs:19-34`; `plug/meshes/feature/transparent/src/lib.rs:869`, `:1794` | read |
| No ambient, GI, sky light or reflections | `hr/scene_renderer.rs:370-375`; no probe or environment sample in `forward_lit.wgsl` | read |
| No ambient occlusion | GTAO is gated to the deferred model | read |
| No screen-space or planar reflections, no traced lights in the picture, no water transmission, no baked irradiance | gated to deferred or `BeforeLighting` | read |
| Missing object kinds: foliage, virtual geometry, instanced mesh sets, impostors, decals, voxel terrain, portals | their nodes are in or before `Phase::GBuffer`: `meshes/feature/impostor/src/feature.rs` (G-buffer drawers), `meshes/feature/vg/src/feature.rs:89-195`, `meshes/feature/instance-sets/src/feature.rs:54`, foliage `gbuffer/feature.rs:291-628`, decals `feature.rs:39`, voxel `feature.rs:158`, portals `instances/feature.rs:64` | read |
| Instanced mesh sets and possibly others may still cast shadows while not drawn | the set's shadow drawer is still placed (`instance-sets/src/feature.rs:72-73`) | inferred |
| Skeletal and static meshes, selection outline, specular anti-aliasing, grid | present | read |
| No motion vectors, so no temporal resolve or motion blur | forward shader writes colour and depth | read |
| Editor buffer view modes (normals, lighting only and so on) have nothing to read | no G-buffer, no debug mode in forward globals | inferred |

### 3.3 What a frame spends that it should not

1. Direct-light sampling, history and denoise on an unwritten G-buffer, on ray-capable hardware (finding 1). Check the profiler for `lights_direct` passes in Forward.
2. The acceleration structures and tracers that feed (1) (inferred).
3. The whole shadow path: matrices, atlas, mesh shadow drawers. Only transparent and fog read it.
4. Portal and visibility culling for things Forward cannot draw (`occlusion-cull` `portal_occurrence_cull`, portals `portal_cull`).
5. The feedback redraw of all geometry each frame it is enabled.
6. Overdraw: full lighting on every covered fragment with no depth prepass, and a `discard` in the opaque shader that can defeat early depth writes (the discard effect is inferred and driver dependent).
7. A bind group key that clones about a dozen GPU handles every frame (`lib.rs:721-741`); small.

**Resolution.** `apply_render_scale` uses the TSR preset's scale whenever `tsr_quality` is
set, else `render_scale` (`helio/helio/src/renderer/resize.rs:156-167`). It does not look
at whether the graph has a TSR pass. So:

- With upscaling on, Forward, DeferredFxaa and Sprites2D render small and are stretched with no temporal reconstruction: blurry.
- With upscaling off or "auto" without temporal content, every pipeline renders at the project's `render_scale`, whose default is 0.75 (`helio/helio-settings/src/lib.rs`, `RENDERER`, `render_scale`). That is intended by the setting, but it matters when comparing sharpness and cost. Set it to 1.0 for the checks below.

**Occlusion.** `occlusion_cull` tests against the previous frame's Hi-Z and copies the
whole list through whenever camera, scene, segments or size changed
(`plug/meshes/feature/occlusion-cull/src/lib.rs:1062-1093`). So while the camera moves,
nothing is occlusion culled, in Forward and Deferred alike. For Forward, which pays full
lighting per overdrawn fragment, this matters more. No current-depth recovery pass was found.

### 3.4 Optimisations, by likely value

| # | Change | Kind | Expected effect |
|---|---|---|---|
| 1 | Gate `lights_direct` and its tracer, history and denoiser chain on the lighting model (`resolves()`/`BeforeLighting`), as `gi_resolve` does | pure saving, no picture change | very large on ray-capable GPUs |
| 2 | Decide shadows: sample them in forward opaque through the forward shadow group transparent already uses (recommended, a correctness fix), or stop rendering the atlas when nothing samples it | correctness or saving | large either way |
| 3 | Use the TSR scale only when the graph has a temporal resolve | sharpness | fixes blur; costs pixels back, so report both |
| 4 | Depth prepass, or sort segments front to back, and move `discard` to cut-out pipelines only | saving | large in dense scenes |
| 5 | Current-depth occlusion recovery for moving cameras (shared with Deferred) | saving | large in occluded scenes |
| 6 | Sky or probe ambient in the forward shader | correctness, small cost | removes black surfaces |
| 7 | Skip the feedback redraw without streaming demand, or run it less often | saving | medium |
| 8 | Skip portal, impostor and other culls whose results Forward cannot draw | saving | small to medium |
| 9 | Add `Phase::Forward` drawers for the missing kinds, or say in the description and Problems which kinds are not drawn | correctness | needed for "renders correctly" |
| 10 | Consider MSAA, forward's usual strength | design choice, needs a decision | quality, has a cost |

The description of `Forward` should be updated to match whatever is true after these.

## 4. Visual test checklist

**Setup.** Upscaling "Off" and Render Scale 1.0 unless a step says otherwise. Keep the
profiler or pass timings open. Levels are in
`D:\Pulsar Projects\Samples\ElectricDreams\project\scene\`:

| Level | Intended use (from its name; contents not opened) |
|---|---|
| `default.level` | general baseline |
| `light_test.level` | lights, shadows, ambient |
| `ground_test.level`, `texel_test.level` | materials, sharpness, texture streaming |
| `cover_test.level` | cut-out foliage and coverage |
| `faithful_slice.level` | dense scene, performance |

Also `D:\Pulsar Projects\voxel-reference-project\voxel_planet.level` (voxels) and
`D:\Pulsar Projects\empty-test\scene\default.level` (empty). No forest showcase level was
found under `D:\Pulsar Projects`. Do not load the 3 km forest: it resets the GPU.

### Switching (run once)

- [ ] Deferred to Forward to DeferredFxaa to None and back, ten times: each switch arrives, with no stale picture and no stuck "Building" screen.
- [ ] Switch twice quickly: the last choice wins.
- [ ] While switching, is there any sign something is happening? Note the time until the picture changes.
- [ ] Split viewports: all change together; note the delay between them.
- [ ] Select Minimal: the view says why it is empty.
- [ ] Break the current project graph and save: the error is in the viewport and Problems; fix and save, it recovers.
- [ ] Toggle upscaling on, then off, without switching pipeline: still image stays stable (no shimmer), edges stay anti-aliased. Then switch pipeline and compare: a difference confirms the jitter bug.
- [ ] Disable and enable a plugin, then switch: the passes follow.
- [ ] Save, close and reopen the level: the same pipeline loads.

### Deferred (`default`, `light_test`, `cover_test`, `voxel_planet`)

- [ ] Shadows, GI, sky, fog, ambient occlusion, reflections and decals all present.
- [ ] Every object kind in the level is drawn.
- [ ] Sharp at rest; no smear in motion with upscaling on.
- [ ] Debug view modes each show something sensible.
- [ ] Selection outline and grid correct.

### DeferredFxaa

- [ ] Same content as Deferred with upscaling off; only edge quality differs.
- [ ] With upscaling on: is it blurrier than at scale 1.0? (expected today)

### Forward (`light_test`, `ground_test`, `cover_test`, `faithful_slice`)

Capture each view next to Deferred from the same camera.

- [ ] Meshes and skeletal meshes drawn with the same materials.
- [ ] Shadows under objects (expected missing).
- [ ] Faces turned away from lights (expected black).
- [ ] Which objects are missing: foliage, instanced sets, impostors, virtual geometry, decals, voxels, portals.
- [ ] Shadows cast by objects that are not visible.
- [ ] Cut-out materials, double-sided, glass and water over opaque.
- [ ] Sky, clouds, fog, particles, emissive, bloom, exposure match Deferred.
- [ ] Many local lights: same falloff and no tile-shaped cuts.
- [ ] No pop or flash in the first seconds (fallback pipeline) or when materials load.
- [ ] Pass list: note any `lights_direct`, denoise, history, shadow and cull passes, and their times.
- [ ] Frame time against Deferred at the same resolution, still and moving.
- [ ] Without the lights plugin: still draws, and note what it became.

### Sprites2D (any `.level2d`; none was found in the sample projects, so make a small one)

- [ ] Sprites in order, transparency correct, uncovered pixels cleared with no trails.
- [ ] Colours match the source images (no tone map).
- [ ] Pixel art sharp at scale 1.0; note the blur at the default 0.75.
- [ ] Selection outline and picking work.

### Examples

- [ ] LeanForward, NoPostProcess, DebugOverlays: confirm that no mesh is drawn.
- [ ] Resources: shows the background only, with no error.

## Not checked

- Nothing was compiled, run or captured. No frame times were measured.
- Level contents were not opened.
- Whether `lights_direct` actually executes in Forward on the test machine.
- The sky, fog, water and particle passes under Forward beyond their declarations.
- Game (packaged or embedded) switching; only the editor path was followed.
