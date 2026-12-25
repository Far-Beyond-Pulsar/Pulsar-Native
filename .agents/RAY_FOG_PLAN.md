# Ray fog plan (built, default off, 2026-12-12; see section 9 "As built")

Ray fog is a medium that is **only seen where light crosses it**. It adds in-scattered light and nothing
else: it does not dim or tint what is behind it, adds no ambient or sky glow, and so cannot wash a picture
out or impair vision. There is a global kind and a local (volume) kind, and the local kind has a wispy mode.
The target shots: standing under a canopy looking up while the sun filters through the leaves as shafts, and
point and spot lights drawn as beams inside local volumes.

Status: built in Plugin_Fog#7, default off, verified on the probe scene only (section 9). Everything under
"Cost" is still a model, not a measurement. "Unverified" lists what
the plan rests on and has not been read on a GPU. This document follows the helio-architecture skill
(`crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`); its report section is at the end.

## 0. Findings that shape the design (read from the code)

1. **The existing fog cannot make canopy shafts today, and the cause is not its algorithm.** The froxel fog
   lights its media through `shaft_visibility` -> `shadow_map_visibility`
   (`plugins/vendor/fog/feature/shaders/volumetric_fog.wgsl:711-768`), which reads the sun's cascade maps
   (static and dynamic layer, `:763`). The sun defaults to `SunMode::Rays`
   (`plugins/vendor/lights/api/src/shadows/budget.rs:182`), and the shadow allocator then gives the sun no
   maps unless something demands them (`plugins/vendor/lights/feature/shadows/src/lib.rs:529-534`; the fog
   composite demands them, `plugins/vendor/fog/feature/src/fog_composite.rs:253-258`). With
   `impostors.traced_shadows` on, tree casters also leave the sun's faces for a per-pixel trace that only
   exists for G-buffer receivers (`.agents/MESH_IMPOSTOR_PLAN.md`, 4f). The stored foliage plan recorded the
   result: with fog on, shadow-map sun, "the sun's maps hold no trees in this scene, so the froxels are all
   lit", counters at 0 (`.agents/FOLIAGE_STORED_PLAN.md:3195`). Stored foliage was since given a path into
   the sun faces for the maps' non-surface readers (`plugins/vendor/foliage/feature/place/src/stored_shadow.rs:20-30`);
   whether shafts now appear has not been rechecked. **Shafts need a sun visibility that holds the canopy, at
   a point in mid-air. That is the real requirement; the integrator is the easy half.**
2. **The existing fog washes out by construction.** It carries extinction, so any density that makes shafts
   visible also dims the scene (`fog_composite.wgsl:106-108`, `color * T + S`). The foliage work already
   removed an emission stand-in "for the wash-out" and left "no sky in-scatter (open)"
   (`.agents/FOLIAGE_STORED_PLAN.md:3195-3205`).
3. **The existing fog is not expensive at its standard tier.** Measured at a canopy station: fog +0.19 ms,
   composite +0.03 (`.agents/FOLIAGE_STORED_PLAN.md:3209`). Quality High is 192x108x128 cells and a
   60.75 MiB grid (`plugins/vendor/fog/feature/README.md`, "Quality"). So "much cheaper" is true against
   the High froxel tier and its memory, and roughly equal to the Standard tier. The honest claim is in
   section 2.
4. **Canopy casters in the sun's shadow are uneven.** Impostor proxies cast with the atlas's shape
   (`MESH_IMPOSTOR_PLAN.md` 4c). Near Clade plants cast nothing yet; the geometry caster is designed, not
   built (`.agents/CLADE_PLAN.md`, "M4 revised", and the open item at line 2537). Moving or wind-moving
   casters need the dynamic layer; the static layer cannot hold wind geometry (`CLADE_PLAN.md` 3.6).
5. Cascade splits are 16 / 80 / 300 / 1400 m (`plugins/vendor/lights/feature/shadows/shaders/shadow_matrices.wgsl:17`),
   tiles are at most 2048 (`ShadowBudget`, `budget.rs`, atlas budget 160 MiB). Order of magnitude only: a
   cascade covering view depth 16-80 m has a 80-100 m window, so its texel is about 4-5 cm; cascade 0
   about 1.5-2 cm. Leaf gaps that make shafts are 5-30 cm: marginal in cascade 1, fine in cascade 0, and the
   canopy 10-30 m overhead is mostly cascade 1. Not measured.
6. Everything needed for a new effect exists as a seam: `Slot::Media` placement and the colour chain
   (`crates/renderer/helio/crates/helio-frame-api/src/phase.rs:41-95`, `color::advance_aliasing`, used by
   `plugins/vendor/fog/feature/src/feature.rs:60-77`), pixel history (`helio-frame-api/src/history.rs`),
   frame demands (`SUN_SHADOW_MAPS`), `read_optional` inputs, `helio-settings` groups
   (`plugins/vendor/fog/feature/src/settings.rs:13-86`), and the plugin registrations
   (`plugins/vendor/fog/src/runtime.rs:18-51`).

## 1. Data model and ownership

**Owner: the fog plugin (`pulsar.fog`, `plugins/vendor/fog`), as a second feature (`helio.ray_fog`) in its
own crates, a separate settings group, and separate components.** Ray fog is a kind of fog medium; a third
plugin would only split one owner's registrations. A project that disables the fog plugin loses both
(disabled plugin = absent). Core and editor stay kind-free: ray fog reaches the host only through
`RenderFeatureRegistration`, `SceneRowsRegistration`, `SettingsGroupRegistration` and the level editor's
`extend` points, exactly as `runtime.rs` does today, so the layer gate (`just arch`) is unaffected. Nothing
in `crates/core` or `crates/editor` learns a name. (Decision D1 below.)

New crates, mirroring the fog plugin's layout:

