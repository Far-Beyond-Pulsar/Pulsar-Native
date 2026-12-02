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
- **P1-2: the bias moves only when a texture is published** (`published` -> `rebalance`), never when scenes close or textures are released, so detail does not come back after a level unloads until something else binds. Fix: recompute from the device's shared-texture totals when a store releases textures (needs a SceneDB hook or a call from the release path).
- **P1-3: `texture_stream_pool_mb` removal leaves `settings-rebuild/README.md` (line 46) naming it**, and `NEURAL_TEXTURE_COMPRESSION_PLAN.md` (lines 249, 797) discussing it; neither is in phase 1's file list.
- **P1-4: SceneDB's tier engine has no engine consumer.** `configure_tiers` is still called (RAM staging ceiling 512 MiB, VRAM ceiling open) so its verbs are not `NotConfigured`; whether to delete the call, or the tier engine, is a SceneDB decision.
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
- **P3-4: anisotropic filtering is not modelled.** The shader records log2 of the larger footprint axis (the isotropic level); a sampler with anisotropy reads up to log2(ratio) levels finer, which the host's one-level-finer rule only partly covers.
- **P3-5 (resolved 2026-12-01: the shadow depth program records nothing, see "Texture feedback pass"): the shadow depth-material pass writes the same buffer** (cut-out alpha reads through `sample_texture`): a shadow cascade's UV footprint can ask for finer mips than the camera needs for a cut-out texture.
- **P3-6 (resolved 2026-12-01: no shading pass binds the demand buffer; the feedback passes bind it in a lean group, `transparent_limits` creates the accumulation and feedback layouts at the default limits): baseline-WebGPU (expanded table) lowering was validated by naga only**, and adds a read-write storage buffer to every stage that samples materials, against the browser's per-stage storage-buffer limit.

- **P3a-1 (phase 1/2 as built, 2026-12-01): bias still follows native totals, published only on texture publish.** Demand lowers resident bytes below the budget's floor but cannot relax the bias, and nothing recomputes the bias when scenes release textures (P1-2 remains).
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
- **P3-8 (measured on the old in-shader note; kept for the numbers): the atomics' own cost** (same scene, early depth lost): guard on (shipped) 1.434, no guard 43.459 (a hot word per slot; the guarded load is required), the note without issuing any atomic 0.439, size and level count as constants instead of queries 1.426 (no change: the two texture queries are not a cost), a slot's word spread over 16 words 1.203. With early depth forced: 0.125 and, spread over 16 words, 0.105.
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
- **P4-2: the per-texture file is read by loader threads (never the UI thread), at most once a second, by size and modified time**; a change applies to textures loaded or reloaded afterwards and to floor/bias of bound ones at the next generation. No editor for it yet (the file is written by hand); no reload hook on the file.
- **P4-3: the Project Settings window shows a disabled group key as text with the value stored for Custom, not the active preset's numbers** (it cannot show a derived value); the preset's description lists every preset's numbers. `-1` shows as `-1`.
- **P4-4: only `max_size` is in the full texture's cook key, but the coarse first version is its own small cook of `coarse_size` texels**, so changing `coarse_size` makes that small cook again (cheap) and recooks no full texture.
- **P4-5: a changed `max_size` applies when a texture next loads (as `streaming.max_texture_size` did)**; floor and bias apply live.
- **P4-6: the group list is read when settings load**; a plugin enabled later, or a DLL plugin's group, has no keys until the next load. No plugin registers a group yet (sprites, decals and materials use the built-in ones); `needed_texture_in_group` is the way to claim one.
- **P4-7: two groups claiming one texture take the finer of each value (larger size, larger floor and first version, smaller bias); the first matching rule wins.**
- **P4-8: `tests/cook_cache.rs` builds the key `cap=..;format=bc7` without `;use=color`**, so its pre-poisoned entry is not the real key (pre-existing).
- **P6-1 (resolved):** `texture_assets::demands()` and `texture_report::snapshot()` now pass the real demand lookup (test added).

