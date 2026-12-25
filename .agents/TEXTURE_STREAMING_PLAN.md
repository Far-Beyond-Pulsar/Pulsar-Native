# Texture streaming and quality: plan

Status: proposed (2026-12-01). Phase 0 and 1 are being built; phases 2 to 6 start from the design reports of wave 1.
Governs: `.agents/MEMORY.md` (tiers, settings), `.agents/LEVEL_LOADING.md` ("Asset streaming"), `.agents/LOD.md`.

## Why

Today a texture is held at one size for the whole project, and that size drops for every texture at once when total
memory passes `streaming.texture_vram_budget_mb`. Nothing picks a resolution from what is on screen, nothing evicts a
texture that has not been seen, and one setting (`texture_stream_pool_mb`) is documented as a VRAM budget but, per the
audit in `NEURAL_TEXTURE_COMPRESSION_PLAN.md` section 1, does not bound textures.

What exists (verified in code on 2026-12-01): cook to BC7 with mips (`helio_component/src/cooked_texture.rs`); global
detail bias (`texture_detail.rs`); coarse-first loading and staged per-frame uploads; per-component `TextureOptions`
(`texture_options.rs`); a texture table of 4096 slots on bindless devices (`helio-core`, `TEXTURE_TABLE_LIMIT`).

## Rules every phase follows

1. **Layering.** Core and editor know no kind. Anything specific to a texture's use lives in the plugin or in
   `helio_component`; SceneDB keeps generic residency and knows no component types. `just arch` must pass (it cannot run
   from the agent shell: no python on PATH, so name that in the report and check dependencies by reading `Cargo.toml`).
2. **Rendering work loads the `helio-architecture` skill first** (`crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`)
   and ends its report with: Design, AAA comparison, Deleted, Verified. Helio's core has zero knowledge of specific types;
   only passes know their own. No dual-mode fallbacks: replace, do not add beside.
3. **Every setting is real.** A setting that does nothing is removed; a limit that is advertised is enforced and tested.
4. **Everything written to disk has a limit** (`.agents/DISK_USAGE.md`). Mip or feedback caches get a declared location.
5. **Minimum cost.** No frame-thread blocking, no per-frame scan of the World, no readback that stalls; budgets in ms.
6. **Tests assert behaviour**, with a GPU test where the claim is about the GPU (take the `DEVICE_CREATION` mutex).
7. **Do not commit or push.** The user commits. Submodule changes (SceneDB, Helio, plugins) are listed in the report with
   their repository; the merge order is dependency first (`/bump-deps`).
8. **One shared target directory** (`CARGO_TARGET_DIR=D:\cargo-target\pulsar`), no per-task targets, no changed feature or
   RUSTFLAGS sets. Do not touch `Cargo.lock` beyond what the change needs and do not run `hack_gen`.
9. **File ownership.** Two writers never edit the same file. A phase's brief names the files it may touch.
10. **Report faithfully:** what was built, what was run, what was not run.

## Phases

| Phase | Goal | Main owners (files) | Gate |
|---|---|---|---|
| 0 | Truth: audit `texture_stream_pool_mb`, correct `MEMORY.md` (derived cache default is 32768) | `.agents/MEMORY.md`, `pulsar_settings/project/streaming.rs` | claims match code |
| 1 | Honest budgets: pool setting enforced or removed; budget re-evaluates textures already bound; bias does not wait for a rebind | `helio_component/{texture_detail,texture_assets}.rs`, `engine_backend/scene/helio_bridge.rs` | unit + GPU tests: shrinking budget lowers resident bytes without rebinding by hand |
| 2 | Per-texture mip residency: each texture holds the mips its views need (plus a floor), grown and dropped in place | SceneDB `TextureStore` (generic partial-mip residency), `helio_component` (policy) | GPU test: far texture holds fewer mips than near; memory follows camera |
| 3 | Demand source: which mip each texture needs this frame, without a stall (GPU feedback or CPU estimate from bounds and screen size) | Helio pass owning material sampling, `helio_component` | no frame-thread wait; measured cost in ms |
| 4 | Texture groups and quality presets in project settings; per-texture override on the asset; per-platform tier | `pulsar_settings`, import/asset metadata, settings UI | settings page lists only live settings; saved assets migrate |
| 5 | Slots: variant normalisation (first, before phase 4), the video memory of an unseen texture given back (its slot id is kept: the slot-id relief is a planned SceneDB change), exhaustion is a Problems finding. No LOD-to-texture link: far objects need fewer mips through phase 3 demand | `helio_component`, `pulsar_findings` | Problems panel shows exhaustion; one image no longer takes slots for identical cooks |
| 6 | Visibility and verification: per-texture residency in the Memory Explorer; render regression and benchmark | `ui_log_viewer` memory views, `tools/render_regress` | `just render-regress` within tolerance; numbers recorded |

Phase order matters: 1 before 2 (budget must be honest before it is refined), 3 designs with 2, 4 and 5 can start after 2's
interface is fixed, 6 closes.

## Team

| Role | Owns | Wave |
|---|---|---|
| Budget and settings engineer | phase 0, 1 | 1 (builds) |
| Renderer demand-feedback architect | phase 3 design (Helio) | 1 (design, read only) |
| SceneDB residency architect | phase 2 design (SceneDB `TextureStore`, shared textures, pin rev) | 1 (design, read only) |
| Settings and asset-metadata architect | phase 4 design | 1 (design, read only) |
| Slots, LOD and findings architect | phase 5 design | 1 (design, read only) |
| Verification engineer | phase 6 | 2 |
| Architecture reviewer | reads every wave's diff against these rules before the next wave | between waves |

## Decisions from the wave 1 design reports (2026-12-01; read-only, nothing built)

**Phase 2, SceneDB.** Mip count is fixed at texture creation, so a changed range is a new texture swapped into the *same
slot* (`replace: Some(slot)` already works that way), with the shared levels copied GPU to GPU (`COPY_SRC` added) and only
new top levels uploaded. Not chosen: `min_lod` clamp on a full chain (saves bandwidth, not memory). Consequences:
- the detail bias leaves the share key (`texture_request` folds it into `revision` today); the resident range becomes a
  device-level property (`first_level`, `resident_bytes` in `Held`/`Shared`), shrinking is an explicit `trim` by the owner;
- `vacate(slot)` and `shared_textures::evict`: drop the texture, keep the slot, rows read the fallback. `unregister` is not
  safe for eviction (a slot id still held by material rows would show the next texture);
- do not restage a slot while its upload is in flight unless the target moved 2 or more levels (restaging cancels the work);
- budget counts resident bytes (old plus new during a swap), native bytes shown separately; **As built (2026-12-01):** the bias follows the *native* bytes (what the textures would take in full), not the resident bytes. Resident bytes fall below the budget when demand holds textures coarser, and a bias that followed them would rise again and grow what demand just dropped, so budget and demand would fight; native totals make the budget the floor and demand a saving below it. SceneDB still reports both (`totals()`).
- ABI version 6 to 7 and the three pins (`/bump-deps`).

**Phase 3, Helio.** GPU feedback: `texture_demand: array<atomic<u32>, capacity>` beside `scene_textures` in the materials api,
written at the one sampling choke point (`material_surface.wgsl` `sample_texture`, log2 of the footprint, `atomicMin` guarded
by a compare), read through the existing `ReadbackRing` (`engine_backend/src/gpu.rs`, same shape as `authored_lod.rs`). The
host side merges per *shared texture* across scenes (max need), grows at once one mip finer than measured, drops after a
delay; the coarse tier is the floor. Interface to residency: `(slot, generation, needed_mip)`. Not chosen: a CPU estimate
(needs the object to material to texture join, which is kind knowledge, and over-requests hidden objects). Depends on phase 2
removing bias from the request, or feedback names a slot that is about to be replaced.

**Phase 4, settings.** Groups registered by plugins from their roots (`TextureGroupRegistration`), built-in color, normal and
data from `helio_component`; presets low to ultra plus custom; a tier only picks the default preset; per-texture overrides in
`.pulsar/texture_groups.json` (declare it in `disk_budget`). Only `max_size` is in the cook key. Old projects migrate as
`custom` seeded from the old `streaming.*` keys. Anisotropy stays global (one shared sampler).

**Phase 5.** Normalise the slot variant first (drop `max_size` when it removes no level, fold `compressed` into the chosen
format): it removes slot waste and keeps phase 4 from multiplying it. Exhaustion counter in `helio_component`, a
`FindingSource` read about once a second (warn at 90%, error on any exhaustion). Devices with 11 to 16 slots need another
design, out of scope.

**Order.** 1 (running) then slot-variant normalisation, then 2 (SceneDB and `helio_component`), then 3, then 4 and 5, then 6.
Phases 2 and 3 edit `texture_assets.rs` and `texture_detail.rs`, so they start only after phase 1 has finished.

## Unverified (to be settled by wave 1)

- Whether `texture_stream_pool_mb` bounds anything (audit says no; one caller search was done).
- Whether SceneDB's `TextureStore` can add or drop mip levels of a live texture in place, or needs a new texture and a swap.
- What Helio already offers for per-view demand (virtual geometry has its own readback path, see `plans/virtual-geometry.md`).
- Where per-texture import settings can live without core knowing the kind.
- Real VRAM savings: nothing measured yet on any project.

## Issues log

(Non-blocking issues found while building are listed here and resolved in a cleanup pass after the phases.)

- (resolved 2026-12-01 by P2-4: completions run after the store lock is released) Possible lock-order inversion in SceneDB: `acquire` (`Whole`) takes the shared-texture table lock then the store write
  lock; `advance_texture_uploads` holds the store write lock and its `on_complete` takes the table lock. Latent while all of
  it runs on the frame thread; callers of `acquire(Whole)` were not audited.
- `.agents/MEMORY.md` says container `PTX1`; `cooked_texture.rs` says `PTX2`.
- `texture_slot` logs one warning per bind attempt when the table is full, with no de-duplication.
- Callers of `resident_slot_staged` were not traced, so it is unknown whether a full table reaches the user.
- Shaders that call `textureSample(scene_textures[..])` directly bypass the feedback; which kinds do was not checked.
- Not verified: Helio's bindless table picks up a texture swapped in the same slot; BC7 `copy_texture_to_texture` between
  different mip counts on D3D12 and Vulkan; `derive_cached` ranged reads; shadow and reflection paths use `sample_texture`.