| Crate | Holds |
|---|---|
| `helio-pass-ray-fog` (`plugins/vendor/fog/feature/ray`) | rows and contracts (`ray_fog_global`, `ray_fog_volumes`, `ray_fog_settings`), the passes, WGSL, settings group `ray_fog`, stats and debug views |
| `fog_component` (existing) | `RayFogComponent`, `RayFogVolumeComponent`, their source rows and the row join (volume transform to inverse matrix, as the existing local volume's AABB join) |
| `fog_editor` (existing) | "Ray Fog" and "Ray Fog Volume" in the environment mixer (`editor/src/level_editor.rs`), volume wire gizmo |

The consumer's crate owns the row ABI (skill invariant 4); the components assert their layout against it, with
Rust/WGSL layout tests like the existing rows.

**`RayFogComponent` (global).** One per view, resolved like `VolumetricFogSettingsRow` (`view_id` matched
to the camera, `u32::MAX` is the all-view fallback, lowest row wins; `fog/feature/README.md`, "Settings
match view_id"). It is **not** put on a post-process volume: that would make the post plugin know a fog kind
(cross-kind knowledge), and its blend pass (`plugins/vendor/post/feature/src/feature.rs:35`, Media -10)
exists for lens and exposure settings. Local ray fog volumes are the bounded, blendable override.

| Field | Meaning |
|---|---|
| `enabled`, `view_id` | as above |
| `density` (1/m, 0.0005-0.05) | scattering per metre, **not** extinction; nothing attenuates |
| `anisotropy` g (-0.99..0.99, default 0.6) | Henyey-Greenstein; forward lobe for shafts |
| `intensity` (0..8) | gain on the in-scattered light |
| `tint` | colour multiplier of the scattered light (not an ambient colour) |
| `max_distance` (m, default 120) | the march ends here; also the radius the sun visibility must cover |
| `height_falloff`, `height` | optional exponential density with height (ground haze that holds shafts low) |
| `light_filter` | which lights take part: sun only (default), plus lights outside any volume |
| `max_brightness` (default 0.25) | the brightness cap, section 3 (the setting `shaft_cap` can lower it) |

**`RayFogVolumeComponent` (local).** Shape: box, sphere or ellipsoid, from the owner's full transform
(rotation and non-uniform scale included; the existing local fog volume collapses to a world AABB, which
loses rotated boxes). The row stores the inverse affine transform (3 rows of vec4), so the test is one
transform into the unit cube or unit sphere and the edge falloff is a distance in that normalised space.
Convex shapes beyond these (up to 8 planes) are dropped from the plan.

| Field | Meaning |
|---|---|
| `enabled`, `shape`, `size` (from the transform) | volume |
| `density`, `anisotropy`, `intensity`, `tint`, `max_distance` | as global; the volume's value replaces the global's inside it |
| `edge_falloff` (0..1, fraction of the half extent) | smooth fade at the boundary |
| `lights` | `SunOnly`, `LocalLightsOnly`, `All` (default `All`) |
| `mode` | `Uniform` or `Wispy` |
| `quality_bias` | 0.5-2, multiplies the volume's steps |
| wisp: `scale` (m), `speed` (m/s), `contrast`, `warp`, `detail`, `drift` (vec3), `wind_follow` (0..1) | the smoke mode |

Overlaps add, the total clamped by the cap. A view marches at most 64 volumes (a constant shared by CPU and
WGSL): those its rays can cross, nearest first, then the denser. The others are counted, reported and dropped
(section 9, "Volumes, presets and limits").

**Wispy mode.** Density = base x `wisp(p)`, `wisp` a contrast-shaped tiling 3D noise. Choice: one
**64^3 R8 tiling noise texture generated at startup by a small compute pass** (deterministic; no shipped
asset, 256 KiB), sampled with one trilinear fetch per step at `p / scale + drift * t` and one second fetch
at a lower frequency as a domain warp (a cheap stand-in for curl advection). Procedural hash noise per step
costs ALU per octave and would duplicate the smoke hash that `volumetric_fog.wgsl:516-547` already carries;
a texture is one fetch. Wind: read the level's wind sources through the foliage api's `WIND_SOURCES_BUFFER`
with `read_optional` (`plugins/vendor/foliage/api/src/lib.rs:66`), so the volume drifts with the level's
wind when the foliage plugin exists and with `drift` alone when it does not (an absent producer is a
stand-in through the contract, never a private fallback).

## 2. Algorithm

### What is computed

Single scattering, with **visibility and phase but no extinction**:

```
S(pixel) = integral over t in [t0, t1] of  sigma(x_t) * sum_lights( L_i * V_i(x_t) * phase_g(cos theta_i) * atten_i(x_t) ) dt
x_t = eye + dir * t,   t1 = min(opaque depth, max_distance, volume exit)
output = soft_cap(S)       // section 3
```

No `T(0,t)` factor on the integrand and none on the surface, no ambient term, no sky term. This is a
deliberate physical inconsistency (a medium that scatters and does not extinguish) and is what "does not impede
vision" means; it is the one-line semantic decision D3. `sigma` is the density, `V_i` the light's visibility
at `x_t` (section 4), `phase_g` Henyey-Greenstein, `atten_i` the light's own falloff and cone.

### Alternatives considered

| Option | Verdict |
|---|---|
| **A. Bounded screen-space march, quarter-res, jittered, temporal** | **Chosen.** Cost scales with pixels x steps, independent of scene; sun visibility is whatever the provider gives; local volumes only march the pixels they cover; no grid memory. |
| B. Froxel grid (the existing fog pass, a scatter-only medium flag) | Cheapest to build (reuse `cs_inject`, `cs_integrate`). Resolution is the problem: Standard 96x54 froxels are ~29x23 pixels, which smears leaf-scale beams, and High costs eight times the cells and 60 MiB. Kept as the **P0 comparison arm** and the likely low-end fallback. |
| C. Analytic single scatter for global homogeneous fog along the sun | Closed form only without occluders. A canopy is nothing but occluders. Used only as the far-field term (below). |
| D. Radial blur of an occlusion mask from the sun's screen position | Cheap and what many games shipped, but it needs the sun on screen, knows no depth or volumes, brightens the sky, and cannot do local lights. Rejected. |
| E. Epipolar sampling with 1D min-max shadow maps | Very efficient for one source but is built around one light's epipolar lines and a rectified shadow map; sun off-screen and many local lights make it awkward, and it is a large implementation. Rejected for v1. |
| F. Light-cone / shadow-volume geometry | Foliage has no clean silhouette geometry. Rejected. |

### Pipeline (all in one `helio-pass-ray-fog` feature, built only when enabled)

1. **Resolve** (tiny compute): the view's global row and settings, the volume list culled against the
   frustum into a bounded list (<= 64), and per volume its <= 8 lights (against the volume's bounds; sun
   always). Every list length is clamped by a constant in WGSL (`min(count, MAX)`), shared with Rust by a
   layout/bound test as the traced lookup's bounds are (`.agents/SHADER_LOOP_AUDIT.md`, row 7 and "What a
   fix looks like"). This pass deliberately does not use the light tile lists: `light_cull.wgsl:162,236`
   and `remapped_tiles.wgsl:63` are rows 8 and 11 of the loop audit (unbounded by data).
2. **March** (compute, **quarter of the internal resolution**, 8x8 groups): per pixel, the jittered ray
   (interleaved gradient noise advanced by the golden ratio each frame, as `sun_noise` in
   `sun_rays.wgsl`, plus a per-frame step offset), `STEPS` samples (default 16, constant maximum 32), with:
   - the segment clipped to [near, min(opaque depth, `max_distance`)];
   - steps spread by **equiangular sampling** around each local light's closest approach point (so a beam
     near a light needs 8-12 steps instead of 64), uniform for the sun;
   - one sun visibility tap per step, then per volume-light one visibility tap and an inverse-square cone
     term; a **hard per-pixel budget of 32 visibility taps in total** across all volumes and lights, counted
     in `ray_fog.taps_cut` when it cuts (no data-decided loop anywhere in the shader);
   - sky pixels march to `max_distance` along their ray (shafts show against the sky).
   The output texel is RGB scatter plus A the in-scatter-weighted mean distance (used by the temporal step).
3. **Temporal** (compute, same resolution): reproject last frame's result and blend. A fog has no surface,
   so surface-depth reprojection ghosts under translation; reproject each pixel at its stored
   weighted-mean distance (rotation is exact, translation is exact at that distance), validate with a
   3x3 neighbourhood variance clip in RGB, reject on `history_epoch` changes, camera cuts and light/sun
   changes. Blend 0.1 (about 10 frames of integration) by default. History is a pair of quarter-res RGBA16F
   textures (about 1.7 MB each at 690x305); the frame pixel history
   (`history::request(Need::Reprojection)`, CPU work only) supplies the camera composition so no second
   previous-camera store exists.
4. **Composite** (extends the fog composite's slot): at `Slot::Media` **after** `fog_composite` (order 20),
   bilateral (depth-aware) upsample to the internal resolution and **add** the result to the scene colour
   (`out = color + S`), advancing the colour chain with `color::advance_aliasing` so that with ray fog
   absent nothing is read or written. The jitter is the TSR's job after this (TSR runs later in the chain,
   `.agents/LENS.md:29`), so the march uses the unjittered pixel grid.

Far field, past the shaft provider's reach: the sun's visibility falls back to the canopy cover grid
dimming (`helio_mesh_api::RAY_CANOPY_COVER`, the same stand-in `sun_far_cover` uses,
`CANOPY_COVER_SNIPPET`, and `canopy_sky.rs`), and past that to 1 (unshadowed, analytic). That keeps the
integral bounded without a second visibility structure.

### Cost model (4090, internal 2760x1220 for a 3440x1440 output; quarter res = 690x305 = 210k pixels)

All figures are estimates to be replaced by P5 measurements; the forest level frame is about 8-9 ms now
(request), so the hard gate is "global ray fog <= 0.5 ms, total <= 1.0 ms".

| Config | Tap count | Estimated GPU | Notes |
|---|---|---|---|
| Global only, sun visibility from the shadow maps | 210k x 16 = 3.4M sun taps | **0.2-0.35 ms** (march 0.1-0.2, temporal 0.03, upsample/composite 0.06) | texture taps; comparable to today's Standard fog (+0.19, +0.03) |
| Global only, sun visibility by ray query (exact tier) | 3.4M ray queries | **0.35-1.2 ms** | the sun ray pass is 0.1-1.0 ms at native for 13.5M rays and 4.5 ms at the floor worst case (`FOLIAGE_STORED_PLAN.md:1258,1946`); under a canopy every ray meets cut-outs, so the pessimistic end applies; cut-outs capped at 4 for fog |
| + one local volume covering 20% of the screen, 2 lights | 42k px x 16 x (sun + 2) | **+0.06-0.15 ms** | only covered pixels march |
| Many lights: 8 volumes, 32 lights, up to 8 per volume | worst case the 32-tap per-pixel budget x 210k = 6.7M | **+0.3-0.7 ms**, hard-capped by the budget | the cap is the bound, not the scene |
| Forest level, global only, maps provider | | **~0.3 ms (3-4% of the frame)** | |
| Memory | | ~5 MB (history x2, output) + 256 KiB noise | against 60 MiB for froxel High |

Honest comparison with the froxel fog: at the Standard tier the cost is the same class. The gains are the
absence of a 60 MiB grid and a light-cluster cull, per-pixel (not 29x23-pixel) detail for the shafts, and no
extinction, so nothing needs to be tuned down to avoid whiteness.

## 3. Compositing, whiteness and HDR

- **Additive, scene-linear, before TSR and exposure metering**: the same position as the fog composite
  (`fog_composite.wgsl:1-14`), so bloom, exposure and the lens see the shafts' energy once. After the
  lighting, before transparency.
- **No blown-out whiteness**, by construction and by a cap:
  1. no ambient or sky in-scatter and no extinction (nothing adds a floor or lifts shadows);
  2. every light contributes `sigma * L * V * phase`; with `anisotropy` 0.6 the HG peak is about 19x the
     isotropic value, which is where a view into the sun would burn, so
  3. a **soft knee relative to the light itself, not to exposure**: `S_out = cap * (1 - exp(-S / cap))`
     per channel with `cap = shaft_cap x (E_light / pi)` (default 0.25 of a white diffuse surface lit by that
     light). The cap is scene-referred (it follows the sun's intensity), so it does not read metering
     (no feedback loop with auto exposure), and a stat counts the pixels at the knee
     (`ray_fog.cap_hits`) with a debug view of them.
  4. a hard maximum per pixel of 4x cap (the knee's asymptote already bounds it; the hard bound protects
     against NaN/Inf: the output passes through a finite clamp as `finite_clamp` in the fog shader does).
- **Stacking**: independent of the froxel fog; both may be on. Order: sky and aerial perspective -> lit
  scene -> froxel fog composite -> ray fog add. The froxel fog's extinction dims the surfaces behind it but
  does not dim ray fog's light (small, accepted: a scene that needs both is a design choice).
- **Sky and atmosphere**: sky pixels get ray fog along their rays up to `max_distance`; the atmosphere pass is
  untouched and ray fog reads no sky colour.
- **Transparency**: transparent surfaces are drawn after, so shafts behind glass show through it (they are
  in the colour it reads) and shafts in front of glass are missing. Accepted for v1; a later step is
  to integrate to the transparent depth (not planned).
- **Off is identical**: with the setting off or the plugin disabled the graph has no ray fog node
  (nothing exists while off, as the traced-shadow nodes do, `MESH_IMPOSTOR_PLAN.md` 4f). With it on and no
  component or zero density, the march writes zero and the composite is the identity.

## 4. The shadow requirement (the real risk)

Shafts under foliage need `V_sun(x)` for arbitrary points in mid-air that is true to the **leaf-level
gaps**. Providers, behind one WGSL function `ray_fog_sun_visibility(x)`:

| Provider | What it needs | Cost per tap | State |
|---|---|---|---|
| **P-maps: the sun's cascade maps** (`shadow_map_visibility`) | trees present in the faces, both layers read | one or two comparison taps | the path the froxel fog uses; trees were absent when last checked (`FOLIAGE_STORED_PLAN.md:3195`); stored plants now list into the faces for non-surface readers (`stored_shadow.rs:20-30`), unverified |
| **P-shaft: a dedicated near sun face** | one extra orthographic face (default 2048^2, 64 m window = 3 cm texel, static layer only) fed by the same `ShadowCasterSource` seam, with the traced-caster exclusion lifted for this one face | one tap | not built; costs a redraw of the window's casters when the sun or the window moves (the redraw spreading `static_triangles_per_frame` already bounds), 32 MiB if both layers |
| **P-rays: hardware ray query** with cut-out alpha tests, reusing `RayOccluders` (`mesh_ray_through`) | the frame's acceleration structure; stored foliage and impostor crowns must be in it (unverified) | one query, tens of times a tap | the exact tier; only on devices with ray queries |
| **P-cover: the canopy cover grid** | `RAY_CANOPY_COVER` | a few cell reads | far field only; coarse (a slab with a cover fraction) |

**Recommendation.** Default provider `auto`: P-shaft where it exists, else P-maps near the camera, with
P-cover beyond the window and P-rays as a setting for the exact tier. P0 decides the default by measurement.
The reasons: a tap is 10-50x cheaper than a ray query, the canopy is static so the static layer holds it
(shadow pass 0.00 ms in the forest level because the faces are cached), and the shaft map is also what the
fog needs to be independent of whether the sun is traced for surfaces (the sun's surface shadow stays as
it is; only the extra face is added).

Details that decide quality:

- **Leaf scale.** Shadow filtering must not close the gaps. Fog reads the maps with a small fixed PCF
  (the froxel fog's `budget_compare(..., 32u/16u)` is tuned for surfaces); a bias that detaches shafts from
  casters is wrong for fog, which uses a normal-offset-free slope bias and a `0.5 x texel` depth bias. The
  shaft face at 3 cm and the temporal average fill leaf-level gaps; with cascade 1 (4-5 cm) it is marginal
  and the P0 images say.
- **Moving and wind-moving casters.** Characters and props sit in the dynamic layer, which the fog reads
  with the static one (`min(dynamic, static)`), so they cast shafts and are shadowed in them for free.
  Wind-moving foliage cannot be in the static layer (`CLADE_PLAN.md` 3.6): the shaft face uses the static
  (non-wind) canopy, and a **flutter term** (a slow 3D noise that dims `V` by <= 15% as `contrast`)
  stands in for leaves moving, a cheap setting, not a redraw per frame.
- **Clade and impostors.** Impostor proxies cast an atlas-shaped shadow (OK for crowns); near Clade plants
  cast nothing until M4's geometry caster is built, which is an external dependency
  (`.agents/CLADE_PLAN.md`); until then a near plant's shaft comes from its impostor proxy when
  `clade.shadow_source = impostor`.
- **Local lights.** Point and spot lights read their atlas faces with `point_light_face` and the shared
  projection helper (`volumetric_fog.wgsl:746-768`), including their transmission tint, so their volumes
  and beams are shadowed by what already casts for the light. At most 256 shadowed lights are resident
  (`MAX_SHADOW_CASTERS`); an unshadowed light gives an unshadowed beam by design.
- **Code sharing.** `shadow_map_visibility` and `shaft_visibility` currently live in the fog shader;
  `helio-pass-ray-fog` cannot depend on another feature's implementation crate, and copying them is what
  the `one_owner` gate forbids. So P1 begins by moving the visibility functions into a snippet of
  `helio-light-api` (the owner of the atlas contract) and the fog shader uses it too; the old copy is deleted
  in the same change.

## 5. Settings, quality, regression and tools

**Settings group `ray_fog`** (a `helio_settings::Group`, registered through `SettingsGroupRegistration` like
`FOG`; Project Settings shows it with the other renderer groups):

| Setting | Values | Default |
|---|---|---|
| `enabled` | on/off (off = the nodes do not exist) | off |
| `preset` | low, medium, high, custom; sets `resolution` and `steps` | custom (own values) |
| `resolution` | quarter, third, half | quarter |
| `steps` | 8, 12, 16, 24, 32 | 16 |
| `max_distance` | 20-500 m | 120 |
| `shaft_cap` | 0-2, a ceiling over every component's `max_brightness` | 0 (none) |
| `sun_visibility` | auto, maps | auto |
| `sun_maps` | on/off (with `auto` on a ray-query device) | off |
| `local_lights` | on/off | on |
| `temporal_blend` | 0.03-0.5 | 0.1 |
| `flutter` | 0-0.3 | 0.1 |

Presets are data: each follower setting lists its value per preset (`helio_settings::Follows`), no code reads
the preset. Low is quarter and 8 steps, Medium quarter and 16, High third and 24. No preset changes
`sun_visibility`: `auto` already takes rays where they exist, and forcing maps on a ray-query device for Low
would build the shadow atlas. The default is `custom`, so a project's stored values are not overridden.

Not built, and dropped: a `sun_visibility = rays` value (it is what `auto` does wherever rays exist).

Per volume: `max_distance`, `density`, `lights`, `mode` (`wispy`) are the volume component's own fields;
`quality_bias` (0.5-2, default 1) multiplies its steps, up to 32.

**Regression** (`.agents/RENDER_REGRESSION.md`): add `plugins/vendor/fog/regression/cases.toml` and `refs/`
with `ray_fog_off_baseline` (a canopy scene, the setting off, **pixel-identical** to the frame before the
feature existed: bit equality, not a tolerance, and a pass-list comparison in `installed_plugins`:
`plugin_pass_lists` must list the same passes with ray fog off), `ray_fog_enabled_empty` (on with no
components: identical), `ray_fog_canopy_shafts` (the shafts scene: an image metric of the shaft contrast,
mean and p99 radiance of the added term against the stored reference, the cap hit count 0), `ray_fog_local_beam`
(a spot in a wispy volume). Noise floors and tolerances are blessed on a quiet machine per that document.

**Debug views** (the fog category): scatter alone, shadow provider, taps used, cap hits, volumes per pixel.
The history-confidence and wisp-density views are dropped. **Stats** (`ray_fog.*`): `pixels`, `grid_pixels`,
`taps`, `taps_cut`, `cap_hits`, `rays_cut`, `volumes`, `volumes_dropped`, `volume_rows_full`,
`provider_maps`, `provider_rays`, `nonfinite`; the pass's GPU time is the renderer's own pass timing.

**Tooling:** the settings and stats ride the generic surfaces (project settings window, the MCP stats and
settings tools in `.agents/MCP.md`), so the engine MCP needs no tool of its own and a session reads pass
timings without screenshots. Editor: the environment mixer entries, an inspector exposing every component
field through `#[property(min, max, step, category)]` (the `engine_class` pattern at
`plugins/vendor/fog/component/src/component.rs:28-158`), a wireframe gizmo for volumes in the level viewport,
and a live-update rule from the editor-tools directive (edit, see it live, change settings from v1).

## 6. Phases and gates

Each phase's gate includes the layer gate, `cargo test -p one_owner`, `cargo test -p installed_plugins`, the
plugin's tests, clippy on touched crates, and a render regression run through the GPU lock. **Each WGSL
change gets naga and layout tests first and a 4090 smoke before it enters an included file**; every loop
bound is a constant shared with Rust and tested; a stress input that would exceed it must finish in bounded
time (as the traced lookup's bound test).

| Phase | Content | Gate |
|---|---|---|
| **P0 prototype and the provider question** | (a) A CPU or test-harness image of a canopy scene: march + HG + a sun visibility, from each provider, no editor. (b) On the 4090 through the lock, read whether the sun's maps hold the forest level's trees today, with the fog on; if not, why (`stored_sun_shadows`, `traced_shadows`). (c) the froxel arm: the existing fog with a scatter-only flag at Standard and High, the same scene. | Images of arms A/B per provider, shaft contrast and ms side by side; the default provider and the froxel fallback decided from numbers |
| **P1 global** | the visibility snippet moved to `helio-light-api` (fog uses it, old copy deleted); `RayFogComponent`, rows, `helio-pass-ray-fog` resolve + march + composite with the sun only, settings group, off-identical test | off pixel-identical; canopy shafts visible; global <= 0.5 ms; no loop unbounded by constants |
| **P2 local volumes** | `RayFogVolumeComponent`, transform join, the bounded volume list, edge falloff, editor entries (a volume gizmo is not built) | volume rotated/scaled correct; 64-volume stress finishes bounded; overlap adds |
| **P3 wispy** | the 64^3 noise generation, scroll, warp, wind read | no tiling visible at scale; wisp budget +0.1 ms; wind absent = still works |
| **P4 point and spot lights** | per-volume light lists, equiangular sampling, light visibility from the atlas | beam shape against an analytic reference; shadowed beam through a gobo-less occluder (dropped: no case); the 64-tap budget is a tested shader constant |
| **P5 temporal, quality, perf** | history, variance clip, bilateral upsample, flutter, presets, cap, stats, debug views, regression cases blessed, the measured table replaces section 2's | ghosting burst test (`ray_fog_temporal_burst`), measured ms in the forest level and whole-frame cost (still open) |

Decisions to confirm one by one before building (each is a trade-off, not to be batched):

- **D1** Ray fog inside the fog plugin as a second feature (recommended), or its own plugin.
- **D2 DECIDED by the user (2026-12-11): the existing sun cascades only for v1** (no dedicated near sun face; the face is a fallback only if the first P1 image shows aliasing; ray visibility stays an optional labelled tier). Original options: a dedicated near sun face that lifts the traced-caster exclusion for itself
  (recommended, costs a caster redraw and up to 32 MiB), or only the existing cascades, or rays only.
- **D3** No extinction at all (a deliberate non-physical medium), versus an optional tiny extinction slider.
- **D4** Global ray fog as its own per-view component (recommended), or as a block of the post-process volume.
- **D5** Participation by lights: all lights inside a volume, or the existing `god_rays_enabled` flag of the
  128-byte light row (no ABI change either way is proposed; a new per-light flag is a lights-api change).

## 7. Unverified and risks

- ~~Whether the sun's maps (cascade 0/1) hold forest trees today with the fog on, and whether impostor crowns
  and stored foliage are in the acceleration structure.~~ Answered from code in P0 (section 8); **still not
  read on a GPU**: that the maps then hold the canopy at leaf scale in the forest level, and the shaft
  contrast, are unverified (no image was made in P0).
- Whether the maps' texel at the canopy (cascade 1, solved tile size not read) is fine enough for 5-30 cm leaf
  gaps; section 8 gives the arithmetic only.
- Leaf-scale aliasing in shafts at 3-5 cm texels; temporal accumulation may fill it or shimmer.
- Temporal ghosting of a surface-free signal under fast translation; the weighted-mean-distance
  reprojection is not proven here.
- Driver loop safety: all loops are constant-bounded; the plan does not rely on data-decided bounds. The
  loop audit's fog rows (2, 3) show how the existing fog slips here; ray fog must not copy them.
- The cost table is a model. The ray-query throughput figure comes from the sun-ray pass's mixed scenes.
- Interaction with the froxel fog's `SUN_SHADOW_MAPS` demand: a graph without the froxel fog no longer
  creates the maps, so ray fog declares the demand itself (and the shaft face, when built).
- Transparent surfaces do not take ray fog in front of them (accepted).
- A scatter-only medium is not energy-conserving; the cap and the settings are the guard, the look is
  art-directed.
- Editor and gizmo work is outside P0 and was not studied beyond the registrations cited.

## 8. As built / P0 results (2026-12-11, code reading plus one test run; no image, no GPU run)

P0 was run without the editor, without a GPU and without writing feature code. What it answers, with the
evidence, and what it does not.

### (a) Do the sun's cascade maps hold the trees today?

Yes for cascades 0 and 1 by default, for both kinds of tree, **provided something demands the maps**. The
finding in section 0 item 1 ("the sun's maps hold no trees") described a configuration that is no longer the
default; the reasons per caster:

| Caster | In cascade 0/1 faces by default? | Evidence |
|---|---|---|
| Entity meshes drawn as impostors, near meshes (all static meshes with a ready atlas) | **Yes, cascades 0 and 1.** The traced exclusion removes them only from faces `face % 6 >= first_cascade`, and `impostors.traced_shadow_first_cascade` defaults to 2, so cascade 0 (to 16 m) and 1 (to 80 m) keep the meshes' own shadows and cascades 2, 3 do not | `plugins/vendor/meshes/feature/shadow/shaders/caster_cull.wgsl:99-108` (`if face % 6u < traced_sun.cascades.x { return false; }` leaves them in); default 2 at `plugins/vendor/meshes/feature/impostor/src/settings.rs:261-268` and asserted at `:509`; `traced_near` at `.../impostor/src/traced.rs:374` (receivers nearer than split 80 m read the maps alone) |
| Stored foliage plants (no entity) | **Yes, every sun face**, by default. `stored_sun_shadows` returns `faces: true` when the plants are traced, `stored_traced_in_maps` is on (default) and the primary view's sun is traced (default `Rays` on a ray-query device) | `plugins/vendor/foliage/feature/place/src/stored_shadow.rs:71-77`, defaults `settings.rs:116-119`, wiring `plugins/vendor/foliage/feature/gbuffer/src/feature.rs:249-264`; the unit test `traced_plants_reach_the_faces_only_where_rays_shadow_the_surfaces` (`stored_shadow.rs:619`) asserts the default pair |
| Clade near plants | **No**, nothing casts yet (`CLADE_PLAN.md`, M4 revised), unchanged |  |
| Wind-moving foliage | not in the static layer (`CLADE_PLAN.md` 3.6), unchanged |  |

The condition: the sun's maps are built only when demanded. With `SunMode::Rays` the shadow allocator skips
the sun's maps unless `SUN_SHADOW_MAPS` is demanded (`plugins/vendor/lights/feature/shadows/src/lib.rs:527-535`).
The froxel fog composite demands them while the fog is not quiet (`plugins/vendor/fog/feature/src/fog_composite.rs:249-259`),
so with fog on they exist. Ray fog must declare the same demand (section 7).

What this does not give: (1) **entity trees past cascade 1 (80 m from the eye) are not in the maps**
(`first_cascade` 2); the fog selects its cascade by distance from the eye (`volumetric_fog.wgsl:748-751`), so
a map-fed shaft past 80 m sees stored plants only. Raising `traced_shadow_first_cascade` to 3 or 4 buys range
at the cost of redrawing those cascades when the camera moves (the setting's own text). (2) `shaft_visibility`
multiplies the maps by `sun_occlusion_point` and `sun_transmittance_at` (`volumetric_fog.wgsl:711-720`), which
the shafts would have to share or drop. (3) Texel size: the cascade fit is a sphere radius over a tile of at
most 2048 (`budget.rs:43`, `shadow_matrices.wgsl:246-249`: `texel = 2 R / resolution`). Cascade 1 covers view
depth 16-80 m, so R is of the order of 50-60 m and a 2048 tile gives about 5 cm; the solved tile size (it can
be smaller under the 160 MiB budget, `budget.rs:39`) was not read, so this is arithmetic, not a measurement.
Canopy gaps that make shafts are 5-30 cm, so cascade 1 is marginal and cascade 0 (R about 12 m, about 1 cm) is
fine, as section 0 item 5 estimated.

With `impostors.fog_shadows` on (off by default) the maps march also reads the coarse sun map of the traced
casters (`MESH_IMPOSTOR_PLAN.md` "Fog (#2217)"; built 2026-12-25, not yet run). That march binds 10 storage buffers per stage, over wgpu's
default 8: a device below 10 takes the march without the map, and the pass warns (Problems panel).

### (b) Are impostor crowns and stored foliage in the acceleration structure the ray-query sun uses?

- **Entity meshes: yes, as their full geometry**, one TLAS instance per mesh whether or not the mesh is drawn
  as an impostor, with leaves as masked (cut-out) segments the sun ray alpha-tests (up to 16, the meshes'
  `MAX_CUT_OUTS`). A virtual-geometry mesh is traced through its error-bounded fallback or proxy. Evidence:
  `plugins/vendor/meshes/component/src/ray_scene.rs:13-24`, `plugins/vendor/meshes/host/src/ray_proxies.rs:1-41`,
  `plugins/vendor/meshes/api/src/shaders/ray_cut_out.wgsl`. Impostor atlases are not in the TLAS and need
  not be.
- **Stored foliage plants: no.** `plugins/vendor/foliage` has no reference to the TLAS or the ray scene
  (grep for `TLAS`, `SCENE_RAYS`, `RAY_TRACING` in the plugin is empty), and `ray_scene.rs` projects
  `StaticMeshComponent` entities only. Stored plants shade surfaces through the impostor tracer's term
  (`offer_traced`), which is a per-pixel march that exists for G-buffer receivers (the
  direct pass multiplies it into `DIRECTIONAL_VISIBILITY`). A mid-air
  ray query at a fog sample point therefore **misses every stored plant** and sees only entity-mesh trees.
- `helio_mesh_api::RayOccluders` (`mesh_ray_through`) takes an arbitrary ray, so the provider can be called at
  mid-air points. Built: both fogs shade their shafts with it where the frame has rays (Plugin_Fog,
  `shaft_rays.wgsl`). Stored plants are still missing from it, as above: no shafts through them.
- Cost class unchanged from section 2: a tap on the maps is a texture compare; a ray query is a traversal plus
  up to 16 alpha reads under a canopy.

### (c) The image, and why there is none

No existing example or regression case renders fog shafts under a canopy: `plugins/vendor/fog/examples`
holds `volumetric_fog_demo.rs` (a box and a spot, no foliage), and `tools/render_regress` cases do not combine
fog with trees. Building a canopy scene with stored plants and impostor atlases (atlas bake, stored file, a
ray scene) is the forest level itself; it is more than a P0-sized example and was not done. **No PNG was
made.** The one run done: `cargo test --release -p helio-pass-foliage-place --lib stored_shadow` on slot
`pulsar-2`, log `<scratch folder>\p0_foliage_test.log`
: 4 passed, 0 failed, including the default-configuration assertion (traced plants reach the faces where rays
shadow the surfaces). The impostor default `traced_first_cascade == 2` is asserted by the impostor settings
test (`settings.rs:509`), read but not run in P0.

The measurement that remains and decides leaf-scale quality is a GPU one and goes with P1: the forest level,
fog on, the setting `impostors.traced_shadows` on (default), a view up under a crown, `SUN_SHADOW_MAPS`
demanded, reading the fog's shaft contrast (ray fog's debug view of the provider and the map's coverage of the
canopy by the shadow pass's own face stats), in one deliberate 4090 run through the GPU lock. A cheaper
precursor: the caster counts the stored shadow source already reads back (`StoredShadowSource::last_faces`,
`stored_shadow.rs:378`) and the shadow pass stats per face give the plants and meshes in cascade 0/1 with no
image.

### Recommendation for D2

**Cascades only for v1 (P-maps as the default provider), no dedicated near sun face yet; rays only as the
optional exact tier with its stored-plant gap stated.** The numbers behind it:

1. The recommendation of section 4 (a dedicated near face that lifts the traced exclusion) rested on the belief
   that trees were absent from the maps. They are not: entity trees are in cascades 0 and 1 by the shipped
   default (80 m reach) and stored plants are in every sun face. The dedicated face would add a second copy of
   what cascade 0/1 already draw (up to 32 MiB with both layers, a caster redraw whenever its window moves).
2. Rays alone are **wrong for the forest** as built: stored plants are not in the TLAS, so mid-air visibility
   from rays would show no shafts through stored foliage, only through entity trees. They also cost 10-50x a
   tap and need ray-query hardware. Keep rays as the `sun_visibility = rays` setting for
   entity-mesh scenes, labelled with that gap.
3. Texel: cascade 0 (about 1 cm, 0-16 m) is fine; cascade 1 (about 5 cm at a 2048 tile, 16-80 m) is marginal
   for 5-30 cm gaps. The first thing to try in P1 is the temporal average over the maps; the dedicated face
   (3 cm over 64 m) is the **fallback if the P1 image shows cascade 1 aliased**, not the start. This keeps the
   cost of D2 at zero new memory.
4. Reach: past 80 m entity trees leave the maps (`first_cascade` 2). Ray fog's default `max_distance` is 120 m;
   either cap shafts from entity trees at 80 m, or expose the first-cascade setting in the ray fog tooltip.
   Stored plants are unaffected.

The cheapest next step, before building P1's passes, is a small stat-only check in the editor on the forest
level (cascade 0/1 casters per face), then P1.

### Cascade texel and the 80 m reach (Plugin_Fog#17, 2026-12-25; from the solver code, nothing run)

**The tile is 1024, not 2048.** A face is three layers and one frame's update budget must redraw it
(`ShadowBudget::largest_face`, `budget.rs`): with the default 4 Mtexel a 2048 face (12.6 Mtexel) is refused
and every sun cascade gets 1024, whatever `max_resolution` and the light's `shadow_max_resolution` say (the
pass logs a warning). The arithmetic above, at 2048, is half the real texel. 2048 needs
`update_megatexels` of at least 12.6.

`texel = 2 R / 1024`, `R` the fitted sphere of the cascade's slice grown by `CASCADE_LATTICE_PAD` and rounded up
(`shadow_matrices.wgsl`). The splits follow the depths on screen (`view_depth_bounds.wgsl`), so these are for
slices of the sizes used above, at 60 degrees vertical and 16:9:

| Slice (view) | R | Texel at 1024 (default) | at 2048 |
|---|---|---|---|
| 0.5-16 m | 15 m | 2.9 cm | 1.5 cm |
| 16-80 m | 72 m | 14 cm | 7 cm |
| 80-200 m | 176 m | 34 cm | 17 cm |

So past 16 m the default maps do not resolve 5-30 cm leaf gaps. This concerns the maps march only: on a
ray-query device the fog meets entity meshes with rays and reads no cascade unless `ray_fog.sun_maps` is on.

**The 80 m reach: no cap on the shafts.** On the ray tier entity trees are met by rays at any distance. On the
maps tier, trees past `impostors.traced_shadow_first_cascade` (2) are in the coarse sun map with
`impostors.fog_shadows` (off by default), or in the cascades if `traced_shadow_first_cascade` is raised; with
both left alone their shafts end at the second split. Stored plants are in every sun face.

Still open: an image and the shadow pass's caster counts under a canopy in the forest level.

## 9. As built (2026-12-12, Plugin_Fog#7, merged as `b539379`)

Read from the code at that commit. Verified on the probe scene only: the forest level was not run with ray fog on.

**Where it lives.** D1 as recommended: a second feature in `pulsar.fog`, crate `helio-pass-ray-fog`
(`plugins/vendor/fog/feature/ray`). Feature id `helio.ray_fog`, one graph node `ray_fog` ("Fog: Ray Fog") in
`Slot::Media` at order 20, after the froxel fog's composite (10). The node's build adds nothing while the
setting is off: the graph has no ray fog pass. On, it reads the current scene colour and writes
`ray_fogged_hdr`. It consumes `SCENE_LIGHTS` and the row buffers `ray_fog_global`, `ray_fog_volumes` and `ray_fog_wind`.

**Passes, in order** (`pass.rs`, `execute`):
1. Noise: a compute pass that fills the tiling wisp noise once (`noise_ready`), not every frame.
2. Resolve: one workgroup.
3. March: compute at the reduced grid (frame size / divisor).
4. Temporal: compute at the same grid. History is dropped unless the frame follows the previous one with the
   same camera and the same world origin.
5. Composite: a full-screen render pass that adds the light.

Sun visibility uses `helio_light_api`'s `SHADOW_ATLAS_SNIPPET`, `SHADOW_LOOKUP_SNIPPET` and
`SHADOW_VISIBILITY_SNIPPET` (D2: the cascades only). When no shadow pass publishes an atlas, a cleared fallback
stands in, so everything is lit. The `sun_visibility = rays` tier from section 8 was not built. Loop bounds
are constants shared with the shader: 8 global rows, 64 volumes a view of 1024 rows, 8 volumes per pixel, 8 lights per volume,
2 suns, 256 lights scanned, 32 steps and 64 visibility taps per pixel (the rest are dropped and counted).

**Settings** (`RAY_FOG` group, `settings.rs`; project settings, read in `src/runtime.rs`):

| Key | Default | Range |
|---|---|---|
| `enabled` | off | |
| `preset` | custom | low, medium, high, custom (section 5) |
| `resolution` | quarter | quarter, third, half |
| `steps` | 16 | 8, 12, 16, 24, 32 (a component's own count replaces it) |
| `max_distance` | 120 m | 20-500 m, a cap over every component |
| `shaft_cap` | 0 (none) | 0-2, a ceiling over every component's `max_brightness` |
| `sun_visibility` | auto | auto (rays where the device has them), maps |
| `sun_maps` | off | ray tier: also read the sun's shadow maps (#17 below) |
| `local_lights` | on | point and spot lights light local volumes |
| `temporal_blend` | 0.1 | 0.03-0.5 |
| `flutter` | 0.1 | 0-0.3, a slow noise that dims the sun's shafts |

**Components** (`fog_component::ray_fog`; editor entries `environment_ray_fog` and
`environment_ray_fog_volume`; rows from the plugin's derivation):
- `RayFogComponent` (global): density, intensity, anisotropy, max distance, height falloff and height, steps
  (0 uses the setting), tint, and `max_brightness` (the soft cap).
- `RayFogVolumeComponent` (local): `quality_bias` (its steps), shape (box or ellipsoid), size (scaled by the owner), which lights, uniform
  or wispy mode, and the wisp controls (speed, contrast, warp, detail, drift, wind follow).

There is no extinction (D3): nothing behind the fog is dimmed.

**Debug views** 400-404: Scatter, Shadow Provider, Taps Used, Cap Hits, Volumes. Stats: `ray_fog.pixels`,
`taps`, `taps_cut`, `cap_hits`, `grid_pixels`, `rays_cut`, `volumes`, `volumes_dropped`, `volume_rows_full`,
`provider_maps`, `provider_rays`, `nonfinite`.

**Regression cases** (`plugins/vendor/fog/regression/cases.toml`; `ray_fog_probe` at 640x360). All six were
blessed with 3 runs each, every run giving the same value:

| Case | Blessed values |
|---|---|
| `ray_fog_off_identical` | off_identical 1.0 (pixel-identical with the feature off) |
| `ray_fog_canopy_baseline` | image `canopy_off` |
| `ray_fog_canopy_shafts` | image `canopy_on`; scatter mean 0.08379; scatter max 0.45996; non-finite 0; frame 11.9 ms (report only) |
| `ray_fog_zero_density` | scatter mean 0 (exact) |
| `ray_fog_local_beam` | image `beam`; scatter max 128.75; non-finite 0 |
| `ray_fog_wispy_smoke` | image `wispy`; scatter mean 0.20154 |

**Not verified:**
- The forest level with ray fog on: no shaft image, and no measured cost there. Section 2's cost table is
  still a model.
- The final-state gates (clippy, `just arch`, `plugin_pass_lists`, `one_owner`, `installed_plugins`, a
  re-bless): #2280.
- Non-Windows backends.
- The fog shader's old copy of the visibility lookup was still there at this commit; #15 below removed it.

### Ray tier: cut-outs (#2453; written from code, not built or run)

With ray queries the march also traces the frame's TLAS before the terrain sun-occlusion maps
(`shaders/ray_fog_rays.wgsl`). Its query loop never confirmed a candidate, so light went through every
alpha-tested mesh. A cut-out candidate now stops the ray where the meshes' `cut_out_shadow` says the surface is
(`helio_mesh_api::RAY_CUT_OUT_SNIPPET`, the materials' `vg_alpha`, as the sun's surface rays), from either
side. At most `MESH_RAY_CANDIDATES` (1024) candidates a ray, past which it is blocked and counted in
`ray_fog.rays_cut`, and 16 alpha tests (`MAX_CUT_OUTS`), past which each further card dims it by its material's mean
coverage (`cut_out_mean`). Sheets and canopy volumes still pass. Opaque triangles are never candidates and
a scene without cut-outs reads no material or texture. Worst case per pixel: 64 taps x 16 alpha reads.
The ray march binds 11 more storage buffers (19 in all, as many as the adapter's limits allow sun rays).
Stored foliage is still not in the TLAS.

### Shadow reach on the atlas tier (#2380; written from code and a CPU model, not built or run)

The sun cascades are fitted to the visible surfaces (`view_depth_bounds.wgsl`: far split = farthest surface x 1.1).
The march samples them in mid-air to the fog distance, against the sky too, and a sample outside its cascade reads
as lit: looking up under a canopy, a straight-edged region of unshadowed fog, on the side the sun's azimuth
decides. The reader now says how far it samples (`ShadowAtlasDemand::media_reader`, a `MediaReach` set each
frame), which floors the last split only; the march is bounded by the setting `ray_fog.max_distance`, which no shader read before. Cost: while that
distance is past the farthest surface, cascade 3 is coarser and draws more casters. The froxel fog
(`volumetric_fog.wgsl`) had the same hole and now asks too (see below). The ray tier reads no sun cascade unless `ray_fog.sun_maps` is on (see below).
Test: `gpu_media_reach_keeps_sky_rays_inside_the_sun_cascades` (`helio-pass-shadow-matrix`).

### Fixes after "as built" (2026-12-18; written from code, not built or run)

- **Black viewport (Plugin_Fog#14).** With the froxel fog and ray fog both quiet, each publishes its input as
  its output, so the lit image is read as `ray_fogged_hdr`. The graph followed only one such name when it
  computed lifetimes, so the lit image's pooled texture could be handed to a later pass (transparency clears
  it to 0). `helio-core` now follows every pass's `publish_alias` declarations transitively
  (`resource_lifetime.rs`, `published_names`), and both composites declare theirs. A pass that publishes its
  input as its output must declare it.
- **Nothing non-finite reaches the history (#14; written from code, not built or run).** The march tests its
  sums, caps and result by their exponent bits (`v == v` may be folded away). A pixel that fails adds nothing and
  is counted (`ray_fog.nonfinite`, a Problems panel line); a finite result past a half-float texel is stored as
  65504; a large sum goes through the knee instead of being dropped at 60000. The temporal step reads a
  non-finite current texel as 0 and rejects a non-finite history tap (`feature/ray/tests/bad_inputs.rs`).
  The composite only adds, so ray fog cannot darken a pixel: a black frame with it on is its input being lost
  (the alias fault above), or the frame not being submitted (a GPU validation error or lost device in the log).
- **Wind.** The row join copies the level's global wind (the foliage api's `WIND_SOURCES_BUFFER`) into one
  row, `ray_fog_wind` (zero without a wind or without the foliage plugin); the march reads it, turns it into
  each volume's axes and adds `wind_follow` of it to the authored drift. `wisp_speed` scales the authored
  drift only. The pattern now moves the way drift and wind point (it moved the opposite way).
- **The cap (replaces section 3, item 3).** A light's intensity is lux for the sun but candela for point and
  spot lights, and both were added into one cap with no distance. Now the sun's scattering and the local
  lights' are bounded separately. The sun's cap is `shaft_cap x E_sun / pi`. A local light's is
  `shaft_cap / pi x I / mean(d^2)` over the part of the pixel's ray inside its range (and cone). The stat
  `cap_hits` counts either knee.

**Since changed.** On the ray tier `ray_fog.enabled` no longer requests `ShadowAtlasDemand`: only a march that
reads the maps does (`RayFogSettings::reads_maps`, `feature.rs`).

### Cost and the shared lookup (Plugin_Fog#16, #15; written from code, not built or run)

**The +7 ms (#16), measured 2026-12-25.** `ray_fog_probe`, `CASE=canopy`, 4090, current main, per-pass GPU
times, off / on / on with `sun_maps` alternating, medians of 3 rounds (round 1 dropped):

| GPU ms | 640x360 | 2560x1440 |
|---|---|---|
| `RayFog` pass, on | 0.13 | 0.46 (0.23-0.58) |
| Graphics queue, off | 0.57 | 2.41 |
| Graphics queue, on | 0.96 | 2.75 |
| Graphics queue, on with `sun_maps` | 1.31 | 3.12 |

The 7 ms does not reproduce: ray fog adds about 0.4 ms. Its cause is **not identified**. The observation
(2026-12-12) is older than the atlas request on the ray tier (`6630532`, 2026-12-16, removed by `77be9d5`), so
that request does not explain it. The global pass is within the 0.5 ms budget; at 1440p `MediaComposite` adds
0.14 ms outside it.

**Waste removed, same picture.** A medium that scatters nothing or that nothing lights walks no steps; the
global row's height terms are read once a pixel, not once a step; an empty volume row is skipped by its flag;
the composite reads the march's info only for a debug view (4 loads a pixel fewer in the image).

**Sun reach (both fogs).** A medium asks for its reach only while it holds rows (`MediaReach::set`, zero while
quiet), so a graph with fog on and no fog does not coarsen cascade 3. The froxel fog asks for the project's
`fog.max_distance` (default 1000 m), at most 2000 m. Not covered: a view row or a local volume that grows the
grid past the project's distance (only the GPU resolves that range).

**One lookup (#15).** `volumetric_fog.wgsl` reads the maps through `shadow_visibility.wgsl`
(`shadow_map_offset_point`, its froxel-sized slide in metres; `shadow_map_face`; `shadow_map_lit`). Its glass
tint stays its own.

### Stored foliage on the ray tier: `ray_fog.sun_maps` (Plugin_Fog#17; written from code, not built or run)

On a ray-query device the march asks the TLAS and the terrain occlusion pages, and stored foliage is in
neither, so it makes no shafts. The sun's shadow faces do hold stored plants (their impostor atlases, every
face, `stored_sun_shadows`). With `ray_fog.sun_maps` on (**default off**) a sun sample the rays leave lit is
also compared against those maps (`march_rt_source`, the atlas tier's own lookup), and the pass demands the
atlas, the sun's maps and their reach to `ray_fog.max_distance`. Entity trees past cascade 1 are still cut by
the rays, so the 80 m limit of the maps does not limit them.

**Cost, not measured.**

- Memory: the whole shadow atlas, up to the shadow memory budget (160 MiB by default), and the stored plants'
  face rows, grown to the busiest face up to `foliage.stored_shadow_row_budget_mb` (256 MiB by default).
- GPU, march: per lit sun sample one matrix read and a comparison against each of the two atlases. At quarter
  resolution and 16 steps that is up to 3.4 M samples a frame at 690x305 (section 2 models 0.1-0.2 ms).
- GPU, shadow passes: the atlas system runs for every shadow-casting light, not the sun alone. Faces are cached
  and redrawn when the sun, a cascade window or a caster moves, within the per-frame shadow budgets. This is
  likely the larger part: the probe case's wall-clock frame went from 4.24 to 28.2 ms between two builds that
  differed by the atlas on the ray tier, among other things (#16 above).

**Not covered.** It adds nothing where stored plants are kept out of the maps: with the surfaces' sun on maps
(`sun_mode`), with `stored_shadows` or `stored_traced_in_maps` off, and on devices without ray queries while
`stored_traced_shadows` is on (that tier's fog reads the maps already). Lamps get no stored plants (sun faces
only). Plants without a ready atlas and Clade near plants cast nothing.

**Alternatives not taken.** Stored plants in the TLAS costs an instance record and build work per plant.
Querying the impostor tracer from mid-air marches an atlas per sample, millions a frame. The canopy cover grid
has no leaf gaps, so it makes no shafts.

To measure (forest level, one view up under a crown): `RayFog` and shadow pass GPU times and video memory with
the setting off and on, `ray_fog.taps`, and `StoredShadowSource::last_faces`.

**Decided 2026-12-22 (#2453).** Stored trees make shafts on the ray tier through the sun's shadow maps, not by
entering the ray-traced scene. That is the path above, so no code follows from the decision. It stays off by
default: a project that wants the shafts turns on `ray_fog.sun_maps` (Project Settings, "Ray Fog Sun Maps").

### Volumes, presets and limits (Plugin_Fog#18; written from code, not built or run)

- **More than 64 volumes.** The row join now packs up to 1024 volume rows (`MAX_SCENE_VOLUMES`, 160 KiB;
  it packed 64 in row order, silently). `cs_resolve` picks the view's list once a frame: rows outside the four
  side planes of the frustum are skipped, and of more than 64 the nearest to the camera are kept (distance to
  the volume's bounding sphere, 0 inside), the denser first at a tie. The list is in row order, so a level with
  64 or fewer draws as before; the march loops over the list only. Drops are counted and reported in the
  Problems panel (`RayFogPass::diagnostics`). Per pixel the march still takes the first 8 of the list that the
  ray crosses, in row order.
- **Quality bias** is a fourth vec4 of the volume row (now 40 words).
- **Tests:** `feature/ray/tests/volume_stress.rs` (the resolve on a GPU: order, frustum, 4096 rows bounded),
  `ray_fog_volume_stress` and `ray_fog_temporal_burst` in the plugin's regression cases (not blessed yet).

## Sources (technique references; not fetched beyond the search listings unless noted)

- Wronski, volumetric fog with froxels, 2014: https://www.advances.realtimerendering.com/s2014/wronski/bwronski_volumetric_fog_siggraph2014.pdf
- Hillaire, physically based and unified volumetric rendering, 2015: https://www.slideshare.net/DICEStudio/physically-based-and-unified-volumetric-rendering-in-frostbite
- Engelhardt and Dachsbacher, epipolar sampling for shadows and crepuscular rays, I3D 2010: https://www.doi.org/10.1145/1730804.1730823
- Chen, Baran, Durand, Jarosz, real-time volumetric shadows using 1D min-max mipmaps, 2011: https://cs.dartmouth.edu/wjarosz/publications/chen11realtime.pdf
- Fast, flexible, physically based volumetric light scattering (GDC 2016 notes): https://developer.download.nvidia.com/gameworks/events/GDC2016/Fast%20Flexible%20Physically-Based%20Volumetric%20Light%20Scattering%20-%20Notes.pdf
- Volumetric light scattering as a post-process (GPU Gems 3, chapter 13; the radial blur option), not fetched: https://developer.nvidia.com/gpugems/gpugems3/part-ii-light-and-shadows/chapter-13-volumetric-light-scattering-post-process
- Kulla and Fajardo, importance sampling techniques for path tracing in participating media, 2012 (equiangular sampling), not fetched: https://www.arnoldrenderer.com/research/egsr2012_volume.pdf
- Goudriaan 1977, Spitters 1986: only through the cited canopy pass; not used by this plan.

## Report (helio-architecture)

- **Design:** a second fog feature (`helio.ray_fog`) in `pulsar.fog`: scatter-only, quarter-res bounded march,
  temporal at a weighted-mean distance, additive composite after the fog composite, with one visibility
  function and interchangeable providers; global and volume components owned by the fog plugin, rows owned by
  the pass crate. Nothing in core or editor learns a kind.
- **AAA comparison:** froxel grids (Wronski 2014, Hillaire 2015) are the standard and are what the existing fog
  is; this plan chooses a screen-space march because the target is detail at leaf scale and no extinction,
  and keeps the froxel arm as the measured alternative and the low-end fallback. It scales with pixels x
  steps (bounded), covered pixels only for volumes, lights per volume (bounded), not with scene objects.
- **Deleted:** nothing yet; P1 deletes the fog shader's own copy of the visibility functions when they move to
  `helio-light-api`.
- **Verified:** nothing run. Read: the files cited above. Not verified: every item in section 7.

### One media composite (2026-12-23)

Ray fog has no composite of its own any more. Its feature publishes `ray_fog_layer` (the light it added; it takes
none away) and `ray_fog_layer_info` (mean distance, surface distance) through `helio_frame_api::media`, and Helio's
media composite puts it at its depth among the fog, smoke and clouds. `ray_fogged_hdr`, `ray_fog_composite.wgsl` and
the froxel fog's `fog_composite` are gone; what the sections above say about them is the record of the first build.
The froxel fog's own demand for the sun's maps moved from its composite to `VolumetricFogPass`.