## Trade-offs needing confirmation

- **Phase 6 readouts: where the demand comes from (P6-1).** (a) `texture_assets.rs` gets a small `pub(crate)` accessor for the registry's demands and `texture_report::snapshot()` calls it (smallest; `texture_assets.rs` owns the registry, so it is the owner's edit); (b) `texture_assets.rs` registers a reader with `texture_report` at startup (no import from `texture_report` into `texture_assets`, but a second global); (c) move the report into `texture_assets.rs` as a child module (reads the private registry directly, makes a 4000-line file bigger). Chosen for now: none, the view shows "none" and says so; (a) recommended.
- **Slots: freeing ids of unseen textures (P5a-1).** (a) Keep `evict` (memory back, id kept; chosen); (b) `release` the id and have the owner rewrite material rows to the fallback first (frees ids, but the kind-owned rows are outside `helio_component`, and a stale row would show the next texture); (c) SceneDB generation-checked slot ids so a stale row reads the fallback (no limit, needs a SceneDB and shader change). (a) is shipped; (c) is the scalable end state.
- **Texture Quality schema location.** Registered from `helio_component` with the engine origin through `ProjectSettingsRegistration` (the group list is dynamic, and `pulsar_settings` cannot depend on it); `pulsar_settings` now treats an engine origin as the engine's own page. Alternative: move `TextureGroupRegistration` into `pulsar_settings`.
- **`auto` preset.** Added beside the five presets so the platform tier is real (it only picks a preset).

- **P2 evict_variant (SceneDB, 2026-12-01; ABI 8 to 9).** Added `shared_textures::evict_variant(mirror, asset, variant) -> usize`: vacates only that variant's slot in that store (same cancel of an upload in flight as `evict`, store taken off that variant's device record only), 0 on a poisoned lock or when nothing is held. `evict(asset)` is unchanged and remains the whole-asset call. Resolves the review point that a colour variant was lost when only the data variant was unseen. The ABI bump is because `GpuSharedTexturesFreeFns` gained a field.
- **Late claims (P4-5).** A component that claims a larger group after its texture loaded changes the resolved `max_size`, and the size is part of the cook: a texture of another size is another cook, a different chain length and so a different shape in SceneDB (`total_levels`), which cannot be swapped in the same slot by `trim`/`acquire`. Built: one resolution function for every caller, the entry follows the bound image, and `texture_groups::take_stale_sources()` lists sources loaded at a size their groups no longer ask for; the host calls `World::asset_source_changed` for them (not wired: the pump is in `engine_backend`, outside this wave). Alternative: SceneDB accepts a changed `total_levels` for one revision (an in-place size change), which needs a SceneDB change. Claims are never retracted (a claim lives for the process).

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
4 x 4 block; the texel rotates (Bayer order) over the runs, so every pixel is sampled within `DECIMATE^2 * PERIOD` frames. The
footprint override `TEXTURE_DEMAND_FOOTPRINT = 1/4` keeps the recorded level exact. Compute readers (ray hits, the visibility
buffer's shade, decals) have no early depth to lose and keep recording directly. The pass runs every `PERIOD` (2) frames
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

Status: specified 2026-12-01, not built. The owner is `plugins/vendor/materials` (another engineer was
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
| `period_frames` | integer | `helio_mats::feedback::PERIOD` (1 in the working tree on 2026-12-01; the section above says 2 and is out of date) | 1 to 64 | `feedback::origin_of_frame` (replace the const by the value held by the table; it is a modulo of the frame counter) | live (Watch), no rebuild |
| `resolution_divisor` | dropdown 1, 2, 4, 8, 16 | 4 (`DECIMATE`) | those | `feedback::viewport`, `TextureFeedbackParams::decimate`, `fragment_constants()` (`TEXTURE_DEMAND_FOOTPRINT = 1/divisor` is a pipeline-overridable constant), the pass's attachment size | rebuilds the graph (constants and sizes) |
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
  is still P1-2.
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