- **P1-1 (resolved 2026-12-01: `scene::pump_assets` now calls `reconcile_detail` before its early return; `cargo check -p engine_backend` passes, not exercised in the editor): `reconcile_detail` was not called.** `helio_component::texture_assets::reconcile_detail(mirror)` is built and tested but needs one call per frame on the frame thread, after `world.advance_texture_uploads(..)`, from `engine_backend/src/scene/mod.rs` `pump_assets` (outside the phase-1 file list). It must sit before that function's `asset_work_pending` early return, or run beside it from `scene.world.gpu_mirror()`, because a bias change creates no asset work. Cost with nothing to do: one mutex, one hash lookup, two integer compares.
- **P1-2 (resolved 2026-12-21: `texture_detail::rebalance_after_release`, called by `reconcile_detail` each frame, sweeps SceneDB's shared-texture table and balances the bias again when the total is not the one it was balanced for; every 250 ms and only while levels are dropped, one atomic load otherwise; no SceneDB hook): the bias moved only when a texture was published** (`published` -> `rebalance`), never when scenes close or textures are released, so detail does not come back after a level unloads until something else binds. Fix: recompute from the device's shared-texture totals when a store releases textures (needs a SceneDB hook or a call from the release path).
- **P1-3: `texture_stream_pool_mb` removal leaves `settings-rebuild/README.md` (line 46) naming it**, and `NEURAL_TEXTURE_COMPRESSION_PLAN.md` (lines 249, 797) discussing it; neither is in phase 1's file list.
- **P1-4: SceneDB's tier engine has no engine consumer.** `configure_tiers` is still called (RAM staging ceiling 512 MiB, VRAM ceiling open) so its verbs are not `NotConfigured`; whether to delete the call, or the tier engine, is a SceneDB decision. Checked for #2316: nothing outside SceneDB calls a tier verb (`touch_tier`, `release_tier`, `tier_peek`, `tier_read`), no pool is registered for participation and no write stages a copy, so the call has no effect but to configure an idle engine. Nothing should consume it: texture residency is the `TextureStore`. Recommended: remove the engine's `configure_tiers` call, and the tier engine in SceneDB with its tests.
- **P1-5: slot stability relies on the texture store's LIFO free list.** `shared_textures::acquire` on the shared (other scene already uploaded this revision) path unregisters the old slot and registers a new one; it gets the same slot back because the free list is LIFO, not by contract. `reconcile_detail` reports `moved` and warns if it ever differs; a SceneDB `replace_shared(slot, texture)` would make it a guarantee (phase 2's interface). (RESOLVED 2026-12-01: SceneDB `replace` keeps a variant's slot by contract; `note_bound` logs an error and bumps the slot generation if it ever differs.)
- **P1-6: the registry is per copy of `helio_component`.** Textures bound from a plugin library's own copy (DLL plugin mode) register in that copy and are reconciled only by a call into it; the process-wide `BIAS` already has the same per-copy shape. Linked/embedded default plugins are unaffected.
- **P1-7: a texture too small to lose a level still re-uploads on a bias change** (`without_top_mips` clamps); a `CookedTexture::levels_dropped(drop)` query would let `reconcile_detail` skip it. (RESOLVED 2026-12-01: `levels_dropped_for` makes every request a real level, and `reconcile_detail` reads what a slot holds before changing it.)
- **P1-8: debug test builds of `helio_component` do not link** (wgpui_dylib LNK1189, see memory `debug-editor-lnk1189`); phase 1's GPU tests were run in release with the selection of `release-tests-need-impl-dlls`.

- **P2-1 (SceneDB, built 2026-12-01; ABI 6 to 7): resident range is a device-level property.** `TextureRequest` gained `first_level` and `total_levels` (`revision` is content only); `Held`/`Shared` record `first_level` and `resident_bytes`; `trim`, `evict`, `residency`, `totals`, `advance` and `TextureStore::{replace, vacate, make_mips, take_completed, staged_written, bytes_of}` are new; `register_mips_staged` takes a `base`. Callers in `helio_component/src/texture_assets.rs` were NOT changed (another engineer owns the file) and no longer compile: `texture_request` must set `first_level` (bias plus `levels_to_drop`), `total_levels` (`cooked.mip_count()`) and drop the bias from `revision`; the `published` closure takes `(native_total, resident_total)`. (RESOLVED 2026-12-01: `helio_component` adapted to the new API; see P3a-1 to P3a-8.)
- **P2-2: the owner still makes texels for the whole requested range on a grow** (the levels already resident are copied on the GPU and not read, but `produce` has no way to be told which). A range-aware `produce` would save the cook work.
- **P2-3: `trim` is device-wide and refuses (`Busy`) while any store has an upload in flight for the variant; `evict` is per store.** Stores showing a stale clone of a replaced texture are not counted in `totals().resident_bytes`.
- **P2-4: `TextureStore::advance_uploads` no longer runs `on_complete`**; direct callers must `take_completed()` and run each with no lock held (`World::advance_texture_uploads` and `shared_textures::advance` do). This resolves the lock-order inversion of the first Issues entry.
- **P2-5: a Whole upload on a full table is refused before the texels are copied, but the owner's `produce` has already run.**

- **P3-1 (resolved 2026-12-01): the resident first level of a slot** now comes from `helio_component::texture_demand::slot_states`, taken when the buffer is reset (not when it is copied), so the words and the state they were written under agree. The slot generation does not move when the residency trims or grows a texture in the same slot; the first level in the snapshot is what protects those.
- **P3-2 (resolved 2026-12-01): the slot states are read in one batch (`slot_states`) a frame.**
- **P3-3 (resolved 2026-12-01): every kind notes its reads** (the shared `texture_demand.wgsl` snippet): the materials' `sample_texture`, a graph's reads (`material_graph_sample*`, routed from the compiler's WGSL), voxel, sprites, decals, ui_editor, cables, and virtual-geometry alpha (`vga_demand_*`). Kinds that read a fixed level 0 (decals, cables, sprites) note level 0, which keeps their textures at full detail: that is what they read.
- **P3-4: anisotropic filtering is not modelled.** The shader records log2 of the larger footprint axis (the isotropic level); a sampler with anisotropy reads up to log2(ratio) levels finer, which the host's one-level-finer rule only partly covers. **Built behind a setting (#2315):** `texture_sampling.anisotropic_demand` (off by default). On, the demand footprint of a whole texture is `max(minor, longest / L)` texels, `minor` the minor semi-axis of the ellipse the two derivatives span and `L` the anisotropy of the sampler the read uses, so up to log2(L) levels finer (3 at 8x), never coarser; one formula in WGSL and `helio_mats::sampling::demand_rho`. Tiled textures already condition their footprint and are unchanged. The added video memory is not measured.
- **P3-5 (resolved 2026-12-01: the shadow depth program records nothing, see "Texture feedback pass"): the shadow depth-material pass writes the same buffer** (cut-out alpha reads through `sample_texture`): a shadow cascade's UV footprint can ask for finer mips than the camera needs for a cut-out texture.
- **P3-6 (resolved 2026-12-01: no shading pass binds the demand buffer; the feedback passes bind it in a lean group, `transparent_limits` creates the accumulation and feedback layouts at the default limits): baseline-WebGPU (expanded table) lowering was validated by naga only**, and adds a read-write storage buffer to every stage that samples materials, against the browser's per-stage storage-buffer limit.

- **P3a-1 (phase 1/2 as built, 2026-12-01): bias still follows native totals, published only on texture publish.** Demand lowers resident bytes below the budget's floor but cannot relax the bias, and nothing recomputed the bias when scenes released textures (P1-2, resolved 2026-12-21).
- **P3a-2: a grow makes texels for the whole requested range** (P2-2 stands); the levels already resident are copied on the GPU and also cooked/decoded again when the cooked form was evicted.
- **P3a-3: the registry and the demand timers are per copy of `helio_component`** (P1-6 stands).
- **P3a-4: SceneDB `trim` returns `Unchanged` (not `Busy`) while a grow for the variant is in flight and the device texture is still the coarser one.** `reconcile_detail` therefore checks `residency().pending_first_level` itself before any change; SceneDB could return `Busy` there. (RESOLVED 2026-12-01 in SceneDB: `trim` now answers `Busy` while a grow is in flight; `reconcile_detail` still checks `pending_first_level` itself before any change.)
- **P3a-5: the slot variant keeps the levels a component's `max_size` removes** (so two components with different limits that remove different levels hold two textures); sharing one texture at the finest anyone asked would save memory but break a component's own cap. Phase 4's groups decide.
- **P3a-6: every unbound-demand texture is left at the budget's level**: until a measurement names a texture it is never trimmed, so a project without the feedback running holds what it held before.
- **P3a-7: the test helper that writes staged uploads must run `take_completed()`** (P2-4); a test that calls `TextureStore::advance_uploads` directly never publishes the texture and the bias never moves.

- **P3a-8 (2026-12-01): demand is merged per device texture, and a slot is read before it is changed.** One demand record per `(device, asset, variant)` covers the entry of every store showing it; the held level is the finest any scene needs, so a preview cannot coarsen the editor's texture. `reconcile_detail` reads what the slot holds from SceneDB (`residency`) before a trim or a grow; the registry's level only says where to look. A `trim` that answers `Unchanged`, `NotResident` or `NotBlockAligned` leaves the level at what the slot holds.
- **P3a-9: demand timers run on a feedback clock** (per device, `texture_demand::submit` or `delivered`, at most 500 ms per delivery), so a stream that stopped (hidden viewport, stalled readback) freezes demand instead of coarsening everything. A consumer that skips `submit` when nothing was measured should call `delivered`. A very low delivery rate (under 2 per second) stretches the 4 s delay.
- **P3a-10: idle gating is per store.** A store nobody pumps keeps its own work and costs the others nothing; a call on an idle store is a read lock on a small table of flags and a few atomic loads.
- **P3a-11: GPU tests fail instead of skipping with `PULSAR_REQUIRE_GPU=1`**; with `--nocapture` each prints `gpu-test: ran N, skipped M`.

- **P2 review fixes (SceneDB, 2026-12-01; ABI 7 to 8).** Resolved: (1) `publish_shared` no longer overwrites a finer record of the same revision: the record stays and the owner's slot is switched to it, the coarser texture is dropped; (2) nothing is published unless the owner's slot still waits for that very upload (ticket checked), so a release racing a taken completion leaves no uncounted record; `CompletedUpload` now warns loudly on drop unrun (P3-7), and a store's own cancel paths and drop discard silently; (3, 5) `trim` answers `Busy` first, whenever any store has an upload pending for the (asset, variant) (also with nothing on the device yet, and instead of `Unchanged`); (4) `trim` clamps a block-compressed texture to the nearest finer block-whole level (`Trimmed { first_level, .. }`) or answers `NotBlockAligned`. New tests: late coarser publish, release vs completion (30 rounds, two threads), busy/trim/grow with two stores, BC7 trim, releases mid-swap, a seeded 400-step invariant sequence. `Busy` is conservative across devices: a pending upload on another device for the same (asset, variant) also blocks. P2-4 is resolved by the drop warning plus `World`/`advance` draining.
- **P3-7 (resolved 2026-12-01 by the feedback pass, below): the demand note costs early depth rejection** (a shader with a storage write runs for every fragment that passes rasterisation, whatever the depth test). Measured on an RTX 4090 (Vulkan), 12 layers of 1920x1080 over a depth prepass with an EQUAL test, four material textures a pixel, GPU ms, median of 12 frames, mean of 6 alternating rounds: no note 0.018; note 1.434; note with `@early_depth_test(force)` 0.125 (Vulkan and GL only: naga has no HLSL or MSL form, and wgpu needs the feature `SHADER_EARLY_DEPTH_TEST`). Options: (a) accept; (b) force early tests where the device has them; (c) a feedback pass that keeps early depth (a per-pixel feedback target, or a demand-only re-draw, read by a compute pass that issues the atomics for visible pixels only); (d) a pipeline-overridable constant that compiles the note out, used on one frame in N.
- **P3-8 (measured on the old in-shader note; kept for the numbers): the atomics' own cost** (same scene, early depth lost): guard on (shipped) 1.434, no guard 43.459 (a hot word per slot; the guarded load is required), the note without issuing any atomic 0.439, size and level count as constants instead of queries 1.426 (no change: the two texture queries are not a cost), a slot's word spread over 16 words 1.203. With early depth forced: 0.125 and, spread over 16 words, 0.105. The guarded load is still a wait on one word for a whole screen: the compute stages take turns since 2026-12-22 (`texture_demand_take_turn`; numbers in `CLADE_PERF_PLAN.md`).
- **P3-9 (resolved 2026-12-01: shading passes drop it, the transparent gate `texture_demand_fits` is deleted): the demand binding adds one storage buffer to every stage that samples materials.** The G-buffer fragment stage declares 13 read-only storage buffers already (WebGPU's default per stage is 8), forward 10, transparent 11, the ray hit surfaces 14 and the virtual-geometry shade 14: those drawers already need the adapter's limits (`required_wgpu_limits` takes them whole), and need one more now. Not checked in a browser.

- **P6-1: the per-texture demanded level and its age are not in the Textures view yet (needs a hook in `texture_assets.rs`).** `helio_component::texture_report` reads SceneDB's shared-texture table (levels, bytes, format, size, slots, uploads in flight) and decodes the use, format and size drop from the variant, but the demand (`Demand::{target, last_seen}` on the feedback clock) and the registry live in private items of `texture_assets.rs`, which a sibling module cannot read and which the phase 6 task did not own. `snapshot_with(&|asset, variant| -> Option<Demanded>)` takes the lookup; `snapshot()` passes none, so "Demanded" and "Age" read "none" and the Over-resident filter lists nothing (the view says so). The hook: in `texture_assets.rs`, `pub(crate) fn demanded(asset: AssetId, variant: u64) -> Option<crate::texture_report::Demanded>` that locks `bound_registry()` once per call (or better, `pub(crate) fn demands() -> HashMap<(AssetId, u64), Demanded>` taken once, because `snapshot_with` calls the lookup per row with no SceneDB lock held) and returns, over the device keys with that asset and variant, the finest `demand.target` and `clock.ms - demand.last_seen`; then `texture_report::snapshot()` passes it.
- **P6-2: the variant is decoded in `texture_report::decode_variant`, a second copy of `texture_assets::texture_request`'s packing** (use in bits 0-1, format bit 2, size drop from bit 3). A GPU test binds one texture per use and checks the row's use, format and sRGB-ness, so a change to the packing fails it; the real fix is `texture_assets` exposing the decode.
- **P6-3: a native size of a texture that does not start at level 0 is the resident size shifted up by the first level**, exact for power-of-two images and a texel or so off otherwise. `texture_report` has no source of the true size without the registry (`BoundEntry::{width,height}`; P6-1's hook could return it).
- **P6-4: "slots in use / capacity" sums the stores that hold a shared texture and could be read with `try_read`**; a store the frame thread is writing is left out and counted in `stores_skipped` (the export says "busy and not counted"). A scene that holds no texture is not counted at all.
- **P6-5: the Textures view takes an editor task a second while it is visible** (`Texture residency snapshot`, category `memory`, short), so the Tasks window lists one finished task a second while the view is open; nothing runs while it is closed or hidden. If the history is too noisy the answer is one long-lived service (`spawn_service`) that sleeps while no view is visible, not a raw thread.
- **P6-6: the Owners view was not used.** Its tables are byte columns only, are built row by row without virtualisation, and a registration needs a plugin origin; 10 000 textures, with levels, formats and ages, are none of those. `MemoryOwnerRegistration` is still the place for a plugin's own texture-like memory.

- **P5a-1: giving a texture's memory back (`evict`) frees video memory, not its slot id.** SceneDB keeps the id so material rows holding it never show another texture. Table exhaustion is therefore relieved only when the asset is released (`release`). The rule is now per variant (`evict_variant`) and under video memory pressure: a variant some view named and none has for 15 demand delays of feedback time (about a minute) gives its memory back when the textures take at least 75 percent of `streaming.texture_vram_budget_mb` in full (no budget, no eviction). It relieves video memory only. A view naming the texture again rebinds it into the same slot at the level it had (tested; a slot that shows the fallback is reported `resident: false` in `SlotState`, and `decode_demand` then asks for the floor instead of reading a 1 by 1 footprint).
- **P5a-2: "in use" counts held slots (vacated included); capacity is the device formula (`texture_table_capacity` less the reserved slot) until a refused attempt reports it exactly.** SceneDB has no accessor for a store's maximum. A texture no view ever named is never evicted (the feedback may not be running).
- **P5a-3: `resident_slot` and `resident_slot_staged` still return the error string**, so a caller that logs it per attempt (plugins; not checked, not edited) still does; `texture_slot` no longer logs a full table per attempt.
- **P4-1: the platform tier is judged from device limits only** (bindless table, largest 2D texture), noted when a scene first binds a texture on a device (`texture_groups::note_device`); textures loaded before that use Medium under `auto`. A real VRAM figure needs `engine_backend` to call it from the adapter.
- **P4-2: the per-texture file is read by loader threads (never the UI thread), at most once a second, by size and modified time, and again as soon as the project watcher reports it changed** (#2316); a change applies to textures loaded afterwards and to floor, bias and sampler of bound ones, and a changed size reloads them. An invalid or oversized file keeps the last good values and is listed in the Problems panel. The Memory Explorer's Textures view edits one texture's entry (click its row). Rules are still written by hand.
- **P4-3: the Project Settings window shows a disabled group key as text with the value stored for Custom, not the active preset's numbers** (it cannot show a derived value); the preset's description lists every preset's numbers. `-1` shows as `-1`.
- **P4-4: only `max_size` is in the full texture's cook key, but the coarse first version is its own small cook of `coarse_size` texels**, so changing `coarse_size` makes that small cook again (cheap) and recooks no full texture.
- **P4-5: a changed `max_size` applies when a texture next loads (as `streaming.max_texture_size` did)**; floor and bias apply live.
- **P4-6: the group list is read when settings load**; a plugin enabled later, or a DLL plugin's group, has no keys until the next load. No plugin registers a group yet (sprites, decals and materials use the built-in ones); `needed_texture_in_group` is the way to claim one.
- **P4-7: two groups claiming one texture take the finer of each value (larger size, larger floor and first version, smaller bias); the first matching rule wins.**
- **P4-8: `tests/cook_cache.rs` builds the key `cap=..;format=bc7` without `;use=color`**, so its pre-poisoned entry is not the real key (pre-existing).
- **P6-1 (resolved):** `texture_assets::demands()` and `texture_report::snapshot()` now pass the real demand lookup (test added).

- **B-1 (phase B, SceneDB, 2026-12-02; ABI 9 to 10): a physical slot is held from the moment an upload is staged**, not taken at completion (the design said completion). A finished upload then can never find the table full, so nothing is dropped silently; the cost is that an in-flight upload holds one physical slot early. `PhysicalSlotsExhausted` surfaces from `register_mips_staged` and from `shared_textures::begin` (before `produce`), which closes P2-5 for the physical table.
- **B-2: `slot_count()` is kept as the old name of `id_count()`** and `slots_in_use()` / `slot_capacity()` are new accessors (physical slots held and usable), so `helio_component`'s `texture_report`/`texture_slots` compile. A consumer that loops `0..slot_count()` calling `texture(slot)` finds only handles of generation 0 and sizes its table by ids: the materials table update (`materials/feature/src/lib.rs`) and `texture_demand_feedback.rs` must move to `changes_since` / `texture_at` / `id_count` in phase C; until then a released and reused id is not shown by that loop.
- **B-3: physical slot 0 is always reserved**, so `TextureStore::new(n)` binds `n - 1` textures and `with_reserved_slots(n, r)` binds `n - max(r, 1)`. `helio_component/tests/cooked_texture_gpu.rs` (`TextureStore::new(1)`) and the tests that sized a store by a texture count need one more slot.
- **B-4: the journal holds 65 536 ops** (`JOURNAL_CAPACITY`); a renderer that skips more than that, or a new one, resyncs from `entries()` and `texture_at(0..physical_extent())`. Not measured with several renderers at editor scale.
- **B-5: the 8 bit generation wraps after 256 reuses of one id** (N6 stands); `generations_wrap_after_256_reuses_of_one_id` pins it.
- **B-6: the id quarantine is counted in `advance_uploads` calls** (default 8). The owner must raise it above its readback ring (`set_id_quarantine`) when the ring depth setting is raised; nothing does that yet (phase C).
- **B-7: the shared `target` DLLs (`scenedb_api.dll` and friends have hash-less names) are rewritten by any engineer's build of another selection**, which turned a full test run into `STATUS_ENTRYPOINT_NOT_FOUND` mid-run. Phase B's runs were taken from a copy of the DLLs and test executables made right after a build.

- **V-1 (built 2026-12-02, voxel terrain routed; resolves the voxel part of F2 and P3-3's voxel line that was lost):** the terrain notes the mip it reads of each scene texture like every other kind. `helio.pass.voxel_feedback` ("Feedback: Voxel Textures", `Slot::Feedback` 30, owned by the voxel plugin) builds `VoxelFeedbackPass` in the primary view. It owns nothing: it reads the primary graph's `ChunkWorld` from the frame (`VOXEL_WORLD_RESOURCE`, the mechanism the capture views use) and the materials' table's demand buffer, and calls `ChunkWorld::record_scene_demand`, one compute dispatch a volume over its pixel rectangle. The kernel is `scene_demand` in `chunk_draw.wgsl`: one thread a 4x4 block of pixels (the pixel `sky_pixel` picks that frame, 16 frames visit all), reads that pixel's hit (cell, face, material, distance, and the shading normal, zero where a mesh is in front) and calls `voxel_scene_demand` (`scene_materials.wgsl`), which notes each texture of the face at the level `voxel_scene_surface` reads it at (unclamped). The face and its texture coordinate come from one function, `voxel_scene_face`, shared by the shading and the demand, so they cannot disagree (the shading's maths is unchanged). `texture_demand` is group 3 binding 1 of the scene module, a layout of its own beside the shore uniform; naga's per-entry usage is a test (only `scene_demand` reaches it). Cost scales with the pixels the terrain covers: no chunk is visited. Files: `plugins/vendor/voxel/feature/{shaders/chunk_draw.wgsl,shaders/scene_materials.wgsl,src/chunks/{scene,volumes,mod,pass}.rs,src/feature.rs,src/engine.rs}`, tests `tests/scene_demand.rs` and `scene_demand_notes_the_terrain_textures_at_the_level_the_nearest_pixel_reads_them` in `tests/chunks.rs` (GPU, binding arrays; 1024-texel slot noted at level 5 where the hits' finest is 5; the unused slot and the fallback slot stay unseen).
- **V-2: what the terrain does not note.** The ray streams' `Full` surfaces (GI's probes, reflections: `voxel_surface` at a ray's footprint) and the capture views (`VoxelCapturePass`: planar reflections) read the same textures and are not noted, so a texture only they read is not promoted. Noting them from a ray would promote what is only reflected or bounced, which the other kinds do not do either (the feedback measures the camera's frame); decide with the ray-hit readers (`helio-pass-mesh-rays`, which records directly).
- **V-3: the shading and the demand entry share one module** (the scene materials' publish module), where the other kinds write one program and strip the recording from the shading role (`helio_mats::without_texture_demand`). Here the shading entries (`publish`, the ray surfaces) never reference the buffer, which the test above proves by naga's usage, and a second module would double the draw bundle's compile (the load-in's bound). Listed under the trade-offs.
- **V-4: numbers (this machine, release, the default backend, 2026-12-02; the GPU timings are one process each).** GPU cost of one `record_scene_demand`: 8.5 to 11.8 us over an empty compute pass at 320x180, 480x270 and 640x360 (`scene_demand_cost`, ignored, 64 records in one submission; the three sizes are within noise, as the work is a sixteenth of the pixels). Pipelines of a world with the scene materials (`tests/scene_pipelines.rs`, ignored, `ChunkWorld::of_planet` waiting for every pipeline): with this change first 5.70 s, median of five 5.36 s; without it, three runs: first 5.19, 5.16, 6.04 s, medians 5.49, 5.64, 5.65 s: no measurable change (the spread of the baseline is the size of the difference). The editor's load-in against `engine.log` was not measured (no editor session): the added entry is one more kernel of the draw module and no bundle or task. Render regression (`just render-regress run voxel`, no GPU lock script exists in the tree, other sessions were running): `voxel_craft_pose12`, `voxel_flight_earth`, `voxel_flight_moon` pass; `voxel_craft_pose0` fails only `temporal.speckle_px` (5.0, 4.07, 6.29 in three runs against 1.643 +-1; 3.57 in one run without this change; its lit values pass in every run) and `voxel_editor_planet` fails lit and indirect (lit.mad 0.00260, 0.00260, 0.00262 with this change and 0.00261 without it, against 0.00029; lit.lum_ratio 0.99588 to 0.99621 and 0.99612 without): both fail identically at the baseline voxel plugin, so the drift against the stored references is the tree's (submodules off their pins: scenedb, psgc, default_pipelines, others), not this change's. No reference was refreshed.
- **V-5: tests found failing and what they were.** Fixed (code or test): `sprites/tests/graph_node.rs` counted `RenderGraph::pass_count`, which counts the frame's members only, and a sprite pass is a member only while the scene holds a sprite (`is_member`), so the compiled graph of an empty scene had none; it now lists `build_order_declarations` (members and dormant) and asserts the batchers are dormant while no sprite row is live. `sprites/feature/cull/tests/sprite_instance_shaders.rs` resolved `sprite_scene.wgsl` without the demand snippet (dev-dependency `helio-mats`). `helio-pass-decal` `pipelines_compile_on_every_available_backend` (GL): the collect pass reads six sampled inputs where `helio_core::TEXTURE_TABLE_RESERVE` leaves five, so on a stage of 16 sampled textures its layout was 17 and the pass could not be made at all; it now takes the table's first `limit - 6` slots there (a test pins it; see the trade-offs). `voxel/tests/voxel_kept_chunks.rs` ran a renderer with no project open, so no pipeline was assigned (status `None`), and waited a fixed 4000 frames for a world built on its own thread; it now opens a project, assigns the default pipeline and waits by time. Not caused by this change (each reproduced with the voxel plugin's changes stashed): `edited_chunks_come_back_by_copy` (86 restored, 23 generated against its 4:1 bound; fails either assertion across runs), `moon_pole_rays_end_on_chunks` (1 of 360000 hits, passes on rerun), `a_plane_traces_stream_rays` and `plane_views_match_canonical_cpu_ray_casts` (residency did not settle in 4000 frames: they fail alike with and without this change at this time and passed in an earlier run; frame counts, not time, bound them). SceneDB's own `scenedb_api --test world_state` (`process_wide_state_goes_through_the_runtime`, `unlisted_state_is_reported`) and the release-only `classify_with_undrained_transitions_panics_in_debug` fail in code another engineer is changing. `plugins/installed/tests` (`default_pipelines.rs` lists the nodes the deferred file holds; `voxel_feedback` is not in its list, which only checks presence) were not run: the installed set does not link (dylib name collisions).

- **E0-1: the tile measurement harness** is `plugins/installed/tests/tile_residency_probe.rs` (how to run it and what it models: `TEXTURE_STREAMING_NEXT_PLAN.md` 6.6). It reads the scene through the engine's own loaders and writes nothing to disk except `TILE_CSV` if asked (a scratch path the caller chooses; not under `.pulsar`, so no `disk_budget` entry). Gate result: MET (48 to 81 percent fewer bytes at the p95 frame for textures of 2048 and up; 54 to 65 percent for the strict reading). One project had textures.
- **E0-2: the live whole-level baseline holds more than the model of it, and nobody has said why.** The real renderer on the same level (`texture_feedback_end_to_end`, 170 s) settles at 1.33 GB resident of 7.77 GB native RGBA8 (about 0.33 GB in BC7 terms), the model's p95 is 0.09 to 0.15 GB. Candidates, none checked: `bias=1` from the RGBA8 total against the 3 GB budget, the 86 of 565 textures no view named staying at the budget's level, the one-level margin on top of the hold, the feedback pass's lower resolution. Matters because the tile saving is quoted against the model: against the live policy it would be larger, and some of the difference may be a cheap fix in the whole-level policy that needs no tiles.
- **E0-3: that same test's device cooks RGBA8, not BC7** (resident 8.3 GB peak against 2.07 GB BC7 for the same textures; `.agents/MEMORY.md` says every engine device asks for BC). `texture_feedback_end_to_end.rs` builds its device with `helio::required_wgpu_features(adapter.features())`; whether that includes `TEXTURE_COMPRESSION_BC` on this adapter, or the cook path in a test process chooses RGBA8 for another reason, was not checked.
- **E0-4: `texture_feedback_end_to_end` fails at 40 s** (`trimmed > 0` asserts before the 565 textures have streamed in: at 40 s native was 1350 MiB of 7.7 GB); it passes at 170 s. Its header says 40 s is the default (`FEEDBACK_SECONDS`).
- **E0-5: the harness uses `glam`'s `Mat4::look_to_rh` and `perspective_infinite_reverse_rh`, which this glam marks deprecated** (the message points at `glam::camera::rh`); allowed on those two statements with a reason. Move them with the next glam bump.
- **E0-6 (not mine, passed on its own): a build broke mid-run on `sprite_editor`** (`plugins/vendor/sprite_editor/editor`, `render_side`, `tool_column`, `canvas_panel` missing: another engineer's uncommitted work, then fixed); retried once as agreed and it built.
- **E0-7: not verified in E0:** an oblique textured plane through the aniso path against a hand calculation (the self test is a fronto-parallel quad), a second scene with 4K or 8K textures, alpha-tested geometry, the shadow and reflection views, authored LOD, a recorded play session instead of a scripted path, `just arch`, `just render-regress` (nothing rendering changed), `cargo test -p one_owner` (the harness holds a WGSL constant of its own and copies nothing; not run).
- **R-1: the live residency gap, attributed (2026-12-02; `plugins/installed/tests/texture_residency_attribution.rs`, RTX 4090, release, the Bistro `coin_town.level`, 960 x 960, a static camera at the level's editor pose, a BC7 device (`RES_BC=1`, the editor's device) so the numbers are BC7 bytes and bias 0, 2064 MiB native).** E0-2's "about 0.33 GB" was wrong in kind: the RGBA8 run had bias 1 (7.77 GB against the 3 GB budget), which drops a level from every texture; on a BC7 device (bias 0) the same level settles at **1.1 to 1.4 GB** (1190 MiB in the reference run, five runs 1098 to 1380), against the model's 31 MB for the same pose, size and the engine's fov 45 (`TILE_FOV_DEG=45 TILE_HOLD_S=0`, new `TILE_DUMP`), a 40-fold gap. Breakdown of the 1190 MiB (the attribution adds up to the report's resident bytes to 0.1 MiB): floor tail (levels of 128 and under) 8 MiB; **textures no view ever named, held at their load size 372 MiB (84 textures; 31 percent)**; demanded textures: levels the measurement needs 197 MiB, **the margin level 604 MiB (51 percent: one level finer than needed costs three times what is needed)**; held finer than demanded 0 (no stale, no stuck trim: the hold, the busy rule and per-device records behave). What the camera needs: with GI off (`gi.enabled=false`) the named bytes are 4 MiB needed + 15 margin + 8 tail = **28 MiB, the model's 31**; the same with the Forward pipeline. So **the raster feedback is right and the policy knobs are not what holds the bytes; the Global Illumination's ray-hit shading notes (`mesh_hit_surface.wgsl`, the ray cone of the GI cache and probe rays) name 346 textures the camera does not see (per-texture comparison with the probe's frame: 118 big textures seen by both, 346 named by the live run only), mostly at level 0 or 1 (295 of 387 big textures sit at demand level 0), adding about 780 MiB.** With GI on, every texture gets named, so the 1.7 GB that the GI-off run holds for never-named textures (500 textures untouched at full size) is replaced by this. Not the cause (checked): resolution divisor (`texture_feedback.resolution_divisor=1` gives the same: 1288 MiB), floor size (128 level is 2 MiB of the tail's 8), shrink delay (15 s: 1380 MiB, within the run-to-run range), prediction (off), unseen eviction (needs pressure, 75 percent of the budget; not reached), margin 0 (1098 MiB, but the same run-to-run range). Run to run the named and unnamed counts move (481/84, 356/209, 467/98, 404/161) because GI's rays are stochastic.
- **R-2: steady-state churn with a static camera.** From 40 s on, the residency changes about 4.5 textures grow and 5 trim a second (1 s samples, a lower bound: 272 grows and 307 trims in 61 s; with margin 0 401/465; with a 15 s delay 142/156), and uploads are in flight in 140 of 143 seconds after the load: resident bytes wander 1120 to 1240 MiB (plus/minus 5 percent), so "settled within 5 percent" is reached late and `asset_work_pending` never stays false. The cause is the same GI demand: a ray cell that names a texture at a fine level now and again, each time the texture grows (a re-upload of up to 5.3 MiB) and 4 s later trims. With GI off, the Forward pipeline, the demand off or the feedback off: **0 changes**. The trim/grow logic does what it documents (the hold is the only hysteresis); it is a property of an intermittent demand source, not a defect in `texture_assets.rs`, so no code was changed. Options and costs are in the trade-offs below.
- **R-3: settle time.** What is measured, on this tree (warm derived cache, release): the editor-style load (prepare 0.2 s, apply 0.7 s, renderer and first frame 0.5 to 8 s); native bytes all uploaded at **11 to 12 s** in three of the five BC runs with the demand on (22 to 23 s in the other two, the machine shared; 7 to 9 s with the Forward pipeline or GI off); the residency then trims in about 1 s (2070 MiB peak to about 1265 MiB at +1 s, the trim waits for the uploads to be whole). With the demand off (`streaming.texture_demand_enabled=false`) or the feedback off: native complete at 10 to 11 s and nothing is trimmed (2064 MiB). So **the demand machinery does not lengthen the load: both finish at 11 s; it adds the 2 GB peak that is trimmed (a peak of 2070 MiB against a final of 1.1 to 1.4 GB), and the churn of R-2**. The time to reach resident within 5 percent of the final value is 26 to 78 s with GI on, 6 to 13 s without it. The RGBA8 feedback test's 35 s load is its 7.8 GB upload at the 4 MiB-a-frame upload budget; BC7 is a quarter of it. **A faithful pre-streaming baseline was not built**: 14 submodule pins differ between `4b8178bd4^` (`b294ae6d6`) and this tree (SceneDB, Helio, wgpui, psgc, materials, meshes, voxel, cables, decals, default_pipelines, rust, sprites, terminal, ui_editor), SceneDB's ABI changed between them (phase B), so a worktree of the parent needs a second checkout of each and a cold 18 minute build per slot; the demand-off and feedback-off runs above are the nearest same-tree stand-in (they still carry the virtual ids, staged uploads and journal).
- **R-4: does the new machinery show in a profile.** `RES_PROFILE=1` (the engine's profile scopes summed by name, 40 s load window, then 60 s steady, one run, GI on): `Texture::reconcile_detail` 75 ms in the 40 s load (1140 calls, max 2.6 ms) and 159 ms in the 60 s steady (max 1.8 ms; 0.003 ms of a 3.7 ms frame); `Texture::resident_slot` 73 and 108 ms; `SharedTextures::trim` 34 and 47 ms; `Material::bind_graph` 53 ms; the feedback passes' CPU encode (`GBufferFeedback`, `GBufferPortalOccurrencesFeedback`, `TransparentFeedbackPass`, `CableFeedbackPass`) about 1.1 s in the load window and 1.8 s in the steady one, 0.1 ms of a frame; `scene::pump_assets` 972 ms of the load window (447 ms of it `advance_texture_uploads`, the 4 MiB-a-frame budget), `Texture::cook_from_source` 5.7 s of loader thread time in 1287 calls (this run found the derived cache cold for part of the level). Entry fetch, journal sync, demand scan and the reconcile do not show: each is under 0.5 percent of a frame; what the load costs is cook, read and upload, in that order. The entry fetch and the ring's decode have no scope of their own (the device-side cost was measured in V-4 and C-13).
- **R-5: not run or not found.** No pre-streaming build (R-3); one scene, one camera pose, a static camera (a moving camera adds the hold's effect, which R-2 shows already churns); the three runs with a policy change are single runs inside a run-to-run range of about 280 MiB, so none of their differences is a measured effect (alternate and average before deciding); the exact ray source of each GI note was not instrumented (the finding is by switching GI off and by the per-texture comparison with the probe, not by reading the notes); `just arch`, `render-regress` (nothing rendering changed) and `one_owner` not run. `tile_residency_probe.rs` got one addition (`TILE_DUMP`, the first frame's needed level per texture).

## Trade-offs needing confirmation

- **E0-T1: what "tiled residency is the only path on devices without binding arrays" means for the minimal version.** The measured limit on those devices is the number of textures a draw can bind (11 physical slots), not bytes. (a) the minimal tiled path of `NEXT_PLAN` 6.6 (one page atlas, one page table, V1 and V2): solves binding count and bytes, costs the whole V1/V2 work, one extra page-table read a sample and a missing-page blur; (b) size-class array packing (textures of equal size share a `texture_2d_array` per class, the entry names `(class binding, layer)`): solves only the binding count, no page table, no tile feedback, a few days of work, the bytes stay as today; (c) (a) for devices where bytes bind and (b) where only the binding count does. Not decided here; (a) is what the user stated, and it is the only one these numbers speak to.
- **E0-T2: which tile set the gate is judged on.** The tile path can hold A (the finest trilinear level and the next one), B (A plus the margin level, the same margin the whole-level path has) or D (what an 8x anisotropic read touches). All three pass the gate (48 to 81 percent); the plan says "tiling would hold at least 25 percent fewer texture bytes than today's resident bytes", which does not say which. Recommended: judge D, because it is what the sampler reads, and size the border for it (N4). Confirm.
- **E0-T3: the baseline is a model of the whole-level policy, not the live engine** (E0-2). Whether the gate is to be re-run against the live resident bytes once E0-2 is understood.
- **E1-1: the tiled read costs +30 points on every read of a program that has it, taken or not.** Compiled into every drawer's read (four inlined reads in the bench) it measured +40 percent over open-coded on the 12 layer synthetic pass (the pre-E1 read: +9.6); with the tiled bodies stubbed and the branches kept +12.5, so about 27 points are the size of the tiled code (registers). The tiled path is therefore built into a program only where `pulsar_settings::project::residency::tiled_read_needed` says so (expanded device, or a group tiled in the settings): the default program is the pre-E1 one plus a constant-folded hook (+1.2 points, 0.0019 ms, in the same session). A project that opts in, and every device without binding arrays, pays the 30 points on the synthetic pass; a real shading pass is not that pass, **not measured in the engine**. Options to reduce it (not tried): fewer inlined copies (one tiled call per material instead of per texture), a leaner walk (one level per read, no second page), keeping the page table words in registers across the two levels.
- **E1-2: the hardware's fractional-level read is not the linear blend of its two levels.** Tiled reads equal the exact blend to 0.00000 and differ from the driver's by up to 0.24 on a texture whose levels differ by 0.6 (NVIDIA, 8x anisotropic sampler). That is the driver sharpening the blend, not a tiled artefact; any other GPU may differ. The tests assert both numbers.
- **E1-3: a tiled texture is not in the whole-level registry, so the Memory Explorer, `texture_report`, the unseen-eviction and the VRAM budget do not know it.** The pool's video bytes (`TilePool::video_bytes`) are not in `shared_textures::totals`, so a project that tiles its large textures does not see the whole-level budget relax. E2 or a follow-up wires the report and the budget.
- **E1-4: tile reads happen on the caller's thread** (`TileDevice::advance`, from `reconcile_detail`, bounded by the upload time budget, at least one tile a call). A tile read is the block rows of a ranged file read (34 reads of 0.5 to 4 KB); a slow disk shows as frame time. The loader-thread prefetch (`Residency`'s `Prefetch`) is the fix and is E2's.
- **E1-5: a store with more than 4095 physical slots in use when its first tiled texture binds cannot take the page-table texture** (12 bits of the entry's word 1): the texture falls back to whole (bindless device, one warning) or fails (device without binding arrays, which has at most 256). The page-table block base is 20 bits of 4-word units: 4 M words in all.
- **E1-6: a revision of a tiled texture with another size (a re-import) gets a new handle.** The same size is reset in place. A row holding the old handle reads white until its component rebinds (it does, on the asset version).
- **E1-7: the loader skips the coarse first version for a texture the groups say tiled, but not for a texture a device without binding arrays tiles by itself** (the loader has no device): that texture loads its coarse version first, then the full one, which is a new revision and size: E1-6.
- **E1-8: the cook still decodes and compresses the whole chain at load** (CPU time and the derived file are what they were); tiles save video memory, not cook time or disk.
- **E1-9: `request_tiles` takes `(mip, tile index)` only for own levels** (a level of 128 texels or more... larger than 64); a request for a level in the micro page is ignored because the micro page is always resident.
- **E1-10: a pool on a device without BC is RGBA8** (73 984 bytes a page, four times a BC7 page): the pool budget buys a quarter of the pages. BC5 normal maps cannot be tiled (their cook is not a pool format); a tiled normal group is BC7.
- **E1-11: the implicit-derivative read of a *tiled* texture was not rendered in a test** (the explicit-gradient read is, in both modes, and the implicit one is the same function with `dpdx`/`dpdy`); the implicit read of a *whole* texture is tested byte for byte. The uniformity of the implicit tiled read is checked by the shader validator and by a pipeline creation in the fragment test (compiled with the path out); with the path in it is validated by naga only.
- **E1-12: not run in E1:** `just arch`, `scripts/submodule-pins.sh`, `cargo test -p one_owner`, clippy, `just render-regress` (a rendered frame with tiled textures and its reference), the editor, the Bistro with `color_residency = tiled`, a baseline-WebGPU device or a browser, a non-NVIDIA GPU, the Texture Quality page showing the new key, the live flip of a key in an open editor, `installed_plugins` selection, the layer gate's reading of the two new `Cargo.toml` lines (`pulsar_settings` into the materials api).

- **E1-13: decals GLES test (fixed in the test).** `helio-pass-decal` lib test `collect_shader_translates_portable_depth_to_gles` failed after E1 with naga's GLSL writer rejecting an `override` (`Error::Override`). Cause: the writer skips a function that uses globals the entry point does not, and with the tiled path compiled into the table, `texture_demand_note` (which reads the `TEXTURE_DEMAND_FOOTPRINT` override) is no longer skipped. wgpu resolves overrides before it writes GLSL on a real device; the test did not. Fix: the test runs `naga::back::pipeline_constants::process_overrides` first (`plugins/vendor/decals/feature/src/lib.rs`, test only). Shipped code is unchanged. 7/7 pass.

- **E2-1: the default-path bench was not re-run after E2.** `texture_table_read_bench.rs` (E1: +10.76 percent over the open-coded read) measures a shading program, whose notes are stripped and whose tiled hooks are stubs, so E2 should not move it; that is by construction, not measured.
- **E2-2: the level-only note asks for no tiles.** `scene_texture_note_level(handle, level)` has no uv; the voxel terrain's demand entry uses it, so a tiled texture only the terrain reads gets requests only if its reads go through `scene_texture_sample*` in a recording program.
- **E2-3: the footprint box asks at most for the corner tiles.** A footprint box wider than a tile (not reachable at the level the footprint picks, by the 4:1 conditioning and small feedback divisors) would skip middle tiles.
- **E2-4: older finished bitmap copies are dropped** when a newer one is ready (as the ring does for ids); a steady view asks again.
- **E2-5: tests that lower a program for an expanded device but bind a binding-array table's demand buffer** now need the bitmap in that buffer (`create_demand_buffer_with_tiles`): without it the id guard reads 0 ids. Found by `texture_feedback.rs` `frame_path` (fixed in the test). A host mixing the two configurations would have the same fault; the shipped host derives both from the device.
- **E2-6: the first helio_component test run was invalid** (a different package selection, `--lib --tests`: the SceneDB impl DLL did not load). Operator error.
- **E2-7: the machine rebooted at 15:48 during the work.** `materials/api/shaders/texture_demand.wgsl` was left full of NUL bytes and `materials_plugin.pdb` corrupt (LNK1285); the shader was restored from a copy and the build repeated. A NUL scan of the changed files in every submodule found no other.

- **Phase 6 readouts: where the demand comes from (P6-1).** (a) `texture_assets.rs` gets a small `pub(crate)` accessor for the registry's demands and `texture_report::snapshot()` calls it (smallest; `texture_assets.rs` owns the registry, so it is the owner's edit); (b) `texture_assets.rs` registers a reader with `texture_report` at startup (no import from `texture_report` into `texture_assets`, but a second global); (c) move the report into `texture_assets.rs` as a child module (reads the private registry directly, makes a 4000-line file bigger). Chosen for now: none, the view shows "none" and says so; (a) recommended.
- **Slots: freeing ids of unseen textures (P5a-1).** (a) Keep `evict` (memory back, id kept; chosen); (b) `release` the id and have the owner rewrite material rows to the fallback first (frees ids, but the kind-owned rows are outside `helio_component`, and a stale row would show the next texture); (c) SceneDB generation-checked slot ids so a stale row reads the fallback (no limit, needs a SceneDB and shader change). (a) is shipped; (c) is the scalable end state.
- **Texture Quality schema location.** Registered from `helio_component` with the engine origin through `ProjectSettingsRegistration` (the group list is dynamic, and `pulsar_settings` cannot depend on it); `pulsar_settings` now treats an engine origin as the engine's own page. Alternative: move `TextureGroupRegistration` into `pulsar_settings`.
- **`auto` preset.** Added beside the five presets so the platform tier is real (it only picks a preset).

- **P2 evict_variant (SceneDB, 2026-12-01; ABI 8 to 9).** Added `shared_textures::evict_variant(mirror, asset, variant) -> usize`: vacates only that variant's slot in that store (same cancel of an upload in flight as `evict`, store taken off that variant's device record only), 0 on a poisoned lock or when nothing is held. `evict(asset)` is unchanged and remains the whole-asset call. Resolves the review point that a colour variant was lost when only the data variant was unseen. The ABI bump is because `GpuSharedTexturesFreeFns` gained a field.
- **Late claims (P4-5).** A component that claims a larger group after its texture loaded changes the resolved `max_size`, and the size is part of the cook: a texture of another size is another cook, a different chain length and so a different shape in SceneDB (`total_levels`), which cannot be swapped in the same slot by `trim`/`acquire`. Built: one resolution function for every caller, the entry follows the bound image, and `texture_groups::take_stale_sources()` lists sources loaded at a size their groups no longer ask for; the host calls `World::asset_source_changed` for them (not wired: the pump is in `engine_backend`, outside this wave). Alternative: SceneDB accepts a changed `total_levels` for one revision (an in-place size change), which needs a SceneDB change. Claims are never retracted (a claim lives for the process). **(RESOLVED 2026-12-02: the host is wired and claims are retractable; see "Late claims, as built" below.)**
- **Multiview feedback: where the eye's camera comes from (M-1).** A feedback pass in a two-layer frame needs the camera of the eye it measures, and none exists: every drawer's shader reads `cameras[0]`, no pass selects by `view_index`, and the buffer's second camera cannot be bound at an offset (400-byte stride). (a) Leave the skip (chosen; a headset session draws each eye with its own renderer, which measures, and Helio's single-pass stereo is run by no host). (b) Each drawer's feedback entry takes the camera from an override constant (`cameras[FEEDBACK_EYE]`, one pipeline per eye, a few hundred bytes of pipeline state each) while the shading passes keep `cameras[0]`: it builds eye selection into three kinds for a path no frame takes, and the shading passes would still draw eye 1 wrongly. (c) Make the shading passes pick `cameras[view_index]` first (a change in every kind's shaders and in Helio's presets, the real cost of single-pass stereo), then the feedback follows with the clock and layer view already built (`advance_eyes`, `eye_depth_view`). (c) is the scalable end state and is not this wave's; (b) is the quick one and double-builds what (c) removes.
- **Overlay surfaces in the guard (M-5, H-5).** (a) Left: a surface under an opaque overlay is held finer than needed, never coarser (chosen). (b) Move `Slot::Feedback` after the overlay phase: the guard sees water's depth, but the feedback then runs behind lighting and the overlay's draws (a preset-order change in Helio core; whether overlay draws write the frame depth was not checked). (c) A second depth read per feedback pass for the overlay's depth: more bandwidth for every fragment of every kind, for a texture or two.
- **Voxel feedback (V-1 to V-3), three items to confirm.** (1) *One module for shading and demand.* The kinds write one program and strip the recording from the shading role; the terrain's module also holds the demand entry, which only `scene_demand` reaches (naga usage asserted). Chosen: it keeps the draw bundle's compile as it was (V-4). Alternative: a second module compiled with the demand stripped for the shading entries, which doubles the module the load-in compiles. (2) *The terrain's reflections and bounced light are not noted (V-2)*: a texture only a reflection or the GI shows is not promoted; matches the other kinds, which measure the camera's frame. Alternative: note ray-stream surfaces at the ray's footprint (promotes what is only reflected). (3) *The feedback pass reaches the terrain through the frame (`VOXEL_WORLD_RESOURCE`), as the capture views do,* instead of a link the chunk pass fills each frame (the sprites' `SharedCulling`): no new shared state, but the pass needs the chunk pass in the same graph (it is: one node set, builds nothing without `VoxelSettings`).
- **Decals on devices that bind 16 sampled textures per stage (V-5).** The collect pass reads six sampled inputs and Helio's table reserve is five (`helio_core::TEXTURE_TABLE_RESERVE`), so the pass could not be made on GL or baseline WebGPU. Chosen (in the decals plugin): the pass takes the table's first `limit - 6` slots there, so a decal's texture in the last slot reads as the fallback on those devices. Alternatives: raise the reserve to six in Helio (every kind loses one table slot on those devices; not mine to edit), or have the collect pass read its G-buffer from fewer textures. With binding arrays nothing changes.

## Texture feedback pass (as built, 2026-12-01)

**Problem.** A fragment shader that writes storage has side effects, so the GPU cannot reject a hidden fragment by depth
before shading it (and it recorded demand for surfaces nobody sees). `@early_depth_test(force)` has no HLSL or MSL form in
naga and needs `SHADER_EARLY_DEPTH_TEST` (Vulkan and GL).

**Design.** A shading pass never records (`helio_mats::ProgramRole::Shading`: `without_texture_demand`, no demand binding in
its group). Each kind that shades in a fragment stage adds a **feedback pass** in the frame's new `Slot::Feedback` (Helio
`helio-frame-api`; `helio-presets` places it after the opaque geometry for the G-buffer and forward models): the same culled
draws and material programs at `1/DECIMATE` (4) of the resolution on each axis, into no colour target, with a fragment entry
that evaluates the material (its texture reads note, `texture_demand.wgsl`), behind `texture_feedback_visible` (the frame's
depth sampled at the texel the pixel stands for, `texture_feedback.wgsl`). A pixel of the pass stands for one texel of its
4 x 4 block; the texel rotates (Bayer order) over the runs, so every pixel is sampled within `divisor^2 + 1` runs (see "Feedback hardening", 2026-12-02). The
footprint override `TEXTURE_DEMAND_FOOTPRINT = 1/4` keeps the recorded level exact. Compute readers (ray hits, the visibility
buffer's shade, decals) have no early depth to lose and keep recording directly. The pass runs every `period_frames` (default 1) renders
(`helio_mats::feedback`); the port counts the frames that did (`TextureDemandPort::measurements`) so the host copies and resets
the buffer once per measurement and never reads an idle frame as "nothing needed". Owner: `plugins/vendor/materials/api`
(`feedback.rs`, the two snippets, the binding helpers); each kind owns its feedback pass.

**Measured** (RTX 4090, Vulkan, 1080p, four textures a pixel, GPU ms from the shading pass to the last feedback pass, mean of 8
alternating rounds of 12-frame medians, `tests/texture_feedback_bench.rs`; every candidate also checked to record level 18):

| scene | baseline | old in-shader note | in-shader 1/16 | forced early depth | records in G-buffer | **low-res pass, atomics (built)** | low-res pass, records |
|---|---|---|---|---|---|---|---|
| 12 layers overdraw | 0.019 | 1.472 | 1.274 | 0.145 | 0.059 | **0.057** | 0.043 |
| 2 layers | 0.015 | 0.258 | 0.215 | 0.139 | 0.056 | **0.036 to 0.040** | 0.039 |
| 1 layer | 0.015 | 0.140 | 0.112 | 0.134 | 0.056 | **0.059 to 0.073** | 0.039 |
| 131k triangles, ~7x4 px | 0.042 | 0.265 | 0.206 | 0.275 | 0.135 | **0.089** | 0.105 |
| 2.1M triangles, ~2 px | 0.556 | 0.578 | 0.556 | 0.577 | 0.577 | **1.112** | 1.157 |

Read: a hash subset inside the shader does not restore early depth (1.27 against 1.47). The feedback pass costs about a fixed
0.04 to 0.06 ms plus the geometry it re-draws: on overdraw it is 25x cheaper than the note; on a scene whose triangles are two
pixels across it doubles a geometry-bound pass (the old note was free there), which is why `PERIOD` exists and why such content
belongs to virtual geometry (compute, recorded in the shade). Candidate (d), records in the G-buffer, cannot be built: the
G-buffer already uses the 8 colour attachments WebGPU's default allows.

**Verified** in `plugins/vendor/materials/tests/texture_feedback.rs` on the GPU in both binding modes: the exact levels of
`texture_demand.rs` through the low-resolution pass (3, 3, 3, 1), hidden surfaces behind flat and sloped ones note nothing,
a one-pixel surface is sampled by exactly one frame of 16.

## Feedback pass settings (spec for the materials plugin)

Status: **built 2026-12-02** (`helio_pass_materials::TEXTURE_FEEDBACK_SETTINGS`, `.agents/SETTINGS.md`, "`project.texture_feedback`"; it is a `helio_settings::Group` rather than a `ProjectSettingsRegistration` plus `RendererOwnerRegistration`: the group already says which keys rebuild the graph and which are live, so no key rebuilds that need not, and the table below is the spec it was built from; the divergences are in "Feedback hardening"). Specified 2026-12-01. The owner is `plugins/vendor/materials` (another engineer was
editing it for the feedback redesign, so the settings engineer left it alone and wrote this). Everything else
about texture streaming settings is built and listed in `.agents/SETTINGS.md`, "Texture streaming settings".
The host side (`engine_backend::scene::texture_demand_feedback`) gained the one accessor this needs:
`TextureDemandFeedback::with_ring_depth(label, encoding, depth)` (`new` is `with_ring_depth(.., DEMAND_RING)`).

**Where.** One project owner, `texture_feedback` (page "Texture Feedback"), a plugin settings module of the
materials component crate next to `texture_sampling` (`component/src/sampler.rs`: schema, typed config with
`Default`, `from_config`, clamping to the validator's range), registered from the root (`src/runtime.rs`) with
a `ProjectSettingsRegistration` (`name: "materials.texture_feedback"`) **and** a
`pulsar_settings::project::rendering::RendererOwnerRegistration { owner: "texture_feedback" }`, so a change of
a key that is baked into the render graph rebuilds it. The core `streaming` owner must not name these keys
(layer gate: core knows no plugin). Keys that the frame reads each frame are read through a
`pulsar_settings::project::Watch` held by whoever holds the table's per-frame state (`MaterialTextureBindings`,
`api/src/table.rs`, `feedback_origin`), never from the database per frame. Dependants carry
`enabled_when:enabled=true`.

| Key | Type | Default | Range | What reads it | Applies |
|---|---|---|---|---|---|
| `enabled` | switch | true | n/a | the feature's `configure` (whether the kinds register their feedback pass in `Slot::Feedback`); off: no pass, no measurements, nothing is submitted, so every texture stays at the level the budget's bias gives it (the host's "a texture nobody named is not touched" rule) | rebuilds the graph |
| `period_frames` | integer | `helio_mats::feedback::PERIOD` (1) | 1 to 64 | `feedback::origin_of_frame` (replace the const by the value held by the table; it is a modulo of the frame counter) | live (Watch), no rebuild |
| `resolution_divisor` | dropdown 1, 2, 4, 8, 16 | 4 (`DECIMATE`) | those | `feedback::viewport_for`, `TextureFeedbackParams::decimate`, `fragment_constants_for` (`TEXTURE_DEMAND_FOOTPRINT = 1/divisor` is a pipeline-overridable constant), the pass's attachment size | rebuilds the graph (constants and sizes) |
| `sample_pattern` | dropdown `bayer`, `raster` | `bayer` (the table in `feedback::origin`) | n/a | `feedback::origin`: which texel of each block is sampled in a run; `bayer` generalises to any divisor by bit-interleaving (the 4 x 4 table is its instance; drop the `DECIMATE == 4` assertion); `raster` walks the block row by row (cheap to reason about, shows the sweep) | live (Watch) |
| `depth_epsilon` | float | 1.0e-5 (`TEXTURE_FEEDBACK_DEPTH_EPSILON`) | 1.0e-7 to 1.0e-3 | `texture_feedback.wgsl` `texture_feedback_visible`: relative depth tolerance of "the same surface"; move it from a `const` into `TextureFeedbackParams` (the struct has one `_pad`; add a second field and keep the size a multiple of 16 bytes, update the Rust `Pod` and the WGSL together) | live (a uniform), no rebuild |
| `depth_slope_scale` | float | 0.5 (the `slope * 0.5` of the same function) | 0.0 to 4.0 | same function and struct | live |
| `readback_ring_depth` | integer | 3 (`DEMAND_RING`) | 1 to 16 | `TextureDemand::derivations` (`src/texture_demand.rs`) builds `TextureDemandFeedback::with_ring_depth(.., settings.readback_ring_depth)` | when a renderer is created (the description says so; no `TAG_REQUIRES_RESTART` is needed, a graph rebuild does not recreate the derivation, a new viewport does) |

What stays a constant: `FOOTPRINT_CONSTANT`'s name, `INACTIVE`, the `repr(C)` layout of the params (it grows
with the two floats), `ENCODING` (the word format between the shader and the host decode).

**Tests to write with it** (the pattern of `component/src/sampler.rs` and `.agents/SETTINGS.md`): the
schema's defaults equal the typed config's, and the typed defaults equal the constants (`PERIOD`, `DECIMATE`,
the two WGSL numbers, `DEMAND_RING`: assert the numbers); every key changes the typed config and only its
field; a stored value outside its range clamps; `origin` visits every texel of the block within
`divisor * divisor` runs for each divisor and each pattern; `origin_of_frame` runs exactly every
`period_frames`; a GPU test in `tests/texture_feedback.rs` (take `DEVICE_CREATION`, `PULSAR_REQUIRE_GPU=1`,
report how many ran) records the same levels (3, 3, 3, 1) at divisors 2, 4 and 8, and a surface behind a sloped
one is rejected with the shipped epsilon and accepted with an absurd one; `RendererOwnerRegistration` is
asserted in a test that a change of `resolution_divisor` and `enabled` rebuilds the graph and a change of
`period_frames` does not; a hot path test: 20 000 `origin_of_frame` calls read the database zero times
(`Watch` count).

**Layering and the guard.** The settings module is the plugin's; the plugin's runtime reads it; the Helio
host knows no key. `just arch` must pass: nothing in `crates/core` or `crates/editor` names the owner. Load
the `helio-architecture` skill first (WGSL and a pass uniform are rendering work).

## Texture streaming settings: what was built (2026-12-01)

Built by the settings engineer; the full list of keys, defaults, ranges, readers and whether each is live is in
`.agents/SETTINGS.md`, "Texture streaming settings". Summary: 16 new `project.streaming` keys (master switch,
margin, shrink delay, scan interval, feedback step, restore percent, max bias, unseen eviction switch,
percentage and seconds, slot warning percent and list length, overrides cap and check period, retries,
read-ahead), `project.texture_quality.auto_tier`, six `editor.memory_explorer` keys, one typed policy cached
behind a `Watch`, `Watch::is_changed`, `TextureDemandFeedback::with_ring_depth`.

### Issues found while building it

- **S-1: the budget applied only at the next publish.** Changing `texture_vram_budget_mb` moved nothing until
  some texture was published (P1-2 is the release-side half of the same gap). A change of any streaming
  setting now rebalances the bias within a frame (`apply_budget_change`); the release side (a scene closing)
  is P1-2, resolved 2026-12-21 (`rebalance_after_release`).
- **S-2: `auto` read the detected tier once.** `Quality::read` captured the tier at the first settings read,
  usually before any device was noted (Mid), and `note_device` bumped a generation nobody re-read for.
  `quality()` now re-reads when the detected tier changed.
- **S-3: `engine_backend::scene::{frame_asset_budget, frame_upload_budget}` read four keys from the database
  on every frame that has asset work** (not edited: outside the settings engineer's files). Replace the two
  closures with `helio_component::texture_policy::current()` (`asset_bind_budget_ms`,
  `asset_bind_max_per_frame`, `texture_upload_budget_kb`, `texture_upload_budget_ms`).
- **S-4: `engine_fs/src/disk_budget/locations.rs` line 107 says the overrides file is ignored above 1 MiB**; it
  is now `streaming.texture_overrides_max_kb` (1024 by default). The comment is a read cap, not a write limit;
  update it with the next edit of that file (not touched).
- **S-5: plugin DLL copies of `helio_component`** (P1-6) each hold their own `texture_policy` cache and
  `Watch`; both read the one database (`global_config()` is bound to the host's), so they agree, at one extra
  read per change per copy.

### Trade-offs needing confirmation (settings)

- **Eviction time is its own number.** `texture_evict_unseen_seconds` (60) replaces "15 shrink delays": at the
  defaults nothing changes, but a project that lengthens the shrink delay no longer lengthens eviction with it.
  The alternative (a multiplier key) keeps the coupling and adds a number nobody can read in seconds. Chosen:
  seconds.
- **Where the demand switch lives.** `streaming.texture_demand_enabled` is the host policy (core,
  `helio_component`); the feedback pass's own `enabled` (spec above) is the plugin's. Turning the pass off with
  the host switch on is valid (nothing arrives). Not chosen: one key written by both (it would make core name a
  plugin's key).
- **Budget by device tier.** Not added: the tier is judged from device limits only (P4-1), so a "budget per tier"
  would be three keys over a guess; a real VRAM figure from the adapter has to come first.
- **Settings read by `engine_backend` per frame (S-3)** stay as they are until the owner of `scene/mod.rs`
  takes the four-line change.

### Phase D1a issues (BC5 cook)

- D1-1 `texture_assets.rs::texture_request` packs `variant = use | format << 2 | size_drop << 3`: one bit for the format.
  `CookFormat::Bc5` (code 2) would collide with `size_drop`. Nothing reaches it yet (the upload choice is not wired), so a
  `debug_assert!(format_code < 2)` guards it; phase D1b must move the packing and `texture_report::decode_variant` together.
- D1-2 `normal_format` has a setting and a reader (`Quality::values` -> `GroupValues::normal_format` ->
  `CookFormat::best_for_use`), but `texture_assets.rs::upload_format` still calls `CookFormat::best_for`: choosing `bc5` in a
  project changes nothing until D1b passes the usage and the group value there and the sampler rebuilds z. Deliberate: wiring
  it earlier would render BC5 normals with z = 0.
- D1-3 `COOK_VERSION` is not bumped (the plan said 3 to 4): BC7 and RGBA8 bytes are unchanged and BC5 has its own key
  (`format=bc5`), so every existing derived cache stays valid; a bump would recook every texture of every project once.
- D1-4 `CookedTexture::from_bytes_expecting` now guards the derived-cache read (`cook_from_source`): BC5 and BC7 blocks are the same
  size, so length checks cannot tell them apart; the format and use must equal the request or it is a miss and a recook.
- D1-5 `Override` (per-texture JSON) has no `normal_format`; the format is per group only, as asked.
- D1-6 `GroupValues` gained a field: every struct literal outside `texture_groups.rs` (four in `texture_assets.rs` tests, one in
  `engine_backend/tests/texture_resize.rs`) got `normal_format: Default::default()`.

### Phase D1b issues (BC5 sampling)

- D1b-1 (closes D1-1, D1-2) The variant packing moved without moving any BC7 or RGBA8 number: `texture_assets::pack_variant`
  (one place, with `decode_variant`, which `texture_report::decode_variant` now calls: P6-2) keeps `use` in bits 0-1, the BC7 bit at 2 and the
  size drop from bit 3 (29 bits now: a chain has at most 32 levels), and gives BC5 its own bit 32. A test asserts every BC7 and RGBA8
  variant equals the old formula and the three `cook_settings` keys are the old strings. `upload_format` takes the use and the group's
  `normal_format`; `LoadedTexture::prepare` and `warm` cook the format the upload will choose (else a normal map of a BC5 group
  would be cooked as BC7 on the loader and again as BC5 on the frame thread).
- D1b-2 The mode is written by the owner after `shared_textures::acquire` returns (`note_entry_mode`): SceneDB's `acquire` creates the
  handle and binds a whole upload in one call, so for an upload that is not staged (`resident_slot`, the non-frame path) another
  thread's `MaterialTextureTable::sync` can see the bound texture one journal step before the mode, and read a BC5 texture as plain
  (blue 0) for at most that one sync. The staged path (the editor's, bound at `advance_uploads`) writes the mode before the bind and has
  no window. Closing it needs `acquire` to take the entry's mode (SceneDB, not edited here).
- D1b-3 The shared read applies the mode only to a bound texture (`physical != 0`): a vacated BC5 texture reads white, as every
  vacated texture, not a normal rebuilt from white (which would be x = y = 1, z = 0).
- D1b-4 A texture keeps the `normal_format` it was loaded with (the cook, the variant and the handle follow it): a change of the
  group's key makes `refresh_group_values` report the source stale, like a size change, and the host loads it again. Not covered by a test
  that changes the setting live; the decision is in the code path of `max_size`, which has one.
- D1b-5 `texture_report.rs` (outside the brief's file list) changed minimally for D1-1: `VariantInfo` gained `format`, the vacated row's label names BC5, the
  packing test moved. `ui_log_viewer` builds `TextureRow` literals and is untouched (the row kept `bc7`).
- D1b-6 The voxel terrain needed no edit: its normal read is `scene_texture_sample`/`scene_texture_read_level(...).a`, both through the
  shared decode (alpha 1, so `normal_map_roughness(.., 1.0, ..)` adds nothing for a BC5 group, the stated constant spread).

### Shader graph nodes (preview-program sweep)

- **N-1 (resolved 2026-12-02): neutral defaults for unset inputs.** `divide` and `modulo` take `b` = 1, `pow` takes
  `exponent` = 1, `normalize` takes `v` = (0, 0, 1): `materials_component::graph_nodes::input_defaults` (the same
  table a texture transform's unit scale uses; a placed node starts with them and every compile fills them in
  through `graph::prepare` where the graph stores none). A value the user sets, zero included, is kept; a
  connection always wins. Behaviour change: a saved graph whose `divide.b`, `modulo.b` or `pow.exponent` is neither
  set nor connected used to divide by zero, take a modulus of zero or raise to the power 0; it now divides by 1,
  and so on. Those graphs were degenerate (a bare node with both sides constant did not compile at all).
- **N-2 (resolved 2026-12-02): a constant `f32` argument is written `f32(...)`** by PSGC's node codegen
  (`wgsl_codegen.rs`), so a node over constants (`mix(0.0, 1.0, 0.5)`) has a concrete type; the generated text of
  every node over a constant differs (`(8)` is `(f32(8))`), the values do not. `fragment_output` pins are
  unchanged (their text is asserted by `defaults_and_explicit_zero_are_distinct`).
- **N-3 (resolved 2026-12-02): `rotator` never compiled** (its source was four statements inside an expression);
  found by the extended sweep, now one `mat2x2` expression.
- **N-4: the preview program's `view_position` is the origin**, so `camera_vector` in the graph editor's preview and
  the mesh viewer points at the origin. A drawer passes the real view position (`cameras[0].position_near`). The
  fix is an `eye` field in `PreviewUniforms` / `ViewerUniforms`, whose host buffer `asset_viewer`
  (`panel_render.rs`) writes itself, so it is a change in two repositories.
- **N-5: what the sweep does not cover.** Nodes only reach the output alone with their inputs at defaults:
  matrix-typed params and a texture's real contents are not exercised; a multi-output node is checked through its
  first output. Value correctness is checked on the GPU only for the nodes in `material_graph_rendering.rs`
  (divide, modulo, pow, lerp, smoothstep, camera_vector, rotator).
- **N-6: `object_position` has no data.** `MaterialInput` carries no object transform, so the graph function binds
  `object_pos` to the world origin (it used to read `uniforms.model`, which a material program does not have, so
  the node never compiled). The proper source is a field of `MaterialInput` (`api/shaders/material_row.wgsl`)
  that each drawer fills from its instance transform (`meshes` forward, G-buffer, rays and transparent entries,
  the preview program): an ABI change across `api/` and the meshes plugin, left for confirmation.

## Feedback hardening (2026-12-02)

What the review of the first feedback pass found, and what was done (materials `api`, `feature` and root; the
meshes' three drawers; `engine_backend::scene::texture_demand_feedback`). Numbers and runs are in the final report of
that pass; the decisions that need a person are under "Trade-offs needing confirmation" there and in H-1 to H-3 below.

1. **Viewport origin.** `feedback::viewport_for` never starts before the attachment's corner nor ends past its far edge
   (WebGPU: `x, y >= 0`, inside the attachment); the sub-texel shift is the guard's `texture_feedback_texel` (a pixel's
   index moves back by one for the block's texels past its middle, and the texel it then names can lie before the frame:
   it draws nothing). Test: every origin of every divisor, odd, tiny and VR-eye frame sizes, `x >= 0`, `x + w <= width`,
   and the pixel centres still land on the texel centres where the frame is large enough not to clamp.
2. **A frame is measured only when a pass drew.** `FeedbackFrame::note_drawn` is called by a drawer after it encodes a
   draw; `TextureDemandPort::measurements` is that count; the materials derivation copies, resets and (a frame later)
   submits only when it moved. A render with no pass, a pipeline still compiling, nothing to draw, or the feedback off
   copies nothing, so `texture_demand::submit` is never called for it and the feedback clock does not run.
3. **No `discard` before the material's derivatives.** The feedback entries (G-buffer, portal occurrences, forward) set
   `texture_demand_live` from the guard (and from the view clip and the portal chain) and evaluate the material on
   every lane; only the note is gated. A shading program has the variable too (`without_texture_demand`). Test: quads
   straddling a nearer surface's edge record the exact level, at divisors 2, 4 and 8, both orders.
4. **Alpha cut-outs.** The feedback entries keep a cut-out fragment (`mesh_keeps_cut_out`) and note everything the
   material reads for any fragment the guard accepts: the rule cannot lose demand. It can over-ask: a hole in a card in
   front of a visible surface notes the card's textures, which the card shows elsewhere anyway (see H-4).
5. **Cadence.** The table counts its own renders (`FeedbackClock`), not the host's frame number. The gate cycles over
   `8 * period + 1` renders and the sweep over `divisor^2 + 1` runs (the extra run repeats the block's middle texel), so a
   stream that sees every `k`th render (an eye of two, three or four) is never pinned to a parity: tested for 1 to 4
   streams, every divisor and both orders, and with a stepped and a skipped host counter (the clock does not read it).
6. **Period spike.** The default is 1 (every render, the same cost every render). Spreading a period over frames needs a
   GPU thinning pass (below, H-3); not built.
7. **Guard and passes.** The guard's tolerance is the visible surface's own slope (the smaller one-sided difference of
   the frame's depth per axis), not the fragment's `fwidth(z)`, so a hidden grazing fragment does not get a large
   tolerance; a frame depth of 0 (no surface: the sky) accepts any fragment in front of it, on purpose, for a
   transparent surface over the sky; a pass that does not run this render opens no render pass (`render_pass_descriptor`
   returns `None` through `feedback::skips`); a frame whose depth is a two-layer array (multiview, VR) is skipped
   (H-2); the bind group no longer rebuilds when two views alternate (`feedback::DepthGroups`, four depths, dropped when
   the table version or the material rows' epoch moves, so a replaced texture is not kept alive). A depth larger than
   the frame (dynamic resolution) is read inside the frame's own size (the viewport and the bound check).
8. **Loud rewrites.** `without_texture_demand` and `explicit_gradients` panic naming the text they did not find
   (`try_*` return `ShaderPatternError`); a shipped preset without a `slot.feedback` pass fails
   `plugins/installed/tests/plugin_pass_lists.rs`.
9. **Settings.** `project.texture_feedback` (`.agents/SETTINGS.md`).

### Issues found (H-)

- **H-1: kinds that have not adopted `FeedbackLayout`** (cables, sprites, ui_editor, and whatever else draws a feedback
  pass of its own: voxel, decals, the virtual-geometry shade record directly) draw at `DECIMATE` (4), keep their own
  `is_active` check, open a render pass in a render the pass does not run in, and bind the depth of a multiview frame.
  At the default divisor nothing differs. With `resolution_divisor` other than 4 their viewport and footprint do not
  match the guard (the guard reads `decimate` from the table): `feedback::note_drawn` logs an error once, and their
  measurements are wrong until each takes `BuildEnv::setting::<helio_mats::FeedbackLayout>()` (`fragment_constants_for`,
  `viewport_for`, `note_drawn_at`, `skips`: four calls, as in the meshes' drawers). They are other engineers' files.
- **H-2: no feedback in a multiview (two-layer depth) frame.** Skipped, still; see M-1 to M-4 below for what a VR session really does (each eye is a renderer of its own and measures) and what a single-pass stereo frame still lacks.
- **H-3 (resolved 2026-12-25 for the batched meshes by `share`): the pass's cost is spread.** Each run draws one in
  `share` (4, live setting, 1 to 16) of the visible instances: `GBufferFeedbackDraws`
  (`meshes/feature/gbuffer/src/feedback_draws.rs`) copies the culled indirect records with their instance ranges thinned
  to the run's part (`helio_mats::feedback::FeedbackSlice`), the material segments and GPU counts holding as they are.
  A record of thousands gives each run an even part; records of one instance take turns by where their instances lie. The
  clock moves the part on each run, over a cycle without a factor in common with the sweep of texels and eyes, so every instance is measured at every
  texel within `5 * 17` = 85 runs by default. Culled drawers of other kinds and the portal occurrences
  still draw everything each run. What was: `period_frames` > 1 runs the whole pass on the renders it runs in
  (+0.556 ms every second frame in the 2.1 million triangle case, bench below). Flat cost at a period of N needs the
  pass to draw 1/N of the geometry each render: a GPU pass that copies each segment's indirect records with their
  instance range thinned by the phase (a new pass per kind and an indirect buffer), or a coarse proxy (virtual
  geometry's cluster cut). At the default of 1 the cost is flat and equals the pass's cost.
- **H-4: cut-outs over-ask** (see 4), and no scene measured how much.
- **H-5: overlay-phase surfaces are not in the guard's depth** (the pass runs in `Slot::Feedback`, before
  `Phase::Overlay`): a surface hidden by water or a media-phase draw is noted as visible. Decided 2026-12-02 (M-5): left, it only over-asks.
- **H-6: the coverage guarantee is `divisor^2 + 1` runs** (one more than the texels: the sweep's repeated middle texel),
  where it was `divisor^2`.
- **H-7: a change of the readback ring depth drops the copies in flight** (the next run measures again).
- **H-8: `tests/texture_feedback.rs` `frame_path` drives the real table, ring, decode and residency over the test's own
  pass shader, not a kind's drawer;** the drawers' passes are exercised by `plugins/installed/tests/texture_feedback_end_to_end.rs`.

### Measured (2026-12-02, RTX 4090, Vulkan, 1080p, `tests/texture_feedback_bench.rs`, alternating rounds)

The pass costs what it cost (the table above, re-run: 12 layers +0.039 ms, 2 layers +0.023, 1 layer +0.065, 131k
triangles +0.045, 2.1 million triangles +0.557 over the 0.555 ms of the shading pass). The new cadence rows run the
pass every frame against every second frame, as per-frame GPU times (mean, standard deviation, p99, max in ms):

| scene | every frame | every second frame |
|---|---|---|
| 12 layers | 0.061, 0.005, 0.077, 0.083 | 0.041, 0.021, 0.076, 0.077 |
| 131k triangles | 0.086, 0.002, 0.093, 0.097 | 0.063, 0.023, 0.090, 0.092 |
| 2.1 million triangles | 1.195, 0.192, 1.669, 2.958 | 0.869, 0.329, 1.669, 1.725 |

Every second frame lowers the mean by about the pass's half and raises the standard deviation 1.7 to 10 times: the
spike (the pass's whole cost, on the frames it runs in). Every frame is flat. A pass spread over two frames (H-3, not built) is estimated to cost the every-second-frame mean with the every-frame
standard deviation; that is a projection from these rows, not a measurement.

### Render regression (2026-12-02, `just render-regress`, RTX 4090, the machine busy with other sessions' builds, a local one-run-at-a-time lock)

Six gate cases (gi, voxel), against stored references blessed before the feedback existed. First run: `voxel_craft_pose12`
and `voxel_flight_earth` pass; `voxel_craft_pose0` failed (speckles, new cache cells, `lit.mad` 0.00119 against 0.00098,
`lit.tile_max` 0.0046) and **passed on the second run** (timing: the young-histories cases move with the machine's load,
`.agents/RENDER_REGRESSION.md`); `gi_outdoor_default` fails `lit.tile_max` alone (0.0067 and 0.0084 against a tolerance of
0.0039; the documented busy-machine reading is 0.008 to 0.010, 0.001 alone) and `voxel_flight_moon` fails the same value
marginally (0.00395 against 0.00392); `voxel_editor_planet` fails `lit.mad` (0.00261 against 0.00098), `lit.lum_ratio`
(0.9963 against 1.000 ± 0.002), `lit.tile_max` and the indirect view's two, with the same numbers in every run.
**That drift is not the feedback's:** the same case with the project's `texture_demand_enabled` off (nothing measured,
nothing trimmed) and with `texture_feedback.enabled` off gave the same values (0.00261, 0.9966, 0.01752), and the case
draws no mesh (the G-buffer feedback passes are not in its graph; only the voxels' own). The tree carries other sessions'
voxel and GI changes (`+changes` in the report); the references were not blessed. Frame GPU times are a third of the stored
ones (the references were blessed on another build and machine state; they are only reported).

## Multiview feedback (2026-12-02)

**What was asked:** feedback in a multiview (VR) frame, at a mono view's cost, the eyes swept like the texels.
**What was found (read from the code, `crates/renderer/helio`):**

- A VR session does not produce a multiview frame. The headset session draws **each eye with a renderer of its own** (`.agents/VR_EDITOR.md`, "How a frame goes"): one-layer depth, its own materials table, port, feedback clock and demand copy. Those passes measure exactly as a mono view's do. Helio's `render_xr` (single-pass stereo) also draws an eye at a time into the one-layer depth (`submit_frame(.., false)` per eye); `submit_frame(.., true)` (the only producer of a two-layer `depth_texture`) and `RenderGraph::with_xr_mode(true)` (the only producer of array graph textures) have no caller.
- A two-layer frame could not be drawn right anyway: every shader in the G-buffer, forward and transparent drawers reads `cameras[0]` and nothing in the tree selects a camera by `view_index`; the camera buffer holds both eyes (`upload_stereo_camera`), 400 bytes apart, which a storage binding cannot offset to (256-byte alignment). A feedback pass that draws eye 1 needs that camera, so it needs the shading passes' answer first.

**Built (materials api; consumed by no drawer yet, on purpose, see M-1):**

- `FeedbackClock::advance_eyes(layout, config, eyes) -> (origin, eye)`: the run counter walks `(divisor^2 + 1) * eyes` positions; position `p` samples texel `p / eyes` and names eye `(p % eyes + s + s / eyes + s / eyes^2) % eyes` with `s = p / eyes`. Every (eye, texel) pair comes once per cycle; each group of `eyes` runs names every eye once (an eye is measured within `2 * eyes - 1` runs); a consumer of every second to fourth run is not pinned to one eye. With one eye it is `advance`'s sweep exactly (tested).
- `feedback::eye_depth_view(depth, eye)`: a D2 view of one layer, the pass's attachment (a non-multiview pass over one layer) and the guard's binding: no WGSL change.
- Tests (`plugins/vendor/materials/tests/texture_feedback.rs`): `both_eyes_feed_one_union_and_a_texture_one_eye_sees_is_demanded` (two layers over one demand buffer and one parameter buffer; a texture only eye 1 draws is demanded; a texture both draw names the finer level; eye 1's texture is under eye 0's nearer surface in layer 0, so the test fails if the wrong layer is read), `the_clocks_eyes_measure_every_eye_within_the_bound`, and the clock's unit tests in `feedback.rs`.

### Issues (M-)

- **M-1: the drawers still skip a two-layer frame** (`feedback::skips`), and the reason is now written there. Turning it on needs a per-eye camera in every drawer's feedback entry (see "Trade-offs needing confirmation", multiview).
- **M-2: the multiview GPU test runs the test's own pass shader over the real material program** (as `frame_path` does, H-8): it proves the guard, the layer view, the union and the clock's eyes, not a kind's drawer in a two-layer frame, which cannot be drawn today.
- **M-3: in the headset session each eye's demand is its own copy** (`texture_demand::submit` per renderer); `texture_demand` merges per device texture (P3a-8: the finest any scene needs), so two eyes cost two measurements a frame, not one. Whether that merge reads a stalled eye as "unseen" was not checked (host files).
- **M-4: an eye renderer's feedback clock is its own, so both eyes sweep the same texel on the same frame** (each starts at 0 and runs every render). Nothing is missed (each covers every texel in `divisor^2 + 1` runs), but both eyes sample the same block texel at once; offsetting one eye's clock would spread the coverage over the eyes for a thin surface. Not built (the table has no notion of which eye its renderer draws).
- **M-5: H-5 decided: overlay surfaces stay out of the guard's depth** (note in `feedback.rs`). A covered texture is noted visible, so it is held finer than needed and never coarser than seen; water and other overlay kinds are translucent and show what is below them. The correct guard needs the overlay's depth: the feedback slot after the overlay phase (a preset-order change in Helio core that also moves the feedback behind lighting), or a second depth read per pass.
- **M-6: dynamic resolution** is tested now (`a_depth_larger_than_the_frame_is_read_inside_the_frames_size`: depths of 128 and 69 pixels under a 64 pixel frame give the same words as a depth of the frame's own size, at every sample, divisor and pattern, in both binding modes). A drawer takes `ctx.width/height` as the frame's size; whether Helio hands a drawer the internal size under dynamic resolution was not traced.

## Late claims, as built (2026-12-02)

- **Stale sources are a log with per-world cursors**, not a drained list: `texture_groups::StaleCursor` (`take_stale_sources` is deleted). Each world's cursor reads its own unread sources, oldest first, at most `limit` at a time; the log keeps an entry only until every cursor passed it and keeps nothing when no cursor exists. `has_unread` is one atomic load while nothing was ever noted.
- **Host wiring:** `engine_backend::scene::texture_resize` holds one cursor per scene (a side table keyed by the scene's address, dead scenes forgotten on registering a new one); `scene::pump_assets` asks `pending(scene)` after `reconcile_detail`, and reads at most `min(streaming.asset_bind_max_per_frame, 1024)` sources into `World::asset_source_changed`, so the reload goes through the frame's asset budget and never blocks the frame thread. A texture marked resizing skips the coarse tier on its reload (no pop to 128 texels and back).
- **Claims have owners:** `claim_texture_group(owner, source, usage, group)` is idempotent per (owner, group); `release_texture_claim(owner, source, group)` and `release_texture_claims(owner)` give it back; the last owner of a group going changes the resolution (`note_claims_changed`) and the size falls back through the same reload. `needed_texture_in_group` is the permanent (ownerless) claim and is unchanged.
- **Tests:** `helio_component` `a_released_claim_lets_the_size_fall_back_and_the_last_owner_decides`, `a_claim_that_arrives_later_makes_one_resolution_...` (now reads through a `StaleCursor`), `texture_groups::tests::{every_reader_gets_every_stale_source_once_oldest_first_and_a_limit_spreads_them, the_log_keeps_nothing_once_every_reader_passed_it_or_none_exists}`; `engine_backend/tests/texture_resize.rs` (two worlds showing one 2300 px texture in a data group: a claim of a no-limit group upgrades both to 2300, two owners, releasing one changes nothing, the last release returns both to the first size).

### Issues (X-, 2026-12-02)

- **X-1: the claim is not yet made by any component.** `claim_texture_group`/`release_texture_claim` exist and are tested; no plugin component calls them (the materials and sprites components use `needed_texture`), so a component's removal does not yet retract anything. The plugin owners wire `claim_texture_group` in their handle collectors and `release_texture_claims` in their removal path.
- **X-2: the end-to-end test notes the stale source by hand** (`note_stale_source`), because detection (`refresh_group_values`) runs over the bound registry, which needs a GPU texture store. `helio_component` covers detection with a GPU test (`a_claim_that_arrives_later...`); the pair together cover the chain, no single test does.
- **X-3: the `resizing` mark clears on the next change of the groups' generation**, not at the reload, so a later load of that source (after eviction) may skip the coarse tier once. Harmless (slower first sight).
- **X-4: `a_released_texture_is_not_brought_back_and_one_whose_image_is_gone_is_rebuilt` predated the group floors** (a 64 px texture is under the colour floor of 128, so a bias trims nothing); it now uses 256 px images.
- **X-5: the shared `D:\cargo-target\pulsar` directory was rebuilt by concurrent edits** (SceneDB, `helio_component` `normal_format`) while these tests ran; every build here waited for a consistent tree.

### Template-Blank "names a pipeline no provider offers" (2026-12-02)

Cause (from the code and the session 2026-12-01_23-13-00 log; not reproduced by running the editor): the default pipelines plugin's folder is made on its first listing, and `Pipelines::refresh` set `made_for` before it wrote the files and released its lock, so a second thread listing the folder at that moment (the file tree reads `plugins/` at the same time the engine registers the project's render graphs) saw it half made. `ensure_project_pipelines` registered what it listed, latched the project, and only then started the watcher, so the files' change events were missed: no `.rendergraph` of the plugin was registered and the level's migrated id `plugins/Default Pipelines/default/Deferred.rendergraph` was `NotFound` until a file changed. The 21-25-18 session of the same template won the race. Not the level file (Template-Blank names no pipeline: it migrates `helio.deferred`), not the catalog order or a plugin set (every plugin was enabled in both). Fixed in two places: the plugin holds a re-entrant lock for the whole making, files written included (`plugins/vendor/default_pipelines`), and the engine subscribes before the first registration and names the project first, so a folder that fills itself afterwards is registered again, one pass for the whole burst. Test added, not run: `plugins/installed/tests/default_pipelines.rs` `listers_that_meet_the_folder_being_made_wait_for_all_its_files`.

### Running the baseline-selection release tests (2026-12-02)

The libraries behind SceneDB and the profiler (`scenedb_impl.dll`, `profiling_impl.dll`) have fixed names, so what is in `release/deps` is whatever built last. Reproduced "implementation library ... did not load: LoadLibraryExW failed": `cargo build` with the selection, then `cargo test --lib --test x` with the same `-p` set rebuilt `scenedb_api.dll` (the test build unifies the dev-dependencies' features, the plain build does not) and left `scenedb_impl.dll` linked to the old one. Green command (from the repository root; both steps with the identical selection, first with `--all-targets`, never `--lib`/`--test`):

```
export CARGO_TARGET_DIR='D:\cargo-target\pulsar' PULSAR_REQUIRE_GPU=1
SEL="--release -p helio-mats -p materials_component -p materials_plugin -p scenedb_api -p scenedb_impl -p profiling_impl --features scenedb_api/gpu,scenedb_impl/gpu"
cargo build --all-targets $SEL && cargo test $SEL --no-fail-fast
```

Result of that run: 83 test binaries, 989 passed, 5 failed, 1 ignored, no "did not load". The 5 failures are not loader failures: `materials_component` `a_graph_whose_texture_gets_no_slot_names_the_texture_and_the_full_table` (PhysicalSlotsExhausted), `materials_plugin` `gpu_divide_defaults_to_a_divisor_of_one_and_keeps_a_set_divisor`, `scenedb_api --test world_state` (2: `process_wide_state_goes_through_the_runtime`, `unlisted_state_is_reported`), `scenedb_impl` `gpu::grid::tests::classify_with_undrained_transitions_panics_in_debug` (the known release-only `should_panic`). Another engineer's concurrent build of a different selection into the same directory, or a running test holding the dll, produces the same error; wait for it or use a pool slot of your own. `engine_backend` is not in this selection: its all-targets build needs `scenedb_impl/telemetry` (`world_store_regressions` calls a telemetry method), so its tests use `SEL="--release -p engine_backend -p helio_component -p materials_component -p asset_import -p pulsar_workspace_hack -p profiling_impl -p scenedb_impl --features scenedb_impl/gpu,scenedb_impl/telemetry"`, build then test, the same way.

### Phase D3 (predicted demand, 2026-12-02): issues

- **D3-1: the plan names two trend knobs, the task three.** NEXT plan 5.2 names `texture_demand_predict_lead_ms` (500, 100 to 4000) and `texture_demand_predict_max_levels` (2, 0 to 4). The brief's "horizon, gain, hysteresis" has no gain or hysteresis in the plan. Built: horizon = `lead_ms`, gain = `max_levels` (the cap on the boost, the only gain the design has), and a third, new knob `texture_demand_predict_hysteresis_pct` (50, 0 to 400). The smoothing is not a knob: the predictor keeps raw samples, no filter.
- **D3-2: the predictor is a four-sample ring, not the plan's exponentially smoothed rate.** The brief asked for "a few samples on the feedback clock" and a ring with no allocation; the plan's EMA would need a rate field and gives no way to tell a flicker from a trend. A prediction needs at least three samples inside 2 s that never rise (a texture flickering between two levels predicts nothing), the drop is extrapolated over the horizon. Constants (not settings): 4 samples, 200 ms between samples, 2000 ms window.
- **D3-3: a predicted level is held beside the measured one, not in place of it.** `Demand.target` stays the measured level (every existing test and rule about it is unchanged); `Demand::level()` is what the policy asks for (`min(target, ahead)`); `ahead` carries an expiry on the feedback clock, `min(lead_ms, shrink delay)`, renewed while the trend lasts. A prediction touches neither `last_met` nor `last_seen`, so it cannot keep a measured level alive nor keep a texture from being found unseen. It lapses by `expire_ahead` in `scan_demand` (polled) or on the next measurement, and is dropped at once when the mode goes `off`.
- **D3-4: `enabled_when` took one value.** The knobs must be greyed only while the mode is `off`, so `project::enabled_by_siblings` now accepts `a|b|c` alternatives (backward compatible; one test). The file is outside the brief's list.
- **D3-5: the hook is a second function, `texture_demand::submit_predicted`,** not a field on `DemandEntry` (a new field would break every struct literal in materials and engine_backend, which another engineer is editing). Nothing calls it. In `mip_trend_and_view` and `camera_view` a device that has never been fed by it gets the trend and one `info` log line; once fed, `camera_view` stops running the trend on that device (`mip_trend_and_view` keeps both).
- **D3-6: not measured.** The resident-bytes cost of prediction along a camera path (NEXT plan 5.2) needs the editor and a path; the tests assert levels, not megabytes. The per-record cost is 20 bytes of ring plus a 24-byte `Ahead` option.
- Phase C owns, and these are not D3's: `a_full_table_is_counted_once_per_image_and_is_one_finding_each`, `a_full_texture_table_is_an_error_that_says_so` and `an_unseen_variant_gives_its_memory_back_under_pressure_and_binds_again_at_its_last_level` fail from phase B's table-capacity change.

### A real scene and the whole path (2026-12-02)

- **`plugins/vendor/materials/tests/texture_feedback.rs`, `frame_path`:** the real table (port, clock, parameters), a pass
  over a depth prepass, the engine's ring and decode, SceneDB's slot states and `texture_demand::submit` on a device: a
  near texture is measured at level 0, a far one at level 6, one nothing draws is not named, and after the delay the far
  texture is held at the coarse tier (128 texels) in its own slot while the others keep 512 (810 frames).
- **`plugins/installed/tests/texture_feedback_end_to_end.rs`** (Coin Town, 960 x 960, the real `HelioRenderer`, 60 to 90 s,
  runs alternated; `FEEDBACK_OFF=1` turns the passes off through the project's settings): 481 to 503 of 565 textures
  named by a view, 104 to 150 held from a level past the budget's detail bias (the test now fails otherwise; before it
  compared resident bytes with native bytes, which count different things: the cook's format against the GPU texture
  with its chain), resident 1.3 to 1.4 GB against 2.06 GB with the feedback off (8.3 GB at the peak while the scene
  loads, then trimmed). Frame time of the last third of a 90 s run, median / mean / p99 in ms: feedback on 9.01 / 10.50 /
  18.06 and 8.81 / 9.34 / 15.48; off 9.19 / 9.13 / 11.97 and 7.29 / 7.43 / 9.43. The two off runs differ by more than on
  from off (other sessions were building on the machine), so no cost is claimed or excluded; p99 is higher with the
  feedback on (texture swaps).
- `plugins/installed/tests/plugin_pass_lists.rs` (358 s): every shipped preset has a feedback pass in four configs, and none
  of the meshes' passes in a config with the feedback off.

### Trade-offs needing confirmation (feedback hardening)

1. **No feedback in VR (H-2).** The passes skip a multiview frame; a VR session never measures and its textures stay at the
   budget's level. (a) leave; (b) a per-eye, non-multiview pass over layer 0's depth (a second low-resolution pass,
   measures the first eye only); (c) one pass per eye (twice the cost). Needs the frame to offer the layer's view.
2. **Flat cost at a period above 1 (H-3).** Built: period 1 (flat, the pass's whole cost every render: +0.557 ms in the
   2.1 million triangle case, +0.02 to 0.07 ms elsewhere); a period of 2 spikes (std dev 0.33 against 0.19 ms there).
   Spreading it needs a GPU thinning pass that rewrites each segment's indirect records (a new compute pass and
   an indirect buffer in every kind that draws a feedback pass), or a proxy (virtual geometry's cluster cut).
3. **The sweep covers every texel within `divisor^2 + 1` runs** (was `divisor^2`): the extra run repeats the block's middle
   texel, to keep a stream that sees every second or third render from being pinned. Alternative: exact `divisor^2` and a
   per-view stream (the passes learn their view; the parameters become one buffer per view).
4. **`without_texture_demand` and `explicit_gradients` panic on a source they do not understand** (a plugin kind with a
   shader whose text differs fails when its pipeline is built; `try_*` return the error). Alternative: return the error
   through every kind's pipeline compile.
5. **`resolution_divisor` needs every kind to adopt `FeedbackLayout` (H-1).** Until the other kinds do, `fragment_constants()`,
   `viewport()` and `note_drawn()` stay for them (the "no leftovers" rule is not met): delete them when the last kind has
   adopted.
6. **The settings are a `helio_settings::Group`** (which marks each key rebuild or live), not the spec's project owner plus
   `RendererOwnerRegistration` (any key of an owner rebuilds the graph, so `period_frames` would have rebuilt it).

### Phase A (one table-read function, 2026-12-02): issues

- **A-0: H-1 is closed.** Cables, sprites, ui_editor and voxel take `FeedbackLayout` (`BuildEnv::setting`): they register no pass when the feedback is off, open no render pass in a render the pass does not run in (`feedback::skips`), draw at `viewport_for(layout, ..)` with `fragment_constants_for(layout)` (ui_editor; cables and sprites note explicit levels and need no footprint) and report `note_drawn_at(.., divisor)`. `feedback::fragment_constants()`, `viewport()` and `note_drawn()` are deleted (trade-off 5 above is met). The voxel terrain's `scene_demand` takes its block side from the table (`TextureFeedbackParams::decimate`, bound in its group 3, binding 2): one thread a `divisor` x `divisor` block, the block's pixel in `sky_pixel`'s order generalised to `divisor^2` (identical at 4). Following the table's own sweep (`origin`, Bayer) was tried first; `voxel_craft_pose0` then read speckle_px 6 to 7 against a stored 1.64, and one run with `sky_pixel`'s order read within tolerance, but three later runs with that same order read 6.0, 6.3 and 6.8 (one 2.9): the case's speckle count is unstable on this tree and machine and the A/B settles nothing (see A-11). The voxel kernel keeps its own order so the default behaviour is the old one; the table's sweep pattern does not reach it (period and `skips` do).
- **A-1: the expanded (no binding arrays) path reads with derivatives now.** The expanded `sample_texture` was `textureSampleLevel(.., 0.0)` (mip 0 only) while an expanded graph read took `textureSampleGrad` with the implicit derivatives. One read function cannot differ by caller: `scene_texture_read` on the expanded table is the graph's form (derivatives first, then `textureSampleGrad` in the switch), so expanded material textures are mip-mapped. Bindless is unchanged text for text. Decision for the user: trade-off 1 in the phase A report.
- **A-2: declared table size is the layout's.** Sprites, decals, cables and ui_editor declared `binding_array<texture_2d<f32>, 256>` against layouts of up to 4096; the generated declaration is `max_textures` (what the materials' programs already did through `compose`). The NEXT plan's "not read" item (section 13) is closed by construction.
- **A-3: the voxel terrain's shading entries read through `scene_texture_read*` (no note).** Its `publish` and `scene_demand` entries share one module, and a recording read in a shading entry would reach the demand buffer (`tests/scene_demand.rs`: only `scene_demand` may). `scene_texture_read*` is the only "read without noting" in the API; `scene_demand` calls `texture_demand_note_level` itself.
- **A-4: `material_graph_sample*` stay as the graph compiler's names**, now three one-line calls of `scene_texture_sample*`. The compiler still emits `scene_textures[i]` as the texture operand it hands to PSGC (the token `route_graph_texture_samples` recognises); no read of the table is left in any other text but `scene_texture_table.wgsl`.
- **A-5: `bind_graph_texture_samplers` deleted** (it renamed a sampler the helper ignored).
- **A-6: feedback entries of sprites, cables and the ui read what they note** (`_ = sample_..(..)`, the result unused): the note moved inside the read so a kind cannot forget; the texture fetch is dead code the driver removes, the atomics stay.
- **A-7: the virtual geometry's alpha masks read through the shared function** (`vga_sample_*`, `vga_tex_size`, `vga_demand*` deleted: `bindings_wgsl` now emits the demand and table snippets with generated declarations). Its old `min(i, n - 1)` clamps are `scene_texture_valid`.
- **A-8: the entry fetch's cost** (`tests/texture_table_read_bench.rs`, RTX 4090, Vulkan, 1080p, four textures a pixel, mean of 8 round medians of 12 frames): in the engine's shape (a prepass, the shading pass shades the visible layer: ~0.02 ms) the entry fetch costs +0.001 ms = +5.0 percent, one timestamp tick: the measurement cannot resolve it; with every one of 12 layers shaded (0.170 ms) it is +0.0042 ms = +2.49 percent (gate 5 percent: met); one layer -0.64 percent. The sampler switch (phase D2) costs +21.4 percent there (+0.0365 ms): see the report's design change.
- **A-9: `plugins/vendor/materials/tests/texture_feedback_bench.rs` keeps its own shader** (it measures the recording strategies with local text, not the engine's read); it is the one file besides the snippet that spells `scene_textures[`.
- **A-10: `appearance_edit_is_visible_in_one_frame_without_rebuilding_residency` (voxel) failed once under load** (`ChunkPass::settled()`), passed alone and is not touched by this phase.
- **A-11: render regression after phase A** (RTX 4090, quiet machine for the retries, tree carrying other engineers' uncommitted SceneDB, helio_component and GI changes; no baseline executable was kept, so numbers are compared with the 2026-12-02 feedback-hardening run recorded above). `voxel_craft_pose12`, `voxel_flight_earth`, `voxel_flight_moon` pass. `voxel_editor_planet` (already failing, untouched): lit.mad 0.00261 / 0.00260, lum_ratio 0.9960, tile_max 0.0173 to 0.0176, indirect.mad 0.00128 to 0.00130, indirect.lum_ratio 1.003: the same values as before (0.00261, 0.9966, 0.01752, 0.00129). `gi_outdoor_default` fails `lit.tile_max` alone (0.0096, 0.0081, 0.0082 against 0.0039; first run also lit.mad 0.00102), the busy-machine reading documented in `RENDER_REGRESSION.md`. `voxel_craft_pose0` fails `temporal.speckle_px` (6.0 to 7.0 in six runs, 2.9 in one, against a stored 1.64 with noise 0; lit.mad, lum_ratio and tile_max pass; the earlier run failed lit.mad and tile_max and passed on a second run): not attributed; a one-run A/B with the old pixel order passed and three further runs with it did not. It needs a baseline executable built before phase A on this tree to settle.

### Phase C (integration of the virtual ids, 2026-12-02): issues

Built as `.agents/TEXTURE_STREAMING_NEXT_PLAN.md` section 17. Issues, with the ones that are the user's to decide in "Trade-offs needing confirmation (phase C)" below.

- **C-1: one more storage buffer a stage.** The entry buffer is a read-only storage binding in every group that binds the table. The G-buffer's fragment stage already declared 13 read-only storage buffers (P3-9) against WebGPU's default 8, so it already needs the adapter's own limits; it is 14 now. A baseline-WebGPU device (8 per stage) was not checked in a browser. Trade-off 1.
- **C-2: the entry buffer is one per renderer** (8 bytes an id, a power of two of ids, 8 KB to start), as the design chose; a store with 300 000 ids costs each renderer 4 MB. It is capped at what `max_storage_buffer_binding_size` holds (16.7 million ids fit the 128 MiB default exactly); a handle past the cap reads the fallback and the log says so once.
- **C-3: the first sync of a new table, and a growth of the entry buffer, write every entry once** (one `write_buffer`, not a per-entry loop). The demand buffer grows with it and is published to the port again, so the measurement in flight in the old one is lost (rare: growth is geometric).
- **C-4: `valid` means "the id exists".** The voxel terrain's and the virtual geometry's `scene_texture_valid` guards only skipped a read that would have been out of the table; an evicted or released texture is valid and reads white. A row naming a texture that was released reads white until its owner binds again, as before; the difference is that a released id is no longer silently re-read as the next texture that got the slot.
- **C-5: physical-slot eviction under pressure has no re-eviction hysteresis** (the design's `MIN_RESIDENT_MS`, 2 s). A candidate has already been unseen for `texture_evict_unseen_seconds` (300 by default), which is the hysteresis; with a table of 11 slots and a short unseen time it could thrash. Not built; the number would be a guess without a device that thrashes.
- **C-6: the report shows `id @physical`** (Memory Explorer, `texture_view.rs`: two renamed fields and the column title; a hand edit outside the file list, minimal). The window's other columns are untouched.
- **C-7: the quarantine covers the readback latency, not a stalled one.** A word is attributed to an id; the owner raises the store's quarantine to `period + ring depth + 4` frames. If every ring slot stays in flight longer than that (a GPU stall), the buffer keeps accumulating and an id released and reused in the meantime could receive its predecessor's word once: a wrong level request for one cycle, corrected by the next measurement. It cannot read another texture's texels.
- **C-8: `a_groups_smallest_mip_is_the_floor_of_the_demand_and_its_bias_lowers_what_it_holds` (passed in a full run, failed alone with 128 instead of 64): root cause found.** The test handed ad-hoc `GroupValues` to the decode (`decode_in_group`), which the registry does not say for that source. `refresh_group_values` rereads every bound entry's values from the registry when the groups' generation differs from the one it last applied (`GROUPS_APPLIED`, a process-wide static starting at 0), and the generation moves when the first bind of a process notes the device tier (`texture_groups::note_device`) and starts the policy's settings watch (`texture_policy::current`), both of which `note_bound` does lazily. So the first reconcile of a process replaced the test's floor of 64 with the default group's 128; in a full run an earlier test had already bound a texture and applied the generation, so the replacement had happened before this test bound. An order dependence on process-wide state, hidden by the test's own invented values; production never has values that disagree with the registry, so the code is right. Registering real groups and claiming them was tried first and does not work (a claim only raises: the default colour group is always one of the groups a colour texture is held under, and the finest value wins, so a floor of 64 cannot be claimed). Fixed in the test: it notes the device, starts the watch, reads the settings and applies the generation before anything is bound (the comment says why), and it passes alone and in the full run.
- **C-9: tests that failed on phase B's capacity change, and what each asserts now.** `a_full_texture_table_is_an_error_that_says_so`: the helper `scene_with(slots)` documented a store of `slots` textures but built `TextureStore::new(slots)`, which binds `slots - 1` since slot 0 is the fallback; it builds `new(slots + 1)` now, the message says "all 16 physical slots" (SceneDB reports `slot_capacity()`, the usable count, in `SharedTextureError::Store`), and the refused attempts are asserted to have taken nothing: 16 slots in use of 16, 16 ids in use, 17 ids counted with the fallback. `a_full_table_is_counted_once_per_image_and_is_one_finding_each` follows from the same helper and the finding text now says "physical slots" (`16 of 16 physical slots`). `an_unseen_variant_gives_its_memory_back_under_pressure_and_binds_again_at_its_last_level`: the old assertion ("the slots are kept, `slot_count` 13") described a table whose ids were its slots; now the ids are kept (13 ids in use), the physical slots are given back (2 in use, 11 free), the evicted entry shows physical 0 and its handle is live, and the revive by id binds it again under the same handle in a physical slot that holds exactly that texture. `texture_report::each_use_is_a_row_with_its_levels_bytes_slot_and_path` (`slots_capacity >= 16`): a store of 16 physical slots has capacity 15, asserted as such (the totals add up over every store the process has made), and a row now has `id` (the handle's id) and `physical` (the entry's slot) asserted separately. `cooked_texture_gpu` already built `TextureStore::new(2)`.
- **C-10: the `ui_log_viewer` text of `texture_view.rs` tests** names the new column `id @ physical slot`.
- **C-11: meshes examples built stores for textures whose slot 0 does not exist now** (`hlfs_capture` `new(1)`, `one_million_cubes` `new(2)`, `architectural_materials` `new(12)`): one more slot each (they compile either way and would have refused a texture at run time).
- **C-12: the minimal edits outside the named files, by repository.** Materials: `component/src/preview_program.rs`. Meshes: `feature/{forward,gbuffer,rays,transparent,vg-shade}/src`, `feature/vg-dense/src/nonrt.rs`, their tests, the three examples. Voxel: `feature/src/chunks/{mod,scene}.rs`, `feature/shaders/scene_materials.wgsl`, `feature/tests/chunks.rs`. Sprites, ui_editor, cables, decals: the one extra argument at each `append_bind_group_entries`, decals' `cull_tests.rs`. `ui_log_viewer`: `utils/texture_view.rs`.
- **C-13: `tests/texture_table_read_bench.rs` runs against the real function** (candidate 2 is the entry fetch of phase C; 3 to 5 keep their hand-written reads of the same buffer); the numbers are in the report of this phase.
- **C-14: tests that fail for a reason outside the change, or only for timing** (full-selection run, RTX 4090, this machine busy with other sessions): `installed_plugins` `a_disabled_plugin_is_absent` read a black frame after 6 frames (pipelines compile off the frame); it passes after 120 frames, so the test renders until the cube is drawn within a deadline now (readiness, not a count). `texture_feedback_end_to_end` is a 40 second run on the Town level; this run loaded the level in about 35 seconds and the demand had not trimmed anything yet (`demanded=524 trimmed=0`); with `FEEDBACK_SECONDS=120` it passes (565 textures, 483 demanded, 133 held past the bias, resident 8.2 GB to 1.3 GB). The `render_acceptance` / `virtual_geometry_acceptance` / `runtime_render_parity` failures of the first parallel run were `wgpu error: Out of Memory` from device creation in parallel on a busy GPU (`device_loss.rs`); the ones rerun alone pass. Not touched and not mine: `absent_plugins`-style catalog tests (`catalog`, `traits`, `languages`: undeclared trait definitions, a marker count), `api_statics` (`LOGGED`, `OWN_GRAPHS` statics in the materials api), `ui_widgets`, `ui_log_viewer large_alloc_tracking`, SceneDB `world_state` (two unlisted statics in `gpu/vram.rs`) and `gpu::grid` `classify_with_undrained_transitions_panics_in_debug` (a debug-only `should_panic` in a release run).

### Trade-offs needing confirmation (phase C)

1. **The entry buffer is one more storage buffer a stage, and the transparent pass was exactly at WebGPU's default of 8.** `meshes/feature/transparent` `both_passes_build_at_the_default_limits` and two `reactivity_tests` in `helio-pass-transparent` fail (`StorageBuffers ... limit: 8, count: 9`): on a device limited to the WebGPU defaults the transparent pass does not build. Every other drawer is under 8 (forward 7 shading, 6 feedback; the G-buffer already needed the adapter's own limits, C-1). Options: (a) accept it: the transparent pass needs 9, the baseline tier loses it (a browser device, or any adapter limited to the defaults, draws no transparency) and the test's limit becomes 9; (b) free one storage buffer in the transparent pass (the meshes owner merges two of its bindings; the pass layout is theirs); (c) read the entries from a sampled texture (`texture_2d<vec2<u32>>`, `textureLoad`, two words an id, rows of 8192 ids) instead of a storage buffer: no storage buffer, but one sampled-texture binding, which on the expanded path is one fewer physical slot (11 to 10 on a 16 texture device) and a texture upload path instead of `write_buffer`. Nothing was chosen; the failing tests stay failing until this is.
2. **`helio_core::texture_table_capacity` loses one binding on the expanded path** (`- 3` became `- 4`: the entry buffer is a table binding). It only binds where `max_bindings_per_bind_group` is the limit (a device of 22 bindings in the test); a hand edit of a Helio core file outside the file list, with its test. Confirm or revert with trade-off 1 (a texture would take a sampled-texture slot instead).
3. **Physical eviction without hysteresis** (C-5), and the quarantine covering readback latency but not a stall (C-7): both bounded as described; a 2 s `MIN_RESIDENT_MS` is a guess without a device that thrashes.
4. **`scene_texture_valid` is "the id exists"** (C-4) and **id 0 records no demand** (the fallback is not a texture to ask a level of).
5. **The per-renderer entry buffer's cap is the device's storage binding** (16.7 million ids at the default 128 MiB: the id space itself), with the fallback past it, rather than splitting the entries over several buffers.

### Transparent pass at the default limits (2026-12-02): issues (T-)

Resolves trade-off 1 of phase C without taking a capability from any device.

- **T-1: the transparent pass's fragment stage is 7 storage buffers plus the entry buffer (8) again.** It declared 9 (`cameras`, `lights`, the cluster lists (2), `light_entity_indices`, `transforms`, `materials`, `material_textures`, the entry buffer). `light_entity_indices` (binding 3) and `transforms` (binding 4) of group 1 were never read by the shader (no `light_entity_indices[` or `transforms[` anywhere in the program; the pass bound a fallback buffer to each: the instance buffer). They are deleted from the WGSL, the layout, the bind group and the group's cache key, with the `light_mode_direct_index` global that only described them (`_pad0` keeps the uniform's size). Behaviour is unchanged by construction (nothing read them). Binding numbers 5 and 6 and the table at 7 are kept (numbers need not be contiguous). Counts, fragment stage, shading role: 9 to 8; feedback role: 3 (unchanged); vertex stage: 4 (unchanged). `both_passes_build_at_the_default_limits` and the two `reactivity_tests` pass again; the test is unchanged and strict (limit asserted to be 8).
- **T-2: the G-buffer's portal occurrence layout needs 10 storage buffers in the vertex stage** (8 mesh buffers of group 0, `occurrence_chains`, `portal_chains`) against the default 8; not caused by the entry buffer (fragment only), it predates phase C. The shading and feedback passes build at the default limits (new `gbuffer_limits.rs`, strict). The portal occurrence test is `#[ignore]`d with this reason, not removed: it fails until a mesh or frame contract frees two vertex buffers (for example the current and previous coordinate spaces as one buffer, or the skin cache rows beside the skin cache). Trade-off 1 below.
- **T-3: other drawers** at the default limits: forward (`pipelines_gpu`, `program_roles`) and mesh rays and vg-shade pass; vg and vg-cull/vg-shade require 20 storage buffers by design and skip on a lower device (`max_storage_buffers_per_shader_stage >= 20`), as before.
- **T-4: `helio_core::texture_table_capacity` keeps `- 4`**; it follows the entry buffer, which is a table binding.

### Trade-offs needing confirmation (transparent at the default limits)

1. **The G-buffer's portal occurrence draw (T-2) does not build at the WebGPU default of 8 vertex-stage storage buffers (10 needed).** Portals therefore need an adapter with more than the defaults until a contract is merged: owner decision (merge `coordinate_spaces`/`coordinate_spaces_prev` in the frame contract, or carry the occurrence's chain as a per-instance vertex attribute from the occlusion cull's portal pass instead of the `occurrence_chains` buffer).

### Phase D2 issues (per-group anisotropy, 2026-12-02)

Built as `.agents/TEXTURE_STREAMING_NEXT_PLAN.md` section 19.

- D2-1 The method key is `texture_sampling.anisotropy_method` (the sampler's owner), not in `texture_quality` beside the group keys. A graph
  rebuild is declared per owner (`RendererOwnerRegistration`), so a key in `texture_quality` would rebuild the renderer on every preset or
  group change; the group keys stay in `texture_quality` (live). The consequence: `enabled_when` names a sibling of the same owner, so
  the group keys are not greyed while the method is `global`; their description says so. Trade-off A.
- D2-2 How the method reaches every reader's shader text. `MaterialBindingConfig` has two public fields and is built by literal in about 50
  places in six repositories (cables, decals, meshes, sprites, ui_editor, voxel and tests), so a third field was not added outside the files this
  phase owns. The lowering reads the method from the project settings itself (`SceneSampling::current`, once per pipeline build, only for a
  source that names the table's read) and every function that depends on it has a `_sampled` form taking the sampling explicitly. Trade-off B.
- D2-3 `classes` is complete in `helio_mats` and tested in both binding modes, but not offered in the dropdown. It needs a second sampler
  bound by every reader's `append_bind_group_entries` (15 call sites in six repositories pass one sampler; `MaterialTextureBindings::sampler`
  is one), and the bindings after the table shift by one (the voxel terrain's hand-numbered `SHORE_FIELDS_BINDING`). `SceneSampling::current`
  reads a hand-written `classes` as `gradient` and logs a warning, so a layout and a shader can never disagree. The table
  (`MaterialTextureTable`) does not create the second sampler yet. Trade-off C.
- D2-4 `gradient` costs 63 to 83 percent of the 12-layer overdraw pass over `global` (all numbers in section 19): over the 5 percent gate. More than
  half is the `textureDimensions` query the footprint's aspect needs; the arithmetic alone is +10.6 to +21.3 percent. Carrying the texture's
  aspect in the entry (`set_payload`, which exists; the payload is free except in tiled mode) removes the query; the arithmetic then remains
  over the gate on a pass that does nothing else. In a pass with real shading the same instructions are a small share; this was not
  measured on the engine's frames. Trade-off D.
- D2-5 `gradient` limits: an exactly degenerate footprint (a zero minor axis) has no direction to stretch and reads as the 16x sampler; the
  footprint is judged by the lengths of the two screen gradients (the spec's definition) while hardware may use an ellipse, so a turned
  plane differs by up to 0.00096 luma from a hardware sampler of the same limit (measured; axis-aligned: 0); the demand note still takes the
  unconditioned footprint (F5: anisotropy is not modelled in the demand level, now also not the group's limit); a read by explicit level has
  no footprint and ignores the class.
- D2-6 A texture two groups claim: the larger class unless either inherits (then inherit, because the project's value is not known to
  the registry). `.pulsar/texture_groups.json` has no anisotropy override (rules and entries name a group, whose value applies).
- D2-7 `GroupValues` was not given a field: it is built by literal in plugin registrations and in `engine_backend/tests/texture_resize.rs`.
  `resolve_full` returns `Resolved { values, sampler_class }`; `resolve` is its `.values`.
- D2-8 `SceneTextureEntry.sampler` is decoded by every reader and used by two methods. Under `global` it is dead code: the bench with the
  class replaced by a constant 0 and with the real field read the same (0.1819 to 0.1828 ms against 0.1819 to 0.1824 ms, 12 layers shaded).
  The snippet's text is not byte for byte the old one (a field and a constructor argument more); behaviour, bindings and pixels are
  (`global_reads_every_texture_with_the_projects_sampler`).
- D2-9 A change of method applies at the renderer rebuild the owner's change causes (the table's sampler is part of the renderer config);
  nothing is written to entries by it. A host that built its pipelines under one method and its table under another (a setting changed
  between the two within one rebuild) would bind a 8x sampler to a shader that assumes 16x: harmless to validation, wrong in the limit.
- D2-10 `plugins/vendor/materials/component/src/sampler.rs` had CRLF line ends and was written back with LF (the repository's other files
  here are LF); git shows the whole file changed. Its `Filter` enum moved to `helio_mats::sampling` (one parse of the word for the component and the
  shared read).
- D2-11 A first `cargo check` of this phase ran without `CARGO_TARGET_DIR` and failed at parsing before compiling the workspace; it touched
  at most `target/debug` of the checkout (which already existed, 5 November). Every other command used `D:\cargo-target\pulsar-4`.

### Trade-offs needing confirmation (phase D2)

A. **Where the method key lives and what it greys.** `texture_sampling.anisotropy_method` rebuilds the renderer when changed (as every key of that
   owner) but cannot grey `texture_quality.<group>_anisotropy`; in `texture_quality` it would grey them but rebuild on every group edit, or
   not rebuild at all (apply on the next rebuild). A cross-owner `enabled_when` in `ui_settings` would give both.
B. **A hidden settings read in the shader lowering** (`SceneSampling::current`) against a field on `MaterialBindingConfig` (about 50 literal sites,
   six repositories, mechanical). The field is the explicit design; the read makes the lowering a function of the project settings.
C. **`classes` in production** needs every reader to bind the second sampler (15 call sites, six repositories, one extra argument each) and the
   voxel hand-numbered binding to follow the layout; until then it is not offered. Its measured cost is +14 to +24 percent (over the gate).
D. **`gradient` is over the 5 percent gate on the synthetic worst case** (+63 to +83 percent; +10.6 to +21 percent after removing the texture
   query by storing the aspect in the entry's payload, which tiled residency also uses). Offered as a non-default option with the number in its
   description, or withheld until the aspect has a place. The default (`global`) is within the gate (identical to the shared read).
